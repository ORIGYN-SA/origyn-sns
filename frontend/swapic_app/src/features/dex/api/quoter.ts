// The quoter's /dex answers (contract: docs/superpowers/specs/2026-12-21-dex-quoter-api.md, local). Amounts are raw nat
// strings, USD values dollar strings or null, times Unix ms. Every answer carries `tip`, the log events the quoter's copy of
// the DEX has applied: after an action the app waits until tip > the action's event_id before it trusts a read. Every list
// that grows comes a page at a time: `next` is where the next page starts, null on the last (allPages reads them all).
import { getJson } from '@/lib/api/http';
import { dexConfig } from './agents';

export interface DexTokenRow {
  ledger: string;
  symbol: string;
  decimals: number;
  fee: string;
  priceUsd: string | null;
  paused: boolean;
  tvlUsd?: string | null;
  volume24hUsd?: string;
  change24hBps?: number | null;
  prices7d?: { t: number; price: string }[];
}
export interface PoolKeyRow { token0: string; token1: string; fee: number }
export interface PoolRow extends PoolKeyRow {
  poolId: number;
  tickSpacing: number;
  tick: number;
  sqrtPriceX96: string;
  liquidity: string;
  reserve0: string;
  reserve1: string;
  /** token1 per token0 in whole tokens. */
  price: string;
  tvlUsd: string | null;
  volume24hUsd: string;
  volume7dUsd: string;
  fees24hUsd: string;
  fees7dUsd: string;
  aprBps: number | null;
  change24hBps: number | null;
  swaps24h: number;
  positions: number;
  createdAt: number;
  paused: boolean;
}
export interface DayRow { day: number; tvlUsd: string; volumeUsd: string; feesUsd: string }
export interface PriceRow { t: number; price: string; volumeUsd: string }
export interface LiquidityRow { priceLow: string; priceHigh: string; liquidity: number }
export type ActivityKind = 'swap' | 'deposit' | 'withdraw' | 'open' | 'add' | 'remove' | 'collect' | 'createPool';
export interface ActivityLeg { ledger: string; amount: string; direction: 'in' | 'out'; place: 'wallet' | 'dex' }
export interface ActivityRow {
  eventId: number;
  at: number;
  kind: ActivityKind;
  owner: string | null;
  pool: PoolKeyRow | null;
  positionId: number | null;
  legs: ActivityLeg[];
  usd: string | null;
}
export interface PathHop { intermediaryToken: string; fee: number }
export interface QuoteHop { pool: PoolKeyRow; tokenIn: string; tokenOut: string; amountIn: string; amountOut: string; lpFee: string }
/** The canister's SwapRoute, field names as in can.did and nats as strings: converted to candid and passed to swap. */
export type SwapRouteJson =
  | { ExactInput: { token_in: string; path: { intermediary_token: string; fee: number }[]; amount_in: string; amount_out_minimum: string } }
  | { ExactOutput: { token_out: string; path: { intermediary_token: string; fee: number }[]; amount_out: string; amount_in_maximum: string } };
export interface DexQuote {
  tip: number;
  side: 'exactIn' | 'exactOut';
  amountIn: string;
  amountOut: string;
  limit: string;
  slippageBps: number;
  slippageAuto: boolean;
  priceImpactBps: number;
  walletCost?: string;
  route: { tokenIn: string; path: PathHop[]; hops: QuoteHop[] };
  swapRoute: SwapRouteJson;
  usd: { in: string | null; out: string | null };
}

export interface QuoteAsk {
  tokenIn: string;
  tokenOut: string;
  amount: bigint;
  side: 'exactIn' | 'exactOut';
  from: 'wallet' | 'dex';
  to: 'wallet' | 'dex';
  /** Omitted: the quoter's automatic slippage. */
  slippageBps?: number;
}

const url = (path: string) => `${dexConfig().apiBase.replace(/\/$/, '')}${path}`;
type Opts = { signal?: AbortSignal };

/** A page of a list, and the cursor of the next page: null on the last. */
interface Paged { tip: number; next: number | null }
type Page = { after?: number; limit?: number };

/** More pages than any list should ever need: a cursor that never ends stops here. */
export const MAX_PAGES = 50;

/** Every page of a list, from the first: the rows joined, and the oldest tip among the pages (what all of them have applied). */
export async function allPages<T, A extends Paged>(read: (after: number | undefined) => Promise<A>, rows: (a: A) => T[]): Promise<{ tip: number; rows: T[] }> {
  const out: T[] = [];
  let tip = Infinity;
  let after: number | undefined;
  for (let n = 0; n < MAX_PAGES; n++) {
    const page = await read(after);
    out.push(...rows(page));
    tip = Math.min(tip, page.tip);
    // a cursor that does not move on would ask the same page for ever
    if (page.next === null || page.next === after) break;
    after = page.next;
  }
  return { tip: tip === Infinity ? 0 : tip, rows: out };
}

export const dexTokens = (q: Page = {}, o?: Opts) =>
  getJson<Paged & { tokens: DexTokenRow[] }>(url('/dex/tokens'), { after: q.after, limit: q.limit }, o);
/** Every approved token, in the order the DEX approved them. */
export const allDexTokens = (o?: Opts) => allPages((after) => dexTokens({ after }, o), (a) => a.tokens).then((a) => ({ tip: a.tip, tokens: a.rows }));
export interface DexStatsRow {
  tip: number;
  tvlUsd: string | null;
  volume24hUsd: string;
  fees24hUsd: string;
  swaps24h: number;
  pools: number;
  tvlChange24hBps: number | null;
  volumeChange24hBps: number | null;
  days: DayRow[];
}
export const dexStats = (o?: Opts) => getJson<DexStatsRow>(url('/dex/stats'), undefined, o);
export const dexPools = (q: Page = {}, o?: Opts) =>
  getJson<Paged & { pools: PoolRow[] }>(url('/dex/pools'), { after: q.after, limit: q.limit }, o);
/** No TVL sorts below a TVL of 0. */
const tvlOf = (p: PoolRow) => (p.tvlUsd === null ? -1 : Number(p.tvlUsd));
/** Every pool, TVL high to low, then by id. The quoter pages by id (TVL moves between two pages), so the order is the app's. */
export const allDexPools = (o?: Opts) =>
  allPages((after) => dexPools({ after }, o), (a) => a.pools).then((a) => ({
    tip: a.tip,
    pools: a.rows.sort((x, y) => tvlOf(y) - tvlOf(x) || x.poolId - y.poolId),
  }));
export const dexPool = (k: PoolKeyRow, o?: Opts) =>
  getJson<{ tip: number; pool: PoolRow; days: DayRow[]; prices: PriceRow[]; liquidity: LiquidityRow[]; recent: ActivityRow[] }>(
    url('/dex/pool'), { token0: k.token0, token1: k.token1, fee: k.fee }, o,
  );
export const dexQuote = (a: QuoteAsk, o?: Opts) =>
  getJson<DexQuote>(url('/dex/quote'), {
    tokenIn: a.tokenIn, tokenOut: a.tokenOut, amount: a.amount.toString(), side: a.side, from: a.from, to: a.to, slippageBps: a.slippageBps,
  }, o);
export interface AccountPositionRow {
  positionId: number;
  pool: PoolKeyRow;
  tickLower: number;
  tickUpper: number;
  openedAt: number;
  closedAt: number | null;
  collected0: string;
  collected1: string;
  collectedUsd: string | null;
  removedUsd: string | null;
  feesByDay: { day: number; usd: string }[];
}
/** A page of an owner's positions, every one it ever opened, in opening order. */
export const dexAccount = (owner: string, q: Page = {}, o?: Opts) =>
  getJson<Paged & { positions: AccountPositionRow[] }>(url('/dex/account'), { owner, after: q.after, limit: q.limit }, o);
/** Every position the owner ever opened, closed ones too. */
export const allDexPositions = (owner: string, o?: Opts) =>
  allPages((after) => dexAccount(owner, { after }, o), (a) => a.positions).then((a) => ({ tip: a.tip, positions: a.rows }));
export interface ActivityAsk {
  /** At most 100 (the quoter's most); 50 when omitted. */
  limit?: number;
  /** Only events before this one: the `next` of the page before. */
  before?: number;
  /** One owner's (its default account), or one pool's (by id; a route through it included); not both. */
  owner?: string;
  pool?: number;
  kind?: ActivityKind;
}
/** The most rows a page of activity holds. */
export const ACTIVITY_MAX = 100;
/** A page of the DEX's activity, newest first. */
export const dexActivity = (q: ActivityAsk = {}, o?: Opts) =>
  getJson<Paged & { activity: ActivityRow[] }>(url('/dex/activity'), { limit: q.limit, before: q.before, owner: q.owner, pool: q.pool, kind: q.kind }, o);
