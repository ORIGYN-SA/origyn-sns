// The connected user's positions as the screens draw them: what each holds and owes comes from the canister's
// get_positions (computed there at the current price), what it collected so far and when it opened from the quoter's
// /dex/account. Pool activity rows come from the quoter's /dex/pool and /dex/activity.
import type { DexPool } from './pools';

export interface DexPosition {
  /** The position's number (Uniswap's tokenId). */
  id: number;
  pool: DexPool;
  /** Range in quote per base; full range is 0 .. Infinity. */
  lower: number;
  upper: number;
  fullRange: boolean;
  /** What the liquidity is worth now, whole tokens. */
  amountBase: number;
  amountQuote: number;
  /** Unclaimed fees, whole tokens. */
  feesBase: number;
  feesQuote: number;
  openedAt: number;
  /** Fees collected so far, USD. */
  collectedUsd: number;
  /** Fees earned each UTC day it was open (the quoter's count), oldest first. */
  feesByDay: { day: number; usd: number }[];
  /** The canister's own numbers, for the calls (token0 and token1 order). */
  raw: { liquidity: bigint; amount0: bigint; amount1: bigint; owed0: bigint; owed1: bigint; tickLower: number; tickUpper: number };
}

/** A position removed in full: what it earned while open. */
export interface ClosedPosition {
  id: number;
  pool: DexPool;
  lower: number;
  upper: number;
  fullRange: boolean;
  openedAt: number;
  closedAt: number;
  earnedUsd: number;
  removedUsd: number;
}

export const inRange = (p: DexPosition) => p.fullRange || (p.pool.price >= p.lower && p.pool.price <= p.upper);
export const positionUsd = (p: DexPosition) => p.amountBase * p.pool.base.priceUsd + p.amountQuote * p.pool.quote.priceUsd;
export const feesUsd = (p: DexPosition) => p.feesBase * p.pool.base.priceUsd + p.feesQuote * p.pool.quote.priceUsd;
/** Whether a position has fees to collect, by what the DEX owes it (a token with no USD price yet still counts). */
export const hasFees = (p: DexPosition) => p.raw.owed0 > 0n || p.raw.owed1 > 0n;

export type ActivityKind = 'swap' | 'add' | 'remove' | 'collect';
export interface PoolActivity {
  kind: ActivityKind;
  time: number;
  pool: DexPool;
  /** For a swap: the token sold first. Amounts in whole tokens. */
  amountBase: number;
  amountQuote: number;
  baseIn: boolean;
  account: string;
  /** null when the quoter has no USD price for a token in it: the row then shows no dollar value. */
  valueUsd: number | null;
}
