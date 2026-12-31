// The DEX's pools as the screens draw them, filled from the quoter's /dex/pools (and /dex/pool for one pool's charts) by
// ../live.ts. A pool shows "1 base = price quote" in whole tokens; base and quote are picked by api/units orient rules.
import type { PoolKeyRow } from '../api/quoter';
import { TOKENS, type DexToken, type TokenSymbol } from './tokens';

/** Uniswap's four tiers, in pips (millionths), with their tick spacing. */
export const FEE_TIERS = [
  { fee: 100, tickSpacing: 1, label: '0.01%', note: 'Best for very stable pairs' },
  { fee: 500, tickSpacing: 10, label: '0.05%', note: 'Best for stable and major pairs' },
  { fee: 3000, tickSpacing: 60, label: '0.3%', note: 'Best for most pairs' },
  { fee: 10000, tickSpacing: 200, label: '1%', note: 'Best for small and volatile tokens' },
] as const;
export type FeePips = (typeof FEE_TIERS)[number]['fee'];

export interface DayPoint { day: number; tvlUsd: number; volumeUsd: number; feesUsd: number }
/** One hour: its close (quote per base) and its swap volume. */
export interface PricePoint { t: number; price: number; volumeUsd: number }
/** One bar of the liquidity chart: the active liquidity between two prices, scaled to 0..1. */
export interface LiquidityBar { priceLow: number; priceHigh: number; liquidity: number }

export interface DexPool {
  id: number;
  /** The pool as the DEX names it (token0, token1 by ledger, fee). */
  key: PoolKeyRow;
  /** Shown first (the token the price is of). */
  base: DexToken;
  /** The price is in this token. */
  quote: DexToken;
  /** base is the DEX's token0. */
  base0: boolean;
  fee: FeePips;
  tickSpacing: number;
  /** quote per base, now. */
  price: number;
  tick: number;
  sqrtPriceX96: string;
  /** Active liquidity, raw. */
  liquidityRaw: string;
  tvlUsd: number;
  volume24hUsd: number;
  volume7dUsd: number;
  fees24hUsd: number;
  /** LP fees x 365 / TVL, percent. */
  apr: number;
  /** Price change in 24 h, percent. */
  change24h: number;
  swaps24h: number;
  /** Whole tokens the pool holds. */
  reserveBase: number;
  reserveQuote: number;
  /** Open positions. */
  positions: number;
  createdAt: number;
  createdDaysAgo: number;
  paused: boolean;
  /** One pool's charts (empty until its page asks /dex/pool). */
  days: DayPoint[];
  prices: PricePoint[];
  liquidity: LiquidityBar[];
}

/** The live pool list (live.ts fills it in place on every /dex/pools answer). */
export const POOLS: DexPool[] = [];

export function setPools(list: DexPool[]) {
  POOLS.splice(0, POOLS.length, ...list);
}

export const poolById = (id: number, pools: DexPool[] = POOLS): DexPool | undefined => pools.find((p) => p.id === id);

/** The pool of two tokens: the given tier, else the deepest. */
export const poolOf = (a: TokenSymbol, b: TokenSymbol, fee?: FeePips, pools: DexPool[] = POOLS): DexPool | undefined =>
  pools
    .filter((p) => ((p.base.symbol === a && p.quote.symbol === b) || (p.base.symbol === b && p.quote.symbol === a)) && (fee === undefined || p.fee === fee))
    .sort((x, y) => y.tvlUsd - x.tvlUsd)[0];

export const feeLabel = (fee: number) => FEE_TIERS.find((t) => t.fee === fee)?.label ?? `${fee / 10_000}%`;

/** The whole DEX's numbers (from /dex/stats), as the Pools page's tiles and charts draw them. */
export interface DexStats {
  tvlUsd: number;
  volume24hUsd: number;
  fees24hUsd: number;
  swaps24h: number;
  pools: number;
  tvlChange24h: number;
  volumeChange24h: number;
  days: DayPoint[];
}

export const EMPTY_STATS: DexStats = { tvlUsd: 0, volume24hUsd: 0, fees24hUsd: 0, swaps24h: 0, pools: 0, tvlChange24h: 0, volumeChange24h: 0, days: [] };

/** Symbols the DEX lists now (for pickers). */
export const listedSymbols = (): TokenSymbol[] => Object.keys(TOKENS);
