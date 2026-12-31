// The numbers the positions screens show, worked out from a live position (../live.ts).
// How the canister counts (swapic_dex can.did): a delivery to a wallet lands after the ledger fee, one kept in the DEX
// balance lands in full; a withdrawal pays the amount plus the ledger fee from the DEX balance (so the most is balance - fee);
// a wallet deposit (Deposit, or Add from the wallet) goes through an ICRC-2 approval first: the wallet pays the amount plus two
// ledger fees (the approval's and the transfer's) and the DEX gets exactly the amount.
import { feesUsd, fmt, inRange, positionUsd, type DexPool, type DexPosition, type DexToken } from '../data';

export type { ClosedPosition } from '../data';

const DAY = 86_400_000;

/** The ICP chain badge on a token logo (the token sits in a wallet on ICP). */
export const ICP_BADGE = '/images/logo/chains-logos/icp.svg';

export type SendTo = 'wallet' | 'dex';

/** A token amount as the app writes it: stable coins with two decimals (16.40), the rest as fmt.amount (3.2139). */
export const STABLE = fmt.STABLES;
export const amountText = (v: number, t: DexToken) =>
  STABLE.has(t.symbol) && Math.abs(v) >= 0.01 ? v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }) : fmt.amount(v);
/** 3.2139 ICP */
export const amt = (v: number, t: DexToken) => `${amountText(v, t)} ${t.symbol}`;
/** What some token amounts are worth: dollars when every token has a USD price, else the amounts themselves, one per
 *  token (a token with no price yet never counts as $0). */
export function worthText(parts: { token: DexToken; amount: number }[], opts: { compact?: boolean } = { compact: false }): string {
  const byToken = new Map<string, { token: DexToken; amount: number }>();
  for (const x of parts) {
    if (x.amount <= 0) continue;
    const e = byToken.get(x.token.ledger);
    byToken.set(x.token.ledger, { token: x.token, amount: (e?.amount ?? 0) + x.amount });
  }
  const shown = [...byToken.values()];
  return shown.every((x) => x.token.priced)
    ? fmt.usd(shown.reduce((a, x) => a + x.amount * x.token.priceUsd, 0), opts)
    : shown.map((x) => amt(x.amount, x.token)).join(' + ');
}
/** A position's value and its unclaimed fees, by that rule. */
export const positionWorth = (p: DexPosition, opts?: { compact?: boolean }) =>
  worthText([{ token: p.pool.base, amount: p.amountBase }, { token: p.pool.quote, amount: p.amountQuote }], opts);
export const feesWorth = (p: DexPosition, opts?: { compact?: boolean }) =>
  worthText([{ token: p.pool.base, amount: p.feesBase }, { token: p.pool.quote, amount: p.feesQuote }], opts);

/** A rate with one decimal: 78.9% */
export const rate = (v: number) => `${v.toFixed(1)}%`;

/** A token's ledger fee in whole tokens. */
export const ledgerFee = (t: DexToken) => Number(t.fee) / 10 ** t.decimals;
/** What a wallet deposit costs on top of the amount: the approval's ledger fee and the transfer's. */
export const depositFees = (t: DexToken) => 2 * ledgerFee(t);

/** ICP / ckUSDC */
export const pairName = (pool: DexPool) => `${pool.base.symbol} / ${pool.quote.symbol}`;
/** ckUSDC per ICP */
export const unitOf = (pool: DexPool, flip = false) => (flip ? `${pool.base.symbol} per ${pool.quote.symbol}` : `${pool.quote.symbol} per ${pool.base.symbol}`);

/** 8 Dec */
export const dayText = (t: number) => new Date(t).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', timeZone: 'UTC' });

/** Fees a position earned since it opened (collected and unclaimed), USD. */
export const earnedUsd = (p: DexPosition) => p.collectedUsd + feesUsd(p);

/** Fee APR since the position opened: what it earned a day, for a year, over its value now. */
export function feeApr(p: DexPosition): number {
  const days = Math.max(1, (Date.now() - p.openedAt) / DAY);
  const value = positionUsd(p);
  return value > 0 ? ((earnedUsd(p) / days) * 365 * 100) / value : 0;
}

/** Each token's part of the position's value, percent: [base, quote]. */
export function sharesOf(p: DexPosition): [number, number] {
  const b = p.amountBase * p.pool.base.priceUsd;
  const q = p.amountQuote * p.pool.quote.priceUsd;
  return b + q === 0 ? [0, 0] : [(b * 100) / (b + q), (q * 100) / (b + q)];
}

/** The position's range as one price direction shows it: quote per base, or flipped (base per quote). */
export interface RangeView { lower: number; upper: number; price: number; full: boolean; inRange: boolean }
export function rangeView(p: DexPosition, flip = false): RangeView {
  const inv = (v: number) => (v === 0 ? Infinity : v === Infinity ? 0 : 1 / v);
  return flip
    ? { lower: inv(p.upper), upper: inv(p.lower), price: inv(p.pool.price), full: p.fullRange, inRange: inRange(p) }
    : { lower: p.lower, upper: p.upper, price: p.pool.price, full: p.fullRange, inRange: inRange(p) };
}

/** Where the range and the price sit on a small bar, percent of its width. Full range fills it, the price in the middle. */
export function barSpots(r: RangeView): { left: number; right: number; now: number } {
  if (r.full) return { left: 0, right: 100, now: 50 };
  const lo = Math.min(r.lower, r.price);
  const hi = Math.max(r.upper, r.price);
  const pad = (hi - lo) * 0.25;
  const at = (v: number) => ((v - (lo - pad)) * 100) / (hi - lo + 2 * pad);
  return { left: at(r.lower), right: at(r.upper), now: at(r.price) };
}

/** What lands per token when a share of the position is removed: that share of each token plus all its earned fees. */
export interface Landing { t: DexToken; liquidity: number; fees: number; gross: number; fee: number; lands: number; usd: number; place: SendTo }
const land = (t: DexToken, liquidity: number, fees: number, to: SendTo): Landing => {
  const gross = liquidity + fees;
  // a wallet delivery pays the ledger fee out of it; a total at or below the fee goes to the owner's DEX balance in
  // full instead (swapic_dex core ops/liquidity.rs deliver)
  const place: SendTo = to === 'wallet' && gross > ledgerFee(t) ? 'wallet' : 'dex';
  const fee = place === 'wallet' ? ledgerFee(t) : 0;
  const lands = gross - fee;
  return { t, liquidity, fees, gross, fee, lands, usd: lands * t.priceUsd, place };
};
/** What a landing row adds when it does not go where the user sent it: a total too small for the ledger fee. */
export const keptNote = (r: Landing, to: SendTo) => (r.gross > 0 && r.place !== to ? ' · to your DEX balance' : '');

export function removeView(p: DexPosition, pct: number, to: SendTo) {
  const share = pct / 100;
  const rows = [land(p.pool.base, p.amountBase * share, p.feesBase, to), land(p.pool.quote, p.amountQuote * share, p.feesQuote, to)];
  const liquidityUsd = positionUsd(p) * share;
  return {
    rows,
    liquidityUsd,
    feesUsd: feesUsd(p),
    ledgerUsd: rows.reduce((a, r) => a + r.fee * r.t.priceUsd, 0),
    totalUsd: rows.reduce((a, r) => a + r.usd, 0),
    leftUsd: positionUsd(p) - liquidityUsd,
    closes: pct >= 100,
  };
}

/** Collect: every earned fee, per token, as it lands. */
export function collectView(p: DexPosition, to: SendTo) {
  const rows = [land(p.pool.base, 0, p.feesBase, to), land(p.pool.quote, 0, p.feesQuote, to)].filter((r) => r.gross > 0);
  return { rows, totalUsd: rows.reduce((a, r) => a + r.usd, 0), ledgerUsd: rows.reduce((a, r) => a + r.fee * r.t.priceUsd, 0) };
}

/** The ledger fees of a delivery, written per token: 0.0001 ICP, 0.01 ckUSDC */
export const feesText = (rows: Landing[]) => rows.filter((r) => r.fee > 0).map((r) => amt(r.fee, r.t)).join(', ') || 'None';

// ---------------------------------------------------------------- DEX balance

/** The DEX balance as rows, biggest value first, and its total. */
export function balanceRows(dex: Record<string, number>, tokens: Record<string, DexToken>) {
  const rows = Object.keys(dex)
    .filter((k) => (dex[k] ?? 0) > 0 && tokens[k])
    .map((k) => ({ token: tokens[k]!, amount: dex[k]! }))
    .sort((a, b) => b.amount * b.token.priceUsd - a.amount * a.token.priceUsd);
  return { rows, total: rows.reduce((a, b) => a + b.amount * b.token.priceUsd, 0) };
}
