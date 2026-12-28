import { beforeEach, describe, expect, it, vi } from 'vitest';
import { Principal } from '@icp-sdk/core/principal';
import type { IcpCaller } from '@/lib/icp';

// a stand-in DEX and ledger: every call is written down with its arguments
const seen = vi.hoisted(() => [] as { call: string; args: Record<string, unknown> }[]);
// what create_pool throws, when set
const createFails = vi.hoisted(() => ({ with: null as unknown }));
vi.mock('../../api/canister', () => {
  const write = (call: string, answer: Record<string, unknown>) => async (_c: unknown, args: Record<string, unknown>) => {
    seen.push({ call, args });
    return answer;
  };
  return {
    createPool: async (_c: unknown, args: Record<string, unknown>) => {
      seen.push({ call: 'create_pool', args });
      if (createFails.with) throw createFails.with;
      return {};
    },
    openPosition: write('open_position', { event_id: 5n, position_id: 9n }),
    addLiquidity: write('add_liquidity', { event_id: 6n }),
    removeLiquidity: write('remove_liquidity', { event_id: 7n }),
    collectFees: write('collect_fees', { event_id: 8n }),
    deposit: write('deposit', { event_id: 3n }),
    withdraw: write('withdraw', { event_id: 4n }),
    swap: write('swap', { event_id: 2n }),
  };
});
vi.mock('../../api/ledger', () => ({
  approveDex: async (_c: unknown, ledger: string, amount: bigint) => {
    seen.push({ call: 'approve', args: { ledger, amount } });
    return 1n;
  },
}));

import { sqrtPriceX96Of, ticksOf } from '../../api/units';
import { setTokens, type DexToken } from '../../data/tokens';
import type { DexPool, DexPosition } from '../../data';
import { useDexLive } from '../../live';
import { moveMaxRaw, newPositionRun, payRaw, removeFromRun, spendableRaw, withdrawRunFor } from './calls';

const ICP = 'ryjl3-tyaaa-aaaaa-aaaba-cai';
const USDC = 'xevnm-gaaaa-aaaar-qafnq-cai';
const BTC = 'mxzaz-hqaaa-aaaar-qaada-cai';
const tok = (ledger: string, symbol: string, decimals: number, fee: bigint, priceUsd: number): DexToken => ({
  ledger, symbol, name: symbol, decimals, fee, priceUsd, priced: true, change24h: 0, logo: '', paused: false,
});
const T = { ICP: tok(ICP, 'ICP', 8, 10_000n, 5), USDC: tok(USDC, 'ckUSDC', 6, 10_000n, 1), BTC: tok(BTC, 'ckBTC', 8, 10n, 90_000) };
setTokens(Object.values(T));
const caller = { agent: {}, principal: Principal.anonymous() } as unknown as IcpCaller;
const run = async (r: { jobs: (() => Promise<void>)[] }) => {
  for (const j of r.jobs) await j();
};
const pool = { id: 1, key: { token0: ICP, token1: USDC, fee: 3000 }, base: T.ICP, quote: T.USDC, base0: true, fee: 3000, tickSpacing: 60 } as DexPool;

beforeEach(() => {
  seen.length = 0;
  createFails.with = null;
  useDexLive.setState({
    walletRaw: { [ICP]: 1_000_000_000n, [USDC]: 50_000_000n, [BTC]: 0n },
    dexRaw: { [ICP]: 200_000_000n, [USDC]: 10_000n },
  });
});

describe('what a place can pay', () => {
  it('keeps two ledger fees in a wallet and nothing back in the DEX balance', () => {
    expect(spendableRaw(T.ICP, 'wallet')).toBe(1_000_000_000n - 20_000n);
    expect(spendableRaw(T.ICP, 'dex')).toBe(200_000_000n);
    expect(spendableRaw(T.BTC, 'wallet')).toBe(0n);
  });
  it('clamps an amount to what the place holds', () => {
    expect(payRaw(2, T.ICP, 'dex')).toBe(200_000_000n);
    expect(payRaw(3, T.ICP, 'dex')).toBe(200_000_000n);
    expect(payRaw(1.5, T.ICP, 'dex')).toBe(150_000_000n);
  });
});

describe('a new position', () => {
  it('in a pool: approves base then quote from a wallet (amount and fee), then opens with token0 and token1 amounts', async () => {
    await run(newPositionRun(caller, {
      base: T.ICP, quote: T.USDC, fee: 3000, tickSpacing: 60, pool, price: 5, lower: 4, upper: 6, baseAmount: 1, quoteAmount: 5, from: 'wallet',
    }));
    expect(seen.map((s) => s.call)).toEqual(['approve', 'approve', 'open_position']);
    expect(seen[0]!.args).toEqual({ ledger: ICP, amount: 100_000_000n + 10_000n });
    expect(seen[1]!.args).toEqual({ ledger: USDC, amount: 5_000_000n + 10_000n });
    const open = seen[2]!.args as { pool: { token0: Principal }; tick_lower: number; tick_upper: number; amounts: Record<string, bigint> };
    expect(open.pool.token0.toText()).toBe(ICP);
    const ticks = ticksOf({ lower: 4, upper: 6, fullRange: false }, 60, T.ICP, T.USDC, true);
    expect([open.tick_lower, open.tick_upper]).toEqual(ticks);
    expect(open.amounts).toEqual({ amount0_desired: 100_000_000n, amount1_desired: 5_000_000n, amount0_min: 99_500_000n, amount1_min: 4_975_000n });
  });
  it('approves only the token that goes in (a range above the price takes the base alone)', async () => {
    await run(newPositionRun(caller, {
      base: T.ICP, quote: T.USDC, fee: 3000, tickSpacing: 60, pool, price: 5, lower: 6, upper: 7, baseAmount: 1, quoteAmount: 0, from: 'wallet',
    }));
    expect(seen.map((s) => s.call)).toEqual(['approve', 'open_position']);
    expect(seen[0]!.args).toEqual({ ledger: ICP, amount: 100_010_000n });
  });
  it('from the DEX balance: no approval', async () => {
    await run(newPositionRun(caller, {
      base: T.ICP, quote: T.USDC, fee: 3000, tickSpacing: 60, pool, price: 5, lower: 4, upper: 6, baseAmount: 1, quoteAmount: 0.01, from: 'dex',
    }));
    expect(seen.map((s) => s.call)).toEqual(['open_position']);
  });
  it('in a new pool: creates it first in the DEX order (here the quote is token0) at the start price', async () => {
    useDexLive.setState({ walletRaw: { [ICP]: 1_000_000_000_000n, [BTC]: 1_000_000_000n } });
    await run(newPositionRun(caller, {
      base: T.BTC, quote: T.ICP, fee: 3000, tickSpacing: 60, pool: null, price: 18_000, lower: 0, upper: Infinity, baseAmount: 1, quoteAmount: 18_000, from: 'wallet',
    }));
    expect(seen.map((s) => s.call)).toEqual(['create_pool', 'approve', 'approve', 'open_position']);
    const create = seen[0]!.args as { pool: { token0: Principal; token1: Principal }; sqrt_price_x96: bigint };
    expect(create.pool.token0.toText()).toBe(ICP);
    expect(create.pool.token1.toText()).toBe(BTC);
    expect(create.sqrt_price_x96).toBe(sqrtPriceX96Of(18_000, T.ICP, T.BTC, false));
    // the review's order: base (ckBTC) first, then quote (ICP)
    expect((seen[1]!.args as { ledger: string }).ledger).toBe(BTC);
    const open = seen[3]!.args as { amounts: Record<string, bigint>; tick_lower: number; tick_upper: number };
    // 18,000 ICP asked, the wallet holds 10,000: what it can pay (less its two ledger fees)
    expect(open.amounts.amount0_desired).toBe(1_000_000_000_000n - 20_000n);
    expect(open.amounts.amount1_desired).toBe(100_000_000n);
    expect([open.tick_lower, open.tick_upper]).toEqual([-887_220, 887_220]);
  });
});

describe('removing liquidity', () => {
  const position = {
    id: 9, pool,
    raw: { liquidity: 1_000n, amount0: 200_000_000n, amount1: 4_000_000n, owed0: 1_000_000n, owed1: 20_000n, tickLower: -30_000, tickUpper: -29_940 },
  } as DexPosition;

  it('half to the wallet: half the liquidity, minimums of what lands less 0.5% less the ledger fee', async () => {
    await run(removeFromRun(caller, position, 50, 'wallet'));
    const a = seen[0]!.args as { liquidity: bigint[]; amount0_min: bigint; amount1_min: bigint };
    expect(a.liquidity).toEqual([500n]);
    // (100000000 + 1000000) less 0.5% = 100495000, less the 10000 fee
    expect(a.amount0_min).toBe(100_485_000n);
    // (2000000 + 20000) less 0.5% = 2009900, less the 10000 fee
    expect(a.amount1_min).toBe(1_999_900n);
  });
  it('all of it into the DEX balance: no liquidity amount (the position closes), no ledger fee taken off', async () => {
    await run(removeFromRun(caller, position, 100, 'dex'));
    const a = seen[0]!.args as { liquidity: bigint[]; amount0_min: bigint; amount1_min: bigint };
    expect(a.liquidity).toEqual([]);
    expect(a.amount0_min).toBe(((200_000_000n + 1_000_000n) * 9_950n) / 10_000n);
    expect(a.amount1_min).toBe(((4_000_000n + 20_000n) * 9_950n) / 10_000n);
  });
});

describe('withdrawing', () => {
  it('takes at most the DEX balance less the ledger fee', async () => {
    await run(withdrawRunFor(caller, T.ICP, 5));
    expect((seen[0]!.args as { amount: bigint }).amount).toBe(200_000_000n - 10_000n);
  });
});

describe('what the pool took', () => {
  it('reads the reply in the DEX order, back as base and quote', async () => {
    const { paidIn } = await import('./calls');
    const reply = (a: Record<string, bigint>) => ({ jobs: [], answer: () => ({ event_id: 1n, ...a }) });
    // ckBTC base, ICP quote: ICP is token0
    expect(paidIn(reply({ amount0: 1_800_000_000_000n, amount1: 99_000_000n }), T.BTC, T.ICP, [1, 18_000])).toEqual([0.99, 18_000]);
    expect(paidIn(reply({ amount0: 100_000_000n, amount1: 4_000_000n }), T.ICP, T.USDC, [1, 5])).toEqual([1, 4]);
    expect(paidIn(reply({}), T.ICP, T.USDC, [1, 5])).toEqual([1, 5]);
  });
});

describe('the legs of an open or add', () => {
  const reply = (refunds: unknown[]) => ({ jobs: [], answer: () => ({ event_id: 1n, refunds: refunds as never }) });
  const back = (where: 'Wallet' | 'DexBalance', ledger: string, amount: bigint) => ({ [where]: { token: Principal.fromText(ledger), amount } });

  it('a wallet pays what was asked and two ledger fees, less what came back after its own fee (measured on a local ledger)', async () => {
    const { addLegs } = await import('./calls');
    // asked 1 ICP, the pool took 0.99951275 ICP, the DEX sent 0.00038725 ICP back (0.00048725 less its 0.0001 fee)
    const legs = addLegs(reply([back('Wallet', ICP, 38_725n)]), [{ t: T.ICP, asked: 1, paid: 0.99951275 }, { t: T.USDC, asked: 6.5, paid: 6.5 }], 'wallet');
    expect(legs.map((l) => [l.token.symbol, l.place])).toEqual([['ICP', 'wallet'], ['ckUSDC', 'wallet']]);
    expect(legs[0]!.amount).toBeCloseTo(-0.99981275, 10);
    expect(legs[1]!.amount).toBeCloseTo(-6.52, 10);
  });

  it('an unused part kept in the DEX balance is a leg of its own; a DEX balance source shows what the pool took', async () => {
    const { addLegs } = await import('./calls');
    const kept = addLegs(reply([back('DexBalance', ICP, 5_000n)]), [{ t: T.ICP, asked: 1, paid: 0.99995 }], 'wallet');
    expect(kept.map((l) => [l.place, Number(l.amount.toFixed(8))])).toEqual([['wallet', -1.0002], ['dex', 0.00005]]);
    const fromDex = addLegs(reply([]), [{ t: T.ICP, asked: 1, paid: 0.99951275 }, { t: T.USDC, asked: 0, paid: 0 }], 'dex');
    expect(fromDex).toEqual([{ token: T.ICP, amount: -0.99951275, place: 'dex' }]);
  });
});

describe('the legs of a remove or collect', () => {
  const give = (where: 'Wallet' | 'DexBalance', ledger: string, amount: bigint) => ({ [where]: { token: Principal.fromText(ledger), amount } });
  const reply = (deliveries: unknown[] | undefined) => ({ jobs: [], answer: () => ({ event_id: 1n, deliveries: deliveries as never }) });

  it('are what the DEX handed over (measured: 220.61608861 ICP and 1,434.68554 ckUSDC landed), in the preview order', async () => {
    const { deliveredLegs } = await import('./calls');
    const preview = [{ token: T.ICP, amount: 220.6161, place: 'wallet' as const }, { token: T.USDC, amount: 1434.69, place: 'wallet' as const }];
    const legs = deliveredLegs(reply([give('Wallet', USDC, 1_434_685_540n), give('Wallet', ICP, 22_061_608_861n)]), preview);
    expect(legs).toEqual([{ token: T.ICP, amount: 220.61608861, place: 'wallet' }, { token: T.USDC, amount: 1434.68554, place: 'wallet' }]);
    // no reply: the preview
    expect(deliveredLegs(reply(undefined), preview)).toBe(preview);
  });

  it('add up per token and place across Collect all, the chained calls keeping every delivery', async () => {
    const { deliveredLegs } = await import('./calls');
    const { chain } = await import('../../actions');
    const run = chain([reply([give('Wallet', ICP, 100_000n)]), reply([give('Wallet', ICP, 50_000n), give('DexBalance', USDC, 2_000_000n)])]);
    expect(deliveredLegs(run, [])).toEqual([{ token: T.ICP, amount: 0.0015, place: 'wallet' }, { token: T.USDC, amount: 2, place: 'dex' }]);
  });
});

describe('a Done headline', () => {
  it('is dollars when every token has a price, else the amounts (never $0.00 for a token with no price)', async () => {
    const { worthText: bigText } = await import('../../positions/fixtures');
    const unpriced = { ...T.ICP, symbol: 'CHAT', priced: false, priceUsd: 0 } as DexToken;
    expect(bigText([{ token: T.ICP, amount: 2 }, { token: T.USDC, amount: 5 }])).toBe('$15.00');
    expect(bigText([{ token: unpriced, amount: 1000 }, { token: T.USDC, amount: 0 }])).not.toContain('$');
  });
});

describe('a collect preview', () => {
  it('sends a total too small for the ledger fee to the DEX balance in full, as the DEX does', async () => {
    const { collectView } = await import('../../positions/fixtures');
    // measured on the local DEX: position #12 owed 0.00001727 ICP, under the 0.0001 ICP fee
    const p = { pool: { base: T.ICP, quote: T.USDC }, feesBase: 0.00001727, feesQuote: 0.12 } as unknown as DexPosition;
    const [icp, usdc] = collectView(p, 'wallet').rows;
    expect(icp).toMatchObject({ place: 'dex', fee: 0, lands: 0.00001727 });
    expect(usdc).toMatchObject({ place: 'wallet', fee: 0.01 });
    expect(usdc!.lands).toBeCloseTo(0.11, 9);
  });
});

describe('a new position on a pool the other way round', () => {
  it('reads the pool turned round, so the draft prices it in its own order', async () => {
    const { deriveDraft, facing } = await import('./draft');
    // the pool now writes ckUSDC per ICP (4.2); a draft made ICP per ckUSDC must read 1 / 4.2, not 4.2
    const live = {
      ...pool, price: 4.2, change24h: 5, reserveBase: 10, reserveQuote: 42, prices: [], tiers: [],
      liquidity: [{ priceLow: 4, priceHigh: 4.4, liquidity: 1 }, { priceLow: 4.4, priceHigh: 5, liquidity: 0.5 }],
    } as unknown as DexPool;
    const turned = facing(live, 'ckUSDC');
    expect(turned.base).toBe(T.USDC);
    expect(turned.base0).toBe(false);
    expect(turned.price).toBeCloseTo(1 / 4.2, 12);
    expect(turned.reserveBase).toBe(42);
    expect(turned.liquidity.map((b) => [b.priceLow, b.priceHigh])).toEqual([[1 / 5, 1 / 4.4], [1 / 4.4, 1 / 4]]);
    expect(facing(live, 'ICP')).toBe(live);
    const state = {
      base: 'ckUSDC', quote: 'ICP', fee: 3000, startText: '', preset: 'wide', custom: null, edited: 'base',
      typedBase: '42', typedQuote: '', payFrom: 'wallet',
    } as const;
    const d = deriveDraft({ ...state } as never, () => {}, { pools: [live], wallet: {} as never, dex: {} as never });
    expect(d.price).toBeCloseTo(1 / 4.2, 12);
    expect(d.lower).toBeLessThan(1 / 4.2);
    expect(d.upper).toBeGreaterThan(1 / 4.2);
  });
});

describe('a new pool tried again', () => {
  it('goes on to open the position when the pool was created on the first try', async () => {
    const { DexError } = await import('../../api/errors');
    const ask = { base: T.ICP, quote: T.USDC, fee: 3000 as const, tickSpacing: 60, pool: null, price: 4.2, lower: 3, upper: 6, baseAmount: 1, quoteAmount: 4, from: 'wallet' as const };
    createFails.with = new DexError('PoolAlreadyInitialized', 'pool_id', 'PoolAlreadyInitialized', { PoolAlreadyInitialized: { pool_id: 3 } });
    await run(newPositionRun(caller, ask));
    expect(seen.map((x) => x.call)).toEqual(['create_pool', 'approve', 'approve', 'open_position']);
    // any other refusal stops the run there
    seen.length = 0;
    createFails.with = new DexError('TokenNotApproved', null, 'TokenNotApproved', { TokenNotApproved: null });
    await expect(run(newPositionRun(caller, ask))).rejects.toThrow('TokenNotApproved');
    expect(seen.map((x) => x.call)).toEqual(['create_pool']);
  });
});

describe('a token priced under a millionth of a dollar', () => {
  it('writes its price as decimal text the money parsers take', async () => {
    const { priceText } = await import('../../data/tokens');
    const { usdMicro } = await import('@/lib/money/usd');
    const tiny = { ...T.ICP, priceUsd: 1.2e-7 };
    expect(String(tiny.priceUsd)).toBe('1.2e-7');
    expect(() => usdMicro(10n ** 8n, 8, String(tiny.priceUsd))).toThrow();
    expect(priceText(tiny)).toBe('0.00000012');
    // 5 million tokens at 0.00000012 is 60 cents
    expect(usdMicro(5_000_000n * 10n ** 8n, 8, priceText(tiny))).toBe(600_000n);
    expect(priceText({ ...T.BTC, priceUsd: 60175.5 })).toBe('60175.5');
    expect(priceText({ ...T.ICP, priced: false, priceUsd: 0 })).toBeNull();
  });
});

describe('Max on a deposit or a withdrawal', () => {
  it('is the exact raw amount the place can move, never a rounded one above it', async () => {
    const { formatUnits, parseUnits } = await import('@/lib/money');
    useDexLive.setState({ walletRaw: { [USDC]: 10_005_678n }, dexRaw: { [USDC]: 2_345_678n } });
    // the wallet less two ledger fees; the DEX balance less one
    expect(moveMaxRaw(T.USDC, true)).toBe(9_985_678n);
    expect(moveMaxRaw(T.USDC, false)).toBe(2_335_678n);
    // the text Max puts in reads back to exactly that (two decimals, as before, gave 9.99: more than the wallet has)
    const text = formatUnits(moveMaxRaw(T.USDC, true), 6).replace(/,/g, '');
    expect(text).toBe('9.985678');
    expect(parseUnits(text, 6)).toBe(9_985_678n);
    expect(parseUnits((9.985678).toFixed(2), 6)).toBeGreaterThan(9_985_678n);
    // nothing to move: nothing
    useDexLive.setState({ walletRaw: { [USDC]: 15_000n }, dexRaw: {} });
    expect(moveMaxRaw(T.USDC, true)).toBe(0n);
    expect(moveMaxRaw(T.USDC, false)).toBe(0n);
  });
});
