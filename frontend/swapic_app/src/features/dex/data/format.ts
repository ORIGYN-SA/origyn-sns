// DEX samples: how numbers are written on the DEX screens.
import type { DexToken } from './tokens';

// three significant digits, so a column reads evenly: $2.31M, $1.40M, $940K, $96.2K
const compact = new Intl.NumberFormat('en-US', { notation: 'compact', minimumSignificantDigits: 3, maximumSignificantDigits: 3 });

/** $1.84M, $413K, $96.20 */
export function usd(v: number, opts: { compact?: boolean } = {}): string {
  if (!Number.isFinite(v)) return '$0';
  if (opts.compact !== false && Math.abs(v) >= 10_000) return `$${compact.format(v)}`;
  if (Math.abs(v) > 0 && Math.abs(v) < 0.01) return '<$0.01';
  return `$${v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

/** A token amount with as many digits as it needs: 412.53, 0.02114, 1.25M */
export function amount(v: number, maxFraction?: number): string {
  if (v === 0) return '0';
  const a = Math.abs(v);
  if (a >= 1_000_000) return compact.format(v);
  const digits = maxFraction ?? (a >= 1000 ? 2 : a >= 1 ? 4 : a >= 0.01 ? 5 : 8);
  return v.toLocaleString('en-US', { maximumFractionDigits: digits });
}

/** The stable coins: the app writes them with cents, as it writes USDC. */
export const STABLES = new Set(['ckUSDC', 'ckUSDT', 'VCHF', 'ckEURC']);

/** A token amount as the app writes it: stable coins with cents (1,980.40), the rest as amount (3.2139). */
export function tokenAmount(v: number, t: Pick<DexToken, 'symbol'>): string {
  const a = Math.abs(v);
  if (STABLES.has(t.symbol) && a >= 0.01 && a < 1_000_000) return v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  return amount(v);
}

/** A price with 5 significant digits, and cents between 1 and 1,000: 5.20, 4.1592, 314.29, 98,400, 0.00080769 */
export function price(v: number): string {
  if (!Number.isFinite(v)) return '∞';
  if (v === 0) return '0';
  if (v >= 1000) return v.toLocaleString('en-US', { maximumFractionDigits: 0 });
  if (v >= 1) return v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: Math.max(2, 4 - Math.floor(Math.log10(v))) });
  return v.toLocaleString('en-US', { maximumSignificantDigits: 5 });
}

/** A chart axis tick, with no padded decimals: 4, 5.5, 250, 98,400 */
export function tick(v: number): string {
  if (!Number.isFinite(v)) return '∞';
  if (v >= 1000) return v.toLocaleString('en-US', { maximumFractionDigits: 0 });
  return v.toLocaleString('en-US', { maximumSignificantDigits: 5 });
}

/** +2.40%, -0.80% */
export const pct = (v: number, signed = false) => `${signed && v > 0 ? '+' : ''}${v.toFixed(2)}%`;

/** A raw amount (smallest units, as the quoter writes it) as whole tokens. */
export const whole = (raw: string | bigint, t: DexToken) => Number(BigInt(raw)) / 10 ** t.decimals;

/** 3 minutes ago, 2 hours ago */
export function ago(time: number, now: number): string {
  const m = Math.max(1, Math.round((now - time) / 60_000));
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} h ago`;
  return `${Math.round(h / 24)} d ago`;
}

/** k2t6j-2nvnp…  */
export const shortAccount = (a: string) => (a.length > 12 ? `${a.slice(0, 11)}…` : a);
