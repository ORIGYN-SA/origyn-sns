// What the explore boards draw beyond ../data: chart series per timeframe from a pool's hourly points (the quoter's
// /dex/pool), a few number words, activity words.
import { fmt, type DayPoint, type DexPool, type DexToken, type PoolActivity } from '../data';

export type { TokenStats } from '../data';
export type Timeframe = '1D' | '1W' | '1M';
export interface Point { t: number; value: number }

const HOUR = 3_600_000;
const DAY = 86_400_000;

// ---------------------------------------------------------------- words

/** The live pool chart's axis words (pool/data.ts label): hours for 1D, weekdays for 1W, day and month for 1M. */
export function axisLabel(t: number, tf: Timeframe): string {
  const d = new Date(t);
  if (tf === '1D') return `${String(d.getHours()).padStart(2, '0')}:00`;
  if (tf === '1W') return d.toLocaleString('en-US', { weekday: 'short' });
  return `${d.getDate()} ${d.toLocaleString('en-US', { month: 'short' })}`;
}

/** A hovered point: "Tue 15 Dec, 14:00" for hourly points, "15 Dec" for daily ones. */
export function pointLabel(t: number, hourly: boolean): string {
  const d = new Date(t);
  const day = `${d.getDate()} ${d.toLocaleString('en-US', { month: 'short' })}`;
  return hourly ? `${d.toLocaleString('en-US', { weekday: 'short' })} ${day}, ${String(d.getHours()).padStart(2, '0')}:00` : day;
}

/** A price in a sentence: 5.20, 98,400, 0.19231 (at least two decimals between 1 and 1,000). */
export function priceText(v: number): string {
  if (v >= 1 && v < 1000) return v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 4 });
  return fmt.price(v);
}

/** A token amount in a row: 24.12, 184,230.77, 0.00125, 1.25M; stable coins with cents (120.00). */
export const amountText = (v: number, t: DexToken) => (fmt.STABLES.has(t.symbol) ? fmt.tokenAmount(v, t) : fmt.amount(v, v >= 1 && v < 1000 ? 2 : undefined));

const compact = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });
/** Dollars on a chart axis: $1.2M, $400K, $7K, $950. */
export const axisUsd = (v: number) => (v >= 1000 ? `$${compact.format(v)}` : `$${Math.round(v)}`);

/** A price on a chart axis, three digits: 4.09, 98,400, 0.000808. */
export const axisPrice = (v: number) => priceText(Number(v.toPrecision(3)));

/** 1D volume to TVL: 0.22 */
export const turnover = (p: DexPool) => (p.tvlUsd > 0 ? p.volume24hUsd / p.tvlUsd : 0).toFixed(2);

/** Change against the day before, percent, from a pool's daily points. */
export function dayChange(days: DayPoint[], key: 'tvlUsd' | 'volumeUsd' | 'feesUsd'): number {
  if (days.length < 2) return 0;
  const a = days[days.length - 2]![key];
  const b = days[days.length - 1]![key];
  return a > 0 ? ((b - a) / a) * 100 : 0;
}

// ---------------------------------------------------------------- pool series

/** The pool's price (quote per base; base per quote when flipped) over a timeframe, from its hourly closes: the last
 *  25 hours (1D), 7 days (1W), or 30 days every 4 hours (1M). Empty until the pool page has its points. */
export function priceSeries(pool: DexPool, tf: Timeframe, flipped = false): Point[] {
  const hourly = pool.prices.map((p) => ({ t: p.t, value: p.price }));
  const pts = tf === '1D' ? hourly.slice(-25) : tf === '1W' ? hourly.slice(-169) : hourly.filter((_, i) => (hourly.length - 1 - i) % 4 === 0);
  return flipped ? pts.map((p) => ({ t: p.t, value: p.value > 0 ? 1 / p.value : 0 })) : pts;
}

/** The pool's volume bars: 1D by the hour, 1W and 1M by the day. */
export function volumeSeries(pool: DexPool, tf: Timeframe): Point[] {
  if (tf === '1D') return pool.prices.slice(-24).map((p) => ({ t: p.t, value: p.volumeUsd }));
  const days = tf === '1W' ? pool.days.slice(-7) : pool.days;
  return days.map((d) => ({ t: d.day, value: d.volumeUsd }));
}

/** Ticks for a time axis: every 4 hours (1D), each midnight (1W), every 5th midnight back from today (1M). */
export function timeTicks(points: Point[], tf: Timeframe): number[] {
  if (!points.length) return [];
  const first = points[0]!.t;
  const last = points[points.length - 1]!.t;
  const out: number[] = [];
  if (tf === '1D') {
    const d = new Date(first);
    d.setMinutes(0, 0, 0);
    for (let t = d.getTime(); t <= last; t += HOUR) if (t >= first && new Date(t).getHours() % 4 === 0) out.push(t);
    return out;
  }
  const d = new Date(last);
  d.setHours(0, 0, 0, 0);
  const step = tf === '1W' ? 1 : 5;
  for (let t = d.getTime(); t >= first; t -= step * DAY) out.unshift(t);
  return out;
}

// ---------------------------------------------------------------- activity

/** What happened, in a few words: "Swap ICP for ckUSDC", "Add liquidity". */
export function activityTitle(a: PoolActivity): string {
  const [sold, got] = a.baseIn ? [a.pool.base, a.pool.quote] : [a.pool.quote, a.pool.base];
  if (a.kind === 'swap') return `Swap ${sold.symbol} for ${got.symbol}`;
  if (a.kind === 'add') return 'Add liquidity';
  if (a.kind === 'remove') return 'Remove liquidity';
  return 'Collect fees';
}

/** The amounts, in a few words: "24.12 ICP for 125.42 ckUSDC", "12.06 ICP and 62.71 ckUSDC". */
export function activityAmounts(a: PoolActivity): string {
  const base = `${amountText(a.amountBase, a.pool.base)} ${a.pool.base.symbol}`;
  const quote = `${amountText(a.amountQuote, a.pool.quote)} ${a.pool.quote.symbol}`;
  if (a.kind === 'swap') return a.baseIn ? `${base} for ${quote}` : `${quote} for ${base}`;
  return `${base} and ${quote}`;
}
