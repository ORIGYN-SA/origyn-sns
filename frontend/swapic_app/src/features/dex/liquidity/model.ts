// The math of a new position (Uniswap v3 style) and the default draft. Prices are
// quote per base (the pool's own direction); a range snaps to the fee tier's tick spacing, as the canister would; the
// second amount follows from the first, the range and the price. Nothing here is shown raw: no ticks, no liquidity.
import { FEE_TIERS, fmt, poolOf, tokenList, tokenOrStandIn, type DexPool, type DexToken, type FeePips, type LiquidityBar, type TokenSymbol } from '../data';
import { useDexLive } from '../live';

export type Preset = 'full' | 'wide' | 'narrow' | 'custom';
export const PRESETS: { value: Preset; label: string }[] = [
  { value: 'full', label: 'Full range' },
  { value: 'wide', label: 'Wide' },
  { value: 'narrow', label: 'Narrow' },
  { value: 'custom', label: 'Custom' },
];

export type PayFrom = 'wallet' | 'dex';
/** Which tokens a range takes at the price now: both inside it, only the base below it, only the quote above it. */
export type Needs = 'both' | 'base' | 'quote';

const LN_TICK = Math.log(1.0001);
const tickOf = (price: number, b: DexToken, q: DexToken) => Math.log(price * 10 ** (q.decimals - b.decimals)) / LN_TICK;
const priceAt = (tick: number, b: DexToken, q: DexToken) => 1.0001 ** tick / 10 ** (q.decimals - b.decimals);

/** The nearest price the tier allows (a multiple of its tick spacing). */
export const snap = (price: number, spacing: number, b: DexToken, q: DexToken) => priceAt(Math.round(tickOf(price, b, q) / spacing) * spacing, b, q);
/** One tick spacing up or down from a price (the − and + buttons). */
export const stepOf = (price: number, spacing: number, b: DexToken, q: DexToken, dir: 1 | -1) =>
  priceAt((Math.round(tickOf(price, b, q) / spacing) + dir) * spacing, b, q);

/** The range a preset means around a price: full range, about −20% / +25%, or about −5% / +5%. */
export function presetRange(preset: Exclude<Preset, 'custom'>, price: number, spacing: number, b: DexToken, q: DexToken): [number, number] {
  if (preset === 'full') return [0, Infinity];
  const [lo, hi] = preset === 'wide' ? [0.8, 1.25] : [0.95, 1 / 0.95];
  return [snap(price * lo, spacing, b, q), snap(price * hi, spacing, b, q)];
}

export const needsOf = (price: number, lower: number, upper: number): Needs => (price <= lower ? 'base' : price >= upper ? 'quote' : 'both');

/** Base and quote a unit of liquidity holds in a range at this price (only their ratio is used). */
function perUnit(price: number, lower: number, upper: number) {
  const sp = Math.sqrt(price);
  return { base: 1 / sp - (upper === Infinity ? 0 : 1 / Math.sqrt(upper)), quote: sp - Math.sqrt(lower) };
}
/** The quote amount that goes with this much base (range around the price). */
export const quoteFor = (base: number, price: number, lower: number, upper: number) => {
  const u = perUnit(price, lower, upper);
  return (base / u.base) * u.quote;
};
/** The base amount that goes with this much quote. */
export const baseFor = (quote: number, price: number, lower: number, upper: number) => {
  const u = perUnit(price, lower, upper);
  return (quote / u.quote) * u.base;
};

/** The decimals worth showing for a token: down to about a cent (ckUSDC 2, ICP 3, ckBTC 7, OGY 0). */
export const centDigits = (t: DexToken) => (t.priceUsd > 0 ? Math.min(t.decimals, Math.max(0, Math.ceil(Math.log10(t.priceUsd * 100)))) : Math.min(t.decimals, 6));
/** An amount with its token's cent precision: 525.97 ckUSDC, 101.123 ICP. */
export const amountOf = (v: number, t: DexToken) => (fmt.STABLES.has(t.symbol) ? fmt.tokenAmount(v, t) : fmt.amount(v, centDigits(t)));
/** An amount as an input's text: plain digits and a dot, to the token's cent precision. */
export function inputText(v: number, t: DexToken): string {
  if (!(v > 0) || !Number.isFinite(v)) return '';
  return v.toFixed(centDigits(t)).replace(/\.0+$|(\.\d*?)0+$/, '$1');
}
export const parseAmount = (text: string) => {
  const v = Number(text);
  return text.trim() === '' || !Number.isFinite(v) || v < 0 ? 0 : v;
};

/** The token's ledger fee in whole tokens. */
export const ledgerFee = (t: DexToken) => Number(t.fee) / 10 ** t.decimals;
export const walletBalance = (t: DexToken) => useDexLive.getState().wallet[t.symbol] ?? 0;
export const dexBalance = (t: DexToken) => useDexLive.getState().dex[t.symbol] ?? 0;
/** What can go in from where: the wallet keeps two ledger fees per token (the approve and the deposit). */
export const spendable = (t: DexToken, from: PayFrom) => (from === 'dex' ? dexBalance(t) : Math.max(0, walletBalance(t) - 2 * ledgerFee(t)));

export interface TierFacts {
  fee: FeePips;
  label: string;
  pool: DexPool | null;
  /** The tier's share of the pair's liquidity (TVL), 0..1; null when the tier has no pool. */
  share: number | null;
}
/** The four tiers for a pair, with their own numbers. */
export function tiersOf(a: TokenSymbol, b: TokenSymbol): TierFacts[] {
  const rows = FEE_TIERS.map((t) => ({ fee: t.fee, label: t.label, pool: poolOf(a, b, t.fee) ?? null }));
  const total = rows.reduce((s, r) => s + (r.pool?.tvlUsd ?? 0), 0);
  return rows.map((r) => ({ ...r, share: r.pool && total > 0 ? r.pool.tvlUsd / total : null }));
}
export const spacingOf = (fee: FeePips) => FEE_TIERS.find((t) => t.fee === fee)?.tickSpacing ?? 60;

/** The chart's price span: the pool's liquidity bars, and room around the price for the presets. */
export function domainOf(bars: LiquidityBar[], price: number): [number, number] {
  const first = bars[0];
  const last = bars[bars.length - 1];
  let lo = price * 0.62;
  let hi = price * 1.42;
  if (first && last) {
    lo = Math.min(lo, first.priceLow);
    hi = Math.max(hi, last.priceHigh);
  }
  return [lo, hi];
}

/** A new position as a board opens it. */
export interface DraftInit {
  /** The pool's base and quote (prices are quote per base). */
  base: TokenSymbol;
  quote: TokenSymbol;
  fee: FeePips;
  preset: Preset;
  /** A custom range (snapped on open). */
  range?: [number, number];
  /** A new pool's starting price, as typed. */
  startText?: string;
  /** The base amount typed. */
  baseText?: string;
  payFrom?: PayFrom;
}

/** New position's first draft: the deepest pool's pair and tier, else ICP / ckUSDC at 0.3% (or the first two tokens the
 *  DEX lists), the Wide range. */
export function defaultDraft(pools: DexPool[]): DraftInit {
  const deepest = [...pools].sort((a, b) => b.tvlUsd - a.tvlUsd)[0];
  if (deepest) return { base: deepest.base.symbol, quote: deepest.quote.symbol, fee: deepest.fee, preset: 'wide' };
  const listed = tokenList().map((t) => t.symbol);
  const pair = listed.includes('ICP') && listed.includes('ckUSDC') ? ['ICP', 'ckUSDC'] : listed.slice(0, 2);
  return { base: pair[0] ?? 'ICP', quote: pair[1] ?? 'ckUSDC', fee: 3000, preset: 'wide' };
}

export const tokenOf = (s: TokenSymbol): DexToken => tokenOrStandIn(s);
