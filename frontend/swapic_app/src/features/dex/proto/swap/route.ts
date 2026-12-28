// The swap part: the quoter's ICP to ICP quote as the swap screens draw it (no split at launch, Jeff 2026-12-16: one route
// of 1 to 4 pools). The quoter prices the route on its copy of the DEX and checks it with the canister's quote_many; the
// card shows what lands where the swap pays out, the minimum (the quote's limit, what the swap call is held to), the
// price impact and the LP fees.
import type { UiToken } from '@/components/ui/token-types';
import { ApiError } from '@/lib/api/http';
import { fmt, tokenList, type DexPool, type DexRoute, type DexToken, type QuoteHop } from '../../data';
import type { DexQuote as QuoterQuote } from '../../api/quoter';
import { whole } from '../../api/units';
import { IMPACT_WARN_BPS } from '../../trade/fixtures';
import type { Place } from '../store';

export type { Place };

/** The form's token as a DEX token: an ICP ledger the DEX lists, matched by its principal. */
/** The quoter allows a caller two quotes in flight: a quote refused for that alone (reasonCode inFlight) is asked again
 *  shortly, at most three times, never shown as the DEX not answering. Any other rate limit shows at once: asking again
 *  would only add to a busy quoter. */
export const retryBusy = (n: number, e: unknown): boolean =>
  n < 3 && e instanceof ApiError && e.code === 'rateLimited' && e.reasonCode === 'inFlight';
export const BUSY_RETRY_MS = 400;

export const dexTokenOf = (t: UiToken | null | undefined): DexToken | null =>
  t && t.chain_type === 'ICP' ? tokenList().find((d) => d.ledger === t.address) ?? null : null;

/** Both picked tokens are ICP tokens the DEX lists (and not the same one): the Swap tab shows the DEX swap. */
export function isDexPair(f: { from: UiToken | null; to: UiToken | null }): boolean {
  const a = dexTokenOf(f.from);
  const b = dexTokenOf(f.to);
  return !!a && !!b && a.ledger !== b.ledger;
}

/** Whole tokens to smallest units (as data/quotes.ts writes them). */
export const units = (amount: number, t: Pick<DexToken, 'decimals'>) =>
  BigInt(Math.round(Math.max(0, amount) * 10 ** Math.min(t.decimals, 12))) * 10n ** BigInt(Math.max(0, t.decimals - 12));

/** A token amount on the swap screens: the DEX's way (stable coins with cents, the rest with the digits they need) but
 *  never shortened to 1.25M, as the live swap never writes an amount short. */
export function swapAmount(v: number, t: Pick<DexToken, 'symbol'>): string {
  const a = Math.abs(v);
  if (a >= 1_000_000) return v.toLocaleString('en-US', { maximumFractionDigits: fmt.STABLES.has(t.symbol) ? 2 : 0, minimumFractionDigits: fmt.STABLES.has(t.symbol) ? 2 : 0 });
  return fmt.tokenAmount(v, t);
}

/** A token's ledger fee in whole tokens. */
export const feeOf = (t: DexToken) => fmt.whole(t.fee, t);

export interface ProtoRoute {
  /** The pools' ids in order: the same route keeps its key as the amount changes. */
  key: string;
  /** The hops as the quote model writes them (the route box draws them). */
  route: DexRoute;
  amountIn: number;
  /** What the last pool pays out, whole tokens (before the output's ledger fee). */
  out: number;
  /** The price move this trade makes, basis points (fees left out). */
  impactBps: number;
  lpFeesUsd: number;
}

/** The quoter's route with the screens' pools and tokens: null while a pool or token it names is not in the store yet. */
export function protoRouteOf(q: QuoterQuote, pools: DexPool[], to: Place): ProtoRoute | null {
  const tokenOfLedger = (l: string) => tokenList().find((t) => t.ledger === l);
  const tin = tokenOfLedger(q.route.tokenIn);
  if (!tin) return null;
  const hops: QuoteHop[] = [];
  let lp = 0;
  for (const h of q.route.hops) {
    const pool = pools.find((p) => p.key.token0 === h.pool.token0 && p.key.token1 === h.pool.token1 && p.key.fee === h.pool.fee);
    const a = tokenOfLedger(h.tokenIn);
    const b = tokenOfLedger(h.tokenOut);
    if (!pool || !a || !b) return null;
    lp += whole(h.lpFee, a.decimals) * a.priceUsd;
    hops.push({ pool, tokenIn: a, tokenOut: b, fee: pool.fee, amountIn: h.amountIn, amountOut: h.amountOut });
  }
  const tout = hops[hops.length - 1]?.tokenOut;
  if (!tout) return null;
  // the quote's amountOut is what lands; a wallet delivery's ledger fee comes out of what the last pool pays
  const landedRaw = BigInt(q.amountOut);
  const outRaw = landedRaw + (to === 'wallet' ? tout.fee : 0n);
  return {
    key: hops.map((h) => `${h.pool.id}`).join('.'),
    amountIn: whole(q.amountIn, tin.decimals),
    out: whole(outRaw, tout.decimals),
    impactBps: q.priceImpactBps,
    lpFeesUsd: lp,
    route: {
      hops,
      amountIn: q.amountIn,
      amountOut: q.amountOut,
      // exactIn's limit is the minimum that lands (exactOut's is the most paid; the panel asks exactIn only)
      minOut: q.side === 'exactIn' ? q.limit : q.amountOut,
      priceImpactBps: q.priceImpactBps,
      lpFeesUsd: lp,
      ledgerFees: [],
      steps: 0,
    },
  };
}

/** One route as its card says it: what lands where the swap pays out, the minimum, the impact, the fees. */
export interface RouteCard {
  key: string;
  route: DexRoute;
  best: boolean;
  /** Whole tokens that land (after the output's ledger fee when it lands in the wallet). */
  landed: number;
  amountText: string;
  usd: number;
  usdText: string;
  min: number;
  minText: string;
  impactBps: number;
  impactText: string;
  impactWarn: boolean;
  lpText: string;
  /** Against the best route, in dollars; null on the best. */
  diffText: string | null;
}

/** The card of a quote's route: what lands (where the swap pays out) is the quote's amountOut, the minimum its limit (the
 *  swap call's amount_out_minimum). */
export function routeCards(routes: ProtoRoute[], tout: DexToken): RouteCard[] {
  return routes.map((r, i): RouteCard => {
    const landed = whole(r.route.amountOut, tout.decimals);
    const min = whole(r.route.minOut, tout.decimals);
    return {
      key: r.key,
      route: r.route,
      best: i === 0,
      landed,
      amountText: swapAmount(landed, tout),
      usd: landed * tout.priceUsd,
      usdText: fmt.usd(landed * tout.priceUsd, { compact: false }),
      min,
      minText: `${swapAmount(min, tout)} ${tout.symbol}`,
      impactBps: r.impactBps,
      impactText: fmt.pct(r.impactBps / 100),
      impactWarn: r.impactBps >= IMPACT_WARN_BPS,
      lpText: fmt.usd(r.lpFeesUsd, { compact: false }),
      diffText: null,
    };
  });
}
