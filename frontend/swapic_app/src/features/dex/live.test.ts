import { describe, expect, it } from 'vitest';
import { Principal } from '@icp-sdk/core/principal';
import type { PositionView } from './api/canister';
import type { AccountPositionRow, ActivityRow, DexTokenRow, PoolRow } from './api/quoter';
import { priceAtTick, sqrtPriceX96Of, type Side } from './api/units';
import { setTokens } from './data/tokens';
import { closedFromRow, fullTicks, moveFromRow, poolFromRow, positionFromView, tokenFromRow } from './live';

const ICP = 'ryjl3-tyaaa-aaaaa-aaaba-cai';
const USDC = 'xevnm-gaaaa-aaaar-qafnq-cai';
const BTC = 'mxzaz-hqaaa-aaaar-qaada-cai';
const tokenRow = (ledger: string, symbol: string, decimals: number, fee: string, priceUsd: string | null): DexTokenRow => ({
  ledger, symbol, decimals, fee, priceUsd, paused: false, change24hBps: 250,
});
const ROWS = [tokenRow(ICP, 'ICP', 8, '10000', '5'), tokenRow(USDC, 'ckUSDC', 6, '10000', '1'), tokenRow(BTC, 'ckBTC', 8, '10', '90000')];
setTokens(ROWS.map(tokenFromRow));
const side = (ledger: string): Side => {
  const r = ROWS.find((x) => x.ledger === ledger)!;
  return { ledger, symbol: r.symbol, decimals: r.decimals, priceUsd: Number(r.priceUsd) };
};
const close = (a: number, b: number, rel = 1e-9) => expect(Math.abs(a - b) / Math.abs(b)).toBeLessThan(rel);

function poolRow(token0: string, token1: string, price1per0: number, o: Partial<PoolRow> = {}): PoolRow {
  return {
    poolId: 1, token0, token1, fee: 3000, tickSpacing: 60, tick: 0,
    sqrtPriceX96: sqrtPriceX96Of(price1per0, side(token0), side(token1), true).toString(), liquidity: '1000000',
    reserve0: '100000000', reserve1: '5000000', price: String(price1per0), tvlUsd: '10', volume24hUsd: '1', volume7dUsd: '7',
    fees24hUsd: '0.003', fees7dUsd: '0.021', aprBps: 1200, change24hBps: 1000, swaps24h: 3, positions: 2, createdAt: Date.now(), paused: false,
    ...o,
  } as PoolRow;
}

describe('tokens', () => {
  it('reads the fee as a bigint and keeps whether the price is known', () => {
    const t = tokenFromRow(tokenRow(ICP, 'ICP', 8, '10000', null));
    expect(t.fee).toBe(10_000n);
    expect(t.priced).toBe(false);
    expect(t.priceUsd).toBe(0);
    expect(t.change24h).toBe(2.5);
  });
});

describe('pools', () => {
  it('draws ICP / ckUSDC with ICP as the base (token0) and the stable coin as the quote', () => {
    const p = poolFromRow(poolRow(ICP, USDC, 5))!;
    expect(p.base.symbol).toBe('ICP');
    expect(p.quote.symbol).toBe('ckUSDC');
    expect(p.base0).toBe(true);
    close(p.price, 5);
    expect(p.reserveBase).toBe(1); // 100000000 raw at 8 decimals
    expect(p.reserveQuote).toBe(5); // 5000000 raw at 6 decimals
    expect(p.change24h).toBeCloseTo(10);
    expect(p.apr).toBe(12);
  });
  it('flips the price and the change when the base is token1', () => {
    // ckBTC worth more than ICP: ckBTC is the base, here token1; token1 per token0 = 1/18000
    const p = poolFromRow(poolRow(ICP, BTC, 1 / 18_000, { reserve0: '1800000000000', reserve1: '100000000' }))!;
    expect(p.base.symbol).toBe('ckBTC');
    expect(p.quote.symbol).toBe('ICP');
    expect(p.base0).toBe(false);
    close(p.price, 18_000);
    expect(p.reserveBase).toBe(1);
    expect(p.reserveQuote).toBe(18_000);
    // token1 per token0 up 10%: ICP per ckBTC down by 1 - 1/1.1
    expect(p.change24h).toBeCloseTo((1 / 1.1 - 1) * 100);
  });
  it('skips a pool of a token the DEX does not list', () => {
    expect(poolFromRow(poolRow(ICP, USDC, 5, { token1: 'aaaaa-aa' }))).toBeNull();
  });
});

describe('positions', () => {
  const pool = poolFromRow(poolRow(ICP, USDC, 5))!;
  const view = (lower: number, upper: number): PositionView => ({
    position_id: 7n, pool: { token0: Principal.fromText(ICP), token1: Principal.fromText(USDC), fee: 3000 },
    tick_lower: lower, tick_upper: upper, liquidity: 99n, amount0: 200_000_000n, amount1: 3_000_000n,
    tokens_owed0: 1_000_000n, tokens_owed1: 20_000n,
  } as unknown as PositionView);

  it('draws amounts and fees by base and quote, the range as prices', () => {
    const p = positionFromView(view(-30_000, -29_940), [pool])!;
    expect(p.id).toBe(7);
    expect(p.amountBase).toBe(2);
    expect(p.amountQuote).toBe(3);
    expect(p.feesBase).toBe(0.01);
    expect(p.feesQuote).toBe(0.02);
    expect(p.fullRange).toBe(false);
    close(p.lower, priceAtTick(-30_000, side(ICP), side(USDC), true));
    close(p.upper, priceAtTick(-29_940, side(ICP), side(USDC), true));
    expect(p.raw.liquidity).toBe(99n);
  });
  it('knows a full range position', () => {
    const [lo, hi] = fullTicks(60);
    const p = positionFromView(view(lo, hi), [pool])!;
    expect(p.fullRange).toBe(true);
    expect(p.lower).toBe(0);
    expect(p.upper).toBe(Infinity);
  });
  it('lists a closed position with what it earned and what was taken out', () => {
    const row: AccountPositionRow = {
      positionId: 3, pool: { token0: ICP, token1: USDC, fee: 3000 }, tickLower: -30_000, tickUpper: -29_940, openedAt: 1, closedAt: 2,
      collected0: '0', collected1: '0', collectedUsd: '1.25', removedUsd: '40', feesByDay: [],
    };
    const c = closedFromRow(row, [pool])!;
    expect(c.earnedUsd).toBe(1.25);
    expect(c.removedUsd).toBe(40);
    expect(c.lower).toBeLessThan(c.upper);
    expect(closedFromRow({ ...row, closedAt: null }, [pool])).toBeNull();
  });
});

describe('moves', () => {
  it('counts what went into the DEX as paid (negative) and what came out as received', () => {
    const pool = poolFromRow(poolRow(ICP, USDC, 5))!;
    const row: ActivityRow = {
      eventId: 12, at: 1000, kind: 'swap', owner: null, pool: { token0: ICP, token1: USDC, fee: 3000 }, positionId: null, usd: '5',
      legs: [
        { ledger: ICP, amount: '100000000', direction: 'in', place: 'wallet' },
        { ledger: USDC, amount: '4980000', direction: 'out', place: 'wallet' },
      ],
    } as ActivityRow;
    const m = moveFromRow(row, [pool]);
    expect(m.poolId).toBe(1);
    expect(m.legs).toEqual([
      { symbol: 'ICP', amount: -1, place: 'wallet' },
      { symbol: 'ckUSDC', amount: 4.98, place: 'wallet' },
    ]);
  });
});
