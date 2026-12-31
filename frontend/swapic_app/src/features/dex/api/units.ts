import { Principal } from '@icp-sdk/core/principal';
// Numbers between the screens and the DEX. The screens draw whole tokens (numbers); the DEX takes raw nats, ticks and
// Q64.96 square root prices. A pool prices token1 in token0's terms in raw units; the screens show "1 base = price quote"
// in whole tokens, with base and quote picked by orient(): a stable coin is always the quote, otherwise the token worth
// more per unit is the base, so the price reads 1 or more.

/** The DEX's tick bounds (Uniswap's TickMath). */
export const MIN_TICK = -887272;
export const MAX_TICK = 887272;
const Q96 = 2 ** 96;
const LOG_BASE = Math.log(1.0001);

/** Stable coins: always the quote of a pair. */
export const STABLE_SYMBOLS = new Set(['ckUSDC', 'ckUSDT', 'VCHF', 'ckEURC']);

export interface Side { ledger: string; symbol: string; decimals: number; priceUsd: number | null }

/** Whole tokens from raw units (for drawing only; actions keep the raw bigint). */
export const whole = (raw: bigint | string, decimals: number): number => Number(BigInt(raw)) / 10 ** decimals;

/** A positive double as a plain decimal of 15 significant digits, a double's own precision: the digits past them are
 *  binary noise (0.1 is 0.1000000000000000055...), which toFixed(18) would print. */
function plainDecimal(v: number): string {
  const [m = '0', e = '0'] = v.toPrecision(15).split('e');
  const [i = '0', f = ''] = m.split('.');
  const digits = i + f;
  const point = i.length + Number(e);
  if (point <= 0) return `0.${'0'.repeat(-point)}${digits}`;
  if (point >= digits.length) return digits + '0'.repeat(point - digits.length);
  return `${digits.slice(0, point)}.${digits.slice(point)}`;
}

/** Raw units from whole tokens (15 significant digits, then cut at the token's decimals), for amounts the app computed;
 *  the calls clamp them to what the wallet or the DEX balance holds. */
export function rawOf(v: number, decimals: number): bigint {
  if (!Number.isFinite(v) || v <= 0) return 0n;
  const [i = '0', f = ''] = plainDecimal(v).split('.');
  return BigInt(i) * 10n ** BigInt(decimals) + BigInt((f + '0'.repeat(decimals)).slice(0, decimals) || '0');
}

/** The DEX's pool key order (Rust's Principal order: length, then bytes): negative when `a` is token0. */
export function ledgerOrder(a: string, b: string): number {
  const x = Principal.fromText(a).toUint8Array();
  const y = Principal.fromText(b).toUint8Array();
  if (x.length !== y.length) return x.length - y.length;
  for (let i = 0; i < x.length; i++) if (x[i] !== y[i]) return x[i]! - y[i]!;
  return 0;
}

/** Whether token0 is the base on screen. */
export function baseIsToken0(t0: Side, t1: Side): boolean {
  const s0 = STABLE_SYMBOLS.has(t0.symbol);
  const s1 = STABLE_SYMBOLS.has(t1.symbol);
  if (s0 !== s1) return s1;
  if (t0.priceUsd !== null && t1.priceUsd !== null && t0.priceUsd !== t1.priceUsd) return t0.priceUsd > t1.priceUsd;
  return true;
}

/** Whole quote tokens per whole base token at `tick`. */
export function priceAtTick(tick: number, t0: Side, t1: Side, base0: boolean): number {
  const p1per0 = Math.exp(tick * LOG_BASE) * 10 ** (t0.decimals - t1.decimals);
  return base0 ? p1per0 : 1 / p1per0;
}

/** Whole quote tokens per whole base token from a Q64.96 square root price. */
export function priceOfSqrt(sqrtPriceX96: bigint | string, t0: Side, t1: Side, base0: boolean): number {
  const s = Number(BigInt(sqrtPriceX96)) / Q96;
  const p1per0 = s * s * 10 ** (t0.decimals - t1.decimals);
  return base0 ? p1per0 : 1 / p1per0;
}

/** The tick of a whole quote-per-base price, not yet snapped to a spacing. */
export function tickOfPrice(price: number, t0: Side, t1: Side, base0: boolean): number {
  const p1per0 = base0 ? price : 1 / price;
  return Math.log(p1per0 * 10 ** (t1.decimals - t0.decimals)) / LOG_BASE;
}

/** The ticks of a range on screen (whole quote per base), snapped to the pool's spacing and kept inside the bounds.
 *  Full range is the widest pair of usable ticks. When base is token1 the order of the bounds flips. */
export function ticksOf(r: { lower: number; upper: number; fullRange: boolean }, spacing: number, t0: Side, t1: Side, base0: boolean): [number, number] {
  const lo = Math.ceil(MIN_TICK / spacing) * spacing;
  const hi = Math.floor(MAX_TICK / spacing) * spacing;
  if (r.fullRange) return [lo, hi];
  const a = Math.round(tickOfPrice(r.lower, t0, t1, base0) / spacing) * spacing;
  const b = Math.round(tickOfPrice(r.upper, t0, t1, base0) / spacing) * spacing;
  const [l, u] = a < b ? [a, b] : [b, a];
  return [Math.max(lo, l), Math.min(hi, u === l ? l + spacing : u)];
}

/** The Q64.96 square root price create_pool takes, from a whole quote-per-base starting price. */
export function sqrtPriceX96Of(price: number, t0: Side, t1: Side, base0: boolean): bigint {
  const p1per0 = (base0 ? price : 1 / price) * 10 ** (t1.decimals - t0.decimals);
  // a double keeps 53 significant bits at any size, and BigInt takes its exact integer value: plenty for a start price
  return BigInt(Math.floor(Math.sqrt(p1per0) * Q96));
}

/** `amount` less `bps` (for the minimums of liquidity calls), rounded down. */
export const lessBps = (amount: bigint, bps: number): bigint => (amount * BigInt(10_000 - bps)) / 10_000n;

/** A deadline `minutes` from now, in nanoseconds, as the DEX takes it. */
export const deadlineNs = (minutes: number): bigint => BigInt(Date.now() + minutes * 60_000) * 1_000_000n;
