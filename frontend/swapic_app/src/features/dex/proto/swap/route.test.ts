import { describe, expect, it } from 'vitest';
import type { DexQuote } from '../../api/quoter';
import { setTokens, type DexToken } from '../../data/tokens';
import type { DexPool } from '../../data';
import { ApiError } from '@/lib/api/http';
import { protoRouteOf, retryBusy, routeCards } from './route';

const ICP = 'ryjl3-tyaaa-aaaaa-aaaba-cai';
const USDC = 'xevnm-gaaaa-aaaar-qafnq-cai';
const tok = (ledger: string, symbol: string, decimals: number, priceUsd: number): DexToken => ({
  ledger, symbol, name: symbol, decimals, fee: 10_000n, priceUsd, priced: true, change24h: 0, logo: '', paused: false,
});
const T = { ICP: tok(ICP, 'ICP', 8, 5), USDC: tok(USDC, 'ckUSDC', 6, 1) };
setTokens(Object.values(T));
const pool = { id: 4, key: { token0: ICP, token1: USDC, fee: 3000 }, base: T.ICP, quote: T.USDC, base0: true, fee: 3000 } as DexPool;

const quote: DexQuote = {
  tip: 10, side: 'exactIn', amountIn: '100000000', amountOut: '4970000', limit: '4945150', slippageBps: 50, slippageAuto: true, priceImpactBps: 12,
  route: {
    tokenIn: ICP, path: [{ intermediaryToken: USDC, fee: 3000 }],
    hops: [{ pool: { token0: ICP, token1: USDC, fee: 3000 }, tokenIn: ICP, tokenOut: USDC, amountIn: '100000000', amountOut: '4980000', lpFee: '300000' }],
  },
  swapRoute: { ExactInput: { token_in: ICP, path: [{ intermediary_token: USDC, fee: 3000 }], amount_in: '100000000', amount_out_minimum: '4945150' } },
  usd: { in: '5', out: '4.97' },
};

describe('a quote as the swap panel draws it', () => {
  it('lands the quoted amount; the pool pays it plus the ledger fee of a wallet delivery', () => {
    const r = protoRouteOf(quote, [pool], 'wallet')!;
    expect(r.key).toBe('4');
    expect(r.amountIn).toBe(1);
    expect(r.out).toBe(4.98);
    expect(r.lpFeesUsd).toBeCloseTo(0.015);
    expect(r.route.minOut).toBe('4945150');
    expect(protoRouteOf(quote, [pool], 'dex')!.out).toBe(4.97);
  });
  it('shows what lands and the minimum after slippage', () => {
    const [card] = routeCards([protoRouteOf(quote, [pool], 'wallet')!], T.USDC);
    expect(card!.landed).toBe(4.97);
    expect(card!.min).toBe(4.94515);
    expect(card!.best).toBe(true);
  });
  it('gives no route through a pool it does not know', () => {
    expect(protoRouteOf(quote, [], 'wallet')).toBeNull();
  });
});

describe('a quote the quoter refused as rate limited', () => {
  const refused = (reasonCode?: string) => new ApiError(429, 'rateLimited', 'busy', '/dex/quote', reasonCode ? { reasonCode } : undefined);
  it('is asked again, three times at most, only when this caller\'s own quotes were in flight', () => {
    expect([0, 1, 2, 3].map((n) => retryBusy(n, refused('inFlight')))).toEqual([true, true, true, false]);
  });
  it('shows at once when the quoter as a whole is busy or the minute is used up', () => {
    expect(retryBusy(0, refused())).toBe(false);
    expect(retryBusy(0, new ApiError(503, 'syncing', 'catching up', '/dex/quote'))).toBe(false);
    expect(retryBusy(0, new Error('network'))).toBe(false);
  });
});
