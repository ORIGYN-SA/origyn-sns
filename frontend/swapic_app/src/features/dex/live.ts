'use client';
// The DEX as the screens see it, live. The quoter answers what needs the whole history:
//   - tokens and their prices;
//   - pools and their stats;
//   - the user's past moves.
// The canister answers what must be exact for one user now: positions and the DEX balance. The ledgers answer wallet
// balances. useDexSync asks them all on a timer and writes one store, useDexLive, in the shapes the screens draw.
// Every amount there is whole tokens for drawing; the calls keep the raw numbers (walletRaw, dexRaw, a position's
// raw). A store write that changes nothing keeps the old object, so a screen never redraws for nothing.
import * as React from 'react';
import { useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query';
import { create } from 'zustand';
import { useWallets } from '@/lib/wallets/store';
import { hasDex } from './api/agents';
import { getBalances, getPositions, type PositionView } from './api/canister';
import { walletBalance } from './api/ledger';
import {
  ACTIVITY_MAX, allDexPools, allDexPositions, allDexTokens, dexActivity, dexPool, dexStats, type AccountPositionRow, type ActivityRow, type DexStatsRow, type DexTokenRow,
  type PoolKeyRow, type PoolRow,
} from './api/quoter';
import { MAX_TICK, MIN_TICK, baseIsToken0, priceAtTick, priceOfSqrt, whole, type Side } from './api/units';
import type { ClosedPosition, DexPosition, PoolActivity } from './data/account';
import { EMPTY_STATS, setPools, type DexPool, type DexStats, type FeePips } from './data/pools';
import { logoOf, setTokens, tokenOfLedger, type DexToken, type TokenStats } from './data/tokens';

const DAY = 86_400_000;

export type Place = 'wallet' | 'dex';
export type MoveKind = 'swap' | 'open' | 'add' | 'remove' | 'collect' | 'deposit' | 'withdraw' | 'createPool';

/** One thing the user did on the DEX, newest first in `moves` (the quoter's /dex/activity for the owner: the newest 100). */
export interface Move {
  id: number;
  kind: MoveKind;
  at: number;
  /** What left a place (negative) and what arrived (positive), whole tokens. */
  legs: { symbol: string; amount: number; place: Place }[];
  positionId?: number;
  poolId?: number;
}

type Balances = Record<string, number>;

export interface DexLive {
  /** Tokens and pools have answered at least once. */
  ready: boolean;
  /** The quoter did not answer the last time it was asked. */
  failed: boolean;
  /** The connected account's positions and DEX balance: `none` with no ICP wallet, `ready` once the canister's answers
   *  and the quoter's pools and tokens (which name them) are all in. */
  account: 'none' | 'loading' | 'failed' | 'ready';
  /** The log events the quoter's copy has applied. */
  tip: number;
  stats: DexStats;
  /** Every listed token's stats, deepest first. */
  tokenStats: TokenStats[];
  pools: DexPool[];
  positions: DexPosition[];
  /** Positions removed in full, newest first. */
  closed: ClosedPosition[];
  /** Whole tokens by symbol: the wallet's and the DEX balance's. */
  wallet: Balances;
  dex: Balances;
  /** Raw units by ledger, for the calls. */
  walletRaw: Record<string, bigint>;
  dexRaw: Record<string, bigint>;
  moves: Move[];
  /** Moves on every /dex/tokens answer (TOKENS is a table read in place). */
  version: number;
}

export const useDexLive = create<DexLive>()(() => ({
  ready: false, failed: false, account: 'none', tip: 0, stats: EMPTY_STATS, tokenStats: [], pools: [], positions: [], closed: [], wallet: {}, dex: {}, walletRaw: {}, dexRaw: {}, moves: [], version: 0,
}));

// ---------------------------------------------------------------- the answers in the screens' shapes

const num = (s: string | null | undefined): number => (s === null || s === undefined ? 0 : Number(s));
const side = (t: DexToken): Side => ({ ledger: t.ledger, symbol: t.symbol, decimals: t.decimals, priceUsd: t.priced ? t.priceUsd : null });
const sameKey = (a: PoolKeyRow, b: PoolKeyRow | null | undefined) => !!b && a.token0 === b.token0 && a.token1 === b.token1 && a.fee === b.fee;
/** A token1-per-token0 change, seen from the other side when base is token1. */
const changeSeen = (bps: number | null | undefined, base0: boolean) => {
  if (bps === null || bps === undefined) return 0;
  const c = bps / 10_000;
  return (base0 ? c : 1 / (1 + c) - 1) * 100;
};

export function tokenFromRow(row: DexTokenRow): DexToken {
  return {
    ledger: row.ledger, symbol: row.symbol, name: row.symbol, decimals: row.decimals, fee: BigInt(row.fee),
    priceUsd: num(row.priceUsd), priced: row.priceUsd !== null, change24h: (row.change24hBps ?? 0) / 100, logo: logoOf(row.ledger), paused: row.paused,
  };
}

export function poolFromRow(row: PoolRow): DexPool | null {
  const t0 = tokenOfLedger(row.token0);
  const t1 = tokenOfLedger(row.token1);
  if (!t0 || !t1) return null;
  const base0 = baseIsToken0(side(t0), side(t1));
  const r0 = whole(row.reserve0, t0.decimals);
  const r1 = whole(row.reserve1, t1.decimals);
  return {
    id: row.poolId, key: { token0: row.token0, token1: row.token1, fee: row.fee }, base: base0 ? t0 : t1, quote: base0 ? t1 : t0, base0,
    fee: row.fee as FeePips, tickSpacing: row.tickSpacing, price: priceOfSqrt(row.sqrtPriceX96, side(t0), side(t1), base0), tick: row.tick,
    sqrtPriceX96: row.sqrtPriceX96, liquidityRaw: row.liquidity, tvlUsd: num(row.tvlUsd), volume24hUsd: num(row.volume24hUsd),
    volume7dUsd: num(row.volume7dUsd), fees24hUsd: num(row.fees24hUsd), apr: (row.aprBps ?? 0) / 100, change24h: changeSeen(row.change24hBps, base0),
    swaps24h: row.swaps24h, reserveBase: base0 ? r0 : r1, reserveQuote: base0 ? r1 : r0, positions: row.positions, createdAt: row.createdAt,
    createdDaysAgo: Math.max(0, Math.floor((Date.now() - row.createdAt) / DAY)), paused: row.paused, days: [], prices: [], liquidity: [],
  };
}

export function statsFromRow(row: DexStatsRow): DexStats {
  return {
    tvlUsd: num(row.tvlUsd), volume24hUsd: num(row.volume24hUsd), fees24hUsd: num(row.fees24hUsd), swaps24h: row.swaps24h, pools: row.pools,
    tvlChange24h: (row.tvlChange24hBps ?? 0) / 100, volumeChange24h: (row.volumeChange24hBps ?? 0) / 100,
    days: row.days.map((d) => ({ day: d.day, tvlUsd: num(d.tvlUsd), volumeUsd: num(d.volumeUsd), feesUsd: num(d.feesUsd) })),
  };
}

/** The tokens of a pool in the DEX's order. */
export const tokensOf = (p: DexPool): [DexToken, DexToken] => (p.base0 ? [p.base, p.quote] : [p.quote, p.base]);

/** The pool's usable tick bounds (full range). */
export const fullTicks = (spacing: number): [number, number] => [Math.ceil(MIN_TICK / spacing) * spacing, Math.floor(MAX_TICK / spacing) * spacing];

export function positionFromView(v: PositionView, pools: DexPool[], account?: AccountPositionRow): DexPosition | null {
  const key = { token0: v.pool.token0.toText(), token1: v.pool.token1.toText(), fee: v.pool.fee };
  const pool = pools.find((p) => sameKey(p.key, key));
  if (!pool) return null;
  const [t0, t1] = tokensOf(pool);
  const [lo, hi] = fullTicks(pool.tickSpacing);
  const fullRange = v.tick_lower <= lo && v.tick_upper >= hi;
  const pa = priceAtTick(v.tick_lower, side(t0), side(t1), pool.base0);
  const pb = priceAtTick(v.tick_upper, side(t0), side(t1), pool.base0);
  const a0 = whole(v.amount0, t0.decimals);
  const a1 = whole(v.amount1, t1.decimals);
  const f0 = whole(v.tokens_owed0, t0.decimals);
  const f1 = whole(v.tokens_owed1, t1.decimals);
  return {
    id: Number(v.position_id), pool,
    lower: fullRange ? 0 : Math.min(pa, pb), upper: fullRange ? Infinity : Math.max(pa, pb), fullRange,
    amountBase: pool.base0 ? a0 : a1, amountQuote: pool.base0 ? a1 : a0, feesBase: pool.base0 ? f0 : f1, feesQuote: pool.base0 ? f1 : f0,
    openedAt: account?.openedAt ?? 0, collectedUsd: num(account?.collectedUsd),
    feesByDay: (account?.feesByDay ?? []).map((d) => ({ day: d.day, usd: num(d.usd) })),
    raw: { liquidity: v.liquidity, amount0: v.amount0, amount1: v.amount1, owed0: v.tokens_owed0, owed1: v.tokens_owed1, tickLower: v.tick_lower, tickUpper: v.tick_upper },
  };
}

/** A closed position from the quoter's account answer (the canister no longer has it). */
export function closedFromRow(a: AccountPositionRow, pools: DexPool[]): ClosedPosition | null {
  const pool = pools.find((p) => sameKey(p.key, a.pool));
  if (!pool || a.closedAt === null) return null;
  const [t0, t1] = tokensOf(pool);
  const [lo, hi] = fullTicks(pool.tickSpacing);
  const fullRange = a.tickLower <= lo && a.tickUpper >= hi;
  const pa = priceAtTick(a.tickLower, side(t0), side(t1), pool.base0);
  const pb = priceAtTick(a.tickUpper, side(t0), side(t1), pool.base0);
  return {
    id: a.positionId, pool, fullRange, lower: fullRange ? 0 : Math.min(pa, pb), upper: fullRange ? Infinity : Math.max(pa, pb),
    openedAt: a.openedAt, closedAt: a.closedAt, earnedUsd: num(a.collectedUsd), removedUsd: num(a.removedUsd),
  };
}

export function moveFromRow(a: ActivityRow, pools: DexPool[]): Move {
  return {
    id: a.eventId, kind: a.kind, at: a.at,
    ...(a.positionId !== null ? { positionId: a.positionId } : {}),
    ...(a.pool ? { poolId: pools.find((p) => sameKey(p.key, a.pool))?.id } : {}),
    legs: a.legs.flatMap((l) => {
      const t = tokenOfLedger(l.ledger);
      return t ? [{ symbol: t.symbol, amount: (l.direction === 'in' ? -1 : 1) * whole(l.amount, t.decimals), place: l.place }] : [];
    }),
  };
}

const shortAccount = (p: string | null) => (p ? `${p.slice(0, 5)}...${p.slice(-3)}` : 'Someone');

/** A pool's event as its activity list draws it (opens count as adds). */
export function poolActivityFromRow(a: ActivityRow, pool: DexPool): PoolActivity | null {
  const kind = a.kind === 'open' ? 'add' : a.kind;
  if (kind !== 'swap' && kind !== 'add' && kind !== 'remove' && kind !== 'collect') return null;
  const leg = (t: DexToken) => a.legs.filter((l) => l.ledger === t.ledger);
  const sum = (t: DexToken) => leg(t).reduce((s, l) => s + whole(l.amount, t.decimals), 0);
  return {
    kind, time: a.at, pool, amountBase: sum(pool.base), amountQuote: sum(pool.quote),
    baseIn: leg(pool.base).some((l) => l.direction === 'in'), account: shortAccount(a.owner), valueUsd: a.usd === null ? null : Number(a.usd),
  };
}

// ---------------------------------------------------------------- one pool's page

/** One pool with its charts and its last events (the pool page). */
export function usePoolDetail(pool: DexPool | undefined) {
  const q = useQuery({
    queryKey: ['dex', 'pool', pool?.key.token0, pool?.key.token1, pool?.key.fee],
    queryFn: ({ signal }) => dexPool(pool!.key, { signal }),
    enabled: !!pool && hasDex(),
    refetchInterval: 15_000,
  });
  return React.useMemo(() => {
    if (!pool) return { pool, recent: [] as PoolActivity[] };
    const d = q.data;
    if (!d) return { pool, recent: [] as PoolActivity[] };
    const flip = (v: number) => (pool.base0 ? v : v > 0 ? 1 / v : 0);
    const full: DexPool = {
      ...pool,
      days: d.days.map((x) => ({ day: x.day, tvlUsd: num(x.tvlUsd), volumeUsd: num(x.volumeUsd), feesUsd: num(x.feesUsd) })),
      prices: d.prices.map((x) => ({ t: x.t, price: flip(num(x.price)), volumeUsd: num(x.volumeUsd) })),
      liquidity: d.liquidity
        .map((b) => {
          const a = flip(num(b.priceLow));
          const c = flip(num(b.priceHigh));
          return { priceLow: Math.min(a, c), priceHigh: Math.max(a, c), liquidity: b.liquidity };
        })
        .sort((x, y) => x.priceLow - y.priceLow),
    };
    const recent = d.recent.flatMap((a) => poolActivityFromRow(a, full) ?? []);
    return { pool: full, recent };
  }, [pool, q.data]);
}

/** The DEX's latest events on every pool, newest first (the Pools page's Transactions). */
export function useDexActivity(limit = 50): PoolActivity[] {
  const pools = useDexLive((st) => st.pools);
  const q = useQuery({ queryKey: ['dex', 'activity', limit], queryFn: ({ signal }) => dexActivity({ limit }, { signal }), enabled: hasDex(), refetchInterval: 15_000 });
  return React.useMemo(
    () =>
      (q.data?.activity ?? []).flatMap((a) => {
        const pool = a.pool ? pools.find((p) => sameKey(p.key, a.pool)) : undefined;
        return pool ? poolActivityFromRow(a, pool) ?? [] : [];
      }),
    [q.data, pools],
  );
}

// ---------------------------------------------------------------- the timers

const same = (a: unknown, b: unknown) => JSON.stringify(a, (_, v) => (typeof v === 'bigint' ? `${v}n` : v)) === JSON.stringify(b, (_, v) => (typeof v === 'bigint' ? `${v}n` : v));

function put(patch: Partial<DexLive>) {
  const now = useDexLive.getState();
  const changed = (Object.keys(patch) as (keyof DexLive)[]).filter((k) => !same(now[k], patch[k]));
  if (changed.length) useDexLive.setState(Object.fromEntries(changed.map((k) => [k, patch[k]])) as Partial<DexLive>);
}

/** Asks the quoter, the canister and the ledgers on timers and keeps useDexLive current. Mount it on every DEX screen
 *  (the answers are shared, so two mounts ask once). */
export function useDexSync() {
  const on = hasDex();
  const owner = useWallets((s) => s.icp?.principal ?? null);
  const tokensQ = useQuery({ queryKey: ['dex', 'tokens'], queryFn: ({ signal }) => allDexTokens({ signal }), enabled: on, refetchInterval: 30_000 });
  const poolsQ = useQuery({ queryKey: ['dex', 'pools'], queryFn: ({ signal }) => allDexPools({ signal }), enabled: on && !!tokensQ.data, refetchInterval: 10_000 });
  const statsQ = useQuery({ queryKey: ['dex', 'stats'], queryFn: ({ signal }) => dexStats({ signal }), enabled: on, refetchInterval: 30_000 });
  const ledgers = React.useMemo(() => (tokensQ.data?.tokens ?? []).map((t) => t.ledger), [tokensQ.data]);
  const positionsQ = useQuery({ queryKey: ['dex', 'positions', owner], queryFn: () => getPositions(owner!), enabled: on && !!owner, refetchInterval: 15_000 });
  const balancesQ = useQuery({ queryKey: ['dex', 'balances', owner], queryFn: () => getBalances(owner!), enabled: on && !!owner, refetchInterval: 15_000 });
  const walletQ = useQuery({
    queryKey: ['dex', 'wallet', owner, ledgers.join(',')],
    queryFn: async () => Object.fromEntries(await Promise.all(ledgers.map(async (l) => [l, await walletBalance(l, owner!)] as const))),
    enabled: on && !!owner && ledgers.length > 0,
    refetchInterval: 15_000,
  });
  // every position the owner opened, and its newest moves
  const accountQ = useQuery({
    queryKey: ['dex', 'account', owner],
    queryFn: async ({ signal }) => {
      const [held, moves] = await Promise.all([allDexPositions(owner!, { signal }), dexActivity({ owner: owner!, limit: ACTIVITY_MAX }, { signal })]);
      return { positions: held.positions, activity: moves.activity };
    },
    enabled: on && !!owner,
    refetchInterval: 15_000,
  });

  React.useEffect(() => {
    if (!tokensQ.data) return;
    const list = tokensQ.data.tokens.map(tokenFromRow);
    setTokens(list);
    const tokenStats = tokensQ.data.tokens
      .map((r, i): TokenStats => ({
        token: list[i]!, tvlUsd: num(r.tvlUsd), volume24hUsd: num(r.volume24hUsd), prices: (r.prices7d ?? []).map((x) => ({ t: x.t, value: num(x.price) })),
      }))
      .sort((a, b) => b.tvlUsd - a.tvlUsd);
    put({ tokenStats, version: useDexLive.getState().version + (same(list, prevTokens) ? 0 : 1), tip: Math.max(useDexLive.getState().tip, tokensQ.data.tip) });
    prevTokens = list;
  }, [tokensQ.data]);

  React.useEffect(() => {
    if (!poolsQ.data || !tokensQ.data) return;
    const pools = poolsQ.data.pools.flatMap((r) => poolFromRow(r) ?? []);
    setPools(pools);
    put({ pools, ready: true, tip: Math.max(useDexLive.getState().tip, poolsQ.data.tip) });
  }, [poolsQ.data, tokensQ.data]);

  React.useEffect(() => {
    put({ failed: !!(tokensQ.error || poolsQ.error) });
  }, [tokensQ.error, poolsQ.error]);

  React.useEffect(() => {
    if (statsQ.data) put({ stats: statsFromRow(statsQ.data) });
  }, [statsQ.data]);

  const pools = useDexLive((s) => s.pools);
  const poolsReady = useDexLive((s) => s.ready);
  const quoterFailed = useDexLive((s) => s.failed);
  React.useEffect(() => {
    // what was read stays shown when a later read fails; nothing read yet and an error is a failure, not an empty account
    const account = !owner ? 'none'
      : poolsReady && positionsQ.data && balancesQ.data ? 'ready'
        : quoterFailed || positionsQ.error || balancesQ.error ? 'failed' : 'loading';
    put({ account });
  }, [owner, poolsReady, quoterFailed, positionsQ.data, balancesQ.data, positionsQ.error, balancesQ.error]);

  React.useEffect(() => {
    // another wallet (or none) shows nothing of the last one's while its own loads, and nothing at all when its reads
    // fail (the reads are per owner, so the last one's answers never apply to it)
    if (owner !== shownFor) {
      put({ positions: [], closed: [], wallet: {}, dex: {}, walletRaw: {}, dexRaw: {}, moves: [] });
      shownFor = owner;
    }
    if (!owner) return;
    const acct = new Map((accountQ.data?.positions ?? []).map((p) => [p.positionId, p]));
    if (positionsQ.data) put({ positions: positionsQ.data.flatMap((v) => positionFromView(v, pools, acct.get(Number(v.position_id))) ?? []) });
    if (accountQ.data) {
      put({
        moves: accountQ.data.activity.map((a) => moveFromRow(a, pools)),
        closed: accountQ.data.positions.flatMap((a) => closedFromRow(a, pools) ?? []).sort((x, y) => y.closedAt - x.closedAt),
      });
    }
    if (balancesQ.data) {
      const raw = Object.fromEntries(balancesQ.data.filter((b) => b.account.subaccount.length === 0).map((b) => [b.token.toText(), b.amount]));
      put({ dexRaw: raw, dex: wholeBySymbol(raw) });
    }
    if (walletQ.data) put({ walletRaw: walletQ.data, wallet: wholeBySymbol(walletQ.data) });
  }, [owner, pools, positionsQ.data, accountQ.data, balancesQ.data, walletQ.data]);
}

let prevTokens: DexToken[] = [];
/** The wallet whose account useDexLive holds (one for every mount of useDexSync). */
let shownFor: string | null = null;

function wholeBySymbol(raw: Record<string, bigint>): Balances {
  const out: Balances = {};
  for (const [ledger, amount] of Object.entries(raw)) {
    const t = tokenOfLedger(ledger);
    if (t) out[t.symbol] = whole(amount, t.decimals);
  }
  return out;
}

// ---------------------------------------------------------------- after an action

/** Reads everything again: the canister's answers at once, the quoter's once its copy has applied `eventId` (it follows
 *  the log about once a second; after 15 s the app reads anyway). */
export async function refreshAfter(client: QueryClient, eventId: bigint | number | null) {
  void client.invalidateQueries({ queryKey: ['dex', 'positions'] });
  void client.invalidateQueries({ queryKey: ['dex', 'balances'] });
  void client.invalidateQueries({ queryKey: ['dex', 'wallet'] });
  const target = eventId === null ? null : Number(eventId);
  const until = Date.now() + 15_000;
  while (target !== null && Date.now() < until) {
    try {
      // the smallest answer that carries the tip
      const t = await dexActivity({ limit: 1 });
      if (t.tip > target) break;
    } catch {
      break;
    }
    await new Promise((r) => setTimeout(r, 700));
  }
  await client.invalidateQueries({ queryKey: ['dex'] });
}

export const useRefreshDex = () => {
  const client = useQueryClient();
  return React.useCallback((eventId: bigint | number | null) => refreshAfter(client, eventId), [client]);
};
