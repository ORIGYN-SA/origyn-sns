// The Pool tab's buttons as DEX calls: what a page shows (whole tokens, a range in quote per base, a percent) turned into
// the raw amounts, ticks and minimums the canister takes, in the order the page lists its wallet steps. Every amount is
// clamped to what its place holds in raw units (whole numbers can round a hair over a balance at 18 decimals).
import type { IcpCaller } from '@/lib/icp';
import {
  addRun, collectRun, createAndOpenRun, depositRun, openRun, removeRun, withdrawRun, LIQUIDITY_SLIPPAGE_BPS, type Approval, type Run,
} from '../../actions';
import { lessBps, rawOf, sqrtPriceX96Of, ticksOf, ledgerOrder, whole, type Side } from '../../api/units';
import type { DexPool, DexPosition, DexToken, FeePips } from '../../data';
import { tokenOfLedger } from '../../data/tokens';
import { useDexLive, type Place } from '../../live';
import { ledgerFee } from '../../liquidity/model';
import type { Leg } from './parts';

const side = (t: DexToken): Side => ({ ledger: t.ledger, symbol: t.symbol, decimals: t.decimals, priceUsd: t.priced ? t.priceUsd : null });
const min = (a: bigint, b: bigint) => (a < b ? a : b);
const pos = (v: bigint) => (v > 0n ? v : 0n);

/** The most a place can pay of a token, raw: a wallet keeps the approval's and the transfer's ledger fees. */
export function spendableRaw(t: DexToken, from: Place): bigint {
  const s = useDexLive.getState();
  return from === 'dex' ? s.dexRaw[t.ledger] ?? 0n : pos((s.walletRaw[t.ledger] ?? 0n) - 2n * t.fee);
}

/** Whole tokens typed or worked out, as raw units no larger than the place holds. */
export const payRaw = (v: number, t: DexToken, from: Place) => min(rawOf(v, t.decimals), spendableRaw(t, from));

/** A pair in the DEX's order (token0 sorts first). */
function keyOf(base: DexToken, quote: DexToken, fee: FeePips) {
  const base0 = ledgerOrder(base.ledger, quote.ledger) < 0;
  const [t0, t1] = base0 ? [base, quote] : [quote, base];
  return { base0, t0, t1, key: { token0: t0.ledger, token1: t1.ledger, fee } };
}

/** The approvals a wallet source signs, base first then quote, for each token that goes in. */
const approvalsOf = (rows: [DexToken, bigint, number][]): Approval[] => rows.filter(([, , whole]) => whole > 0).map(([t, raw]) => ({ ledger: t.ledger, amount: raw }));

export interface NewPositionAsk {
  base: DexToken;
  quote: DexToken;
  fee: FeePips;
  tickSpacing: number;
  /** The pool, or null for a new one created at `price`. */
  pool: DexPool | null;
  price: number;
  lower: number;
  upper: number;
  baseAmount: number;
  quoteAmount: number;
  from: Place;
}

/** Create the pool when it is new, approve each token from a wallet, open the position. */
export function newPositionRun(c: IcpCaller, a: NewPositionAsk): Run {
  const { base0, t0, t1, key } = keyOf(a.base, a.quote, a.fee);
  const full = a.lower === 0 && a.upper === Infinity;
  const [tickLower, tickUpper] = ticksOf({ lower: a.lower, upper: a.upper, fullRange: full }, a.tickSpacing, side(t0), side(t1), base0);
  const rawBase = payRaw(a.baseAmount, a.base, a.from);
  const rawQuote = payRaw(a.quoteAmount, a.quote, a.from);
  const ask = {
    pool: key, tickLower, tickUpper, from: a.from,
    amount0: base0 ? rawBase : rawQuote,
    amount1: base0 ? rawQuote : rawBase,
    approvals: approvalsOf([[a.base, rawBase, a.baseAmount], [a.quote, rawQuote, a.quoteAmount]]),
  };
  if (a.pool) return openRun(c, ask);
  return createAndOpenRun(c, { ...ask, sqrtPriceX96: sqrtPriceX96Of(a.price, side(t0), side(t1), base0) });
}

/** Add to an open position at its own mix. */
export function addToRun(c: IcpCaller, p: DexPosition, baseAmount: number, quoteAmount: number, from: Place): Run {
  const rawBase = payRaw(baseAmount, p.pool.base, from);
  const rawQuote = payRaw(quoteAmount, p.pool.quote, from);
  return addRun(c, {
    positionId: p.id, from,
    amount0: p.pool.base0 ? rawBase : rawQuote,
    amount1: p.pool.base0 ? rawQuote : rawBase,
    approvals: approvalsOf([[p.pool.base, rawBase, baseAmount], [p.pool.quote, rawQuote, quoteAmount]]),
  });
}

/** Remove `pct` of the liquidity (100 closes the position) with every unclaimed fee. The minimums are what should land,
 *  less the slippage allowance, less the ledger fee a wallet delivery pays. */
export function removeFromRun(c: IcpCaller, p: DexPosition, pct: number, to: Place): Run {
  const all = pct >= 100;
  const share = BigInt(Math.round(Math.min(100, Math.max(0, pct)) * 100));
  const part = (v: bigint) => (all ? v : (v * share) / 10_000n);
  const [t0, t1] = p.pool.base0 ? [p.pool.base, p.pool.quote] : [p.pool.quote, p.pool.base];
  const lands = (amount: bigint, owed: bigint, t: DexToken) => {
    const gross = part(amount) + owed;
    return pos(lessBps(gross, LIQUIDITY_SLIPPAGE_BPS) - (to === 'wallet' && gross > 0n ? t.fee : 0n));
  };
  return removeRun(c, {
    positionId: p.id,
    liquidity: all ? null : part(p.raw.liquidity),
    min0: lands(p.raw.amount0, p.raw.owed0, t0),
    min1: lands(p.raw.amount1, p.raw.owed1, t1),
    to,
  });
}

export const collectFromRun = (c: IcpCaller, p: DexPosition, to: Place): Run => collectRun(c, { positionId: p.id, to });

/** What the pool took of base and quote, from an open or add reply (whole tokens); the typed amounts when it said none. */
export function paidIn(r: Run, base: DexToken, quote: DexToken, typed: [number, number]): [number, number] {
  const a = r.answer();
  if (a?.amount0 === undefined || a.amount1 === undefined) return typed;
  const base0 = ledgerOrder(base.ledger, quote.ledger) < 0;
  const [rawBase, rawQuote] = base0 ? [a.amount0, a.amount1] : [a.amount1, a.amount0];
  return [whole(rawBase, base.decimals), whole(rawQuote, quote.decimals)];
}

/** What came back of a token in an open or add (whole tokens): to the wallet (what landed, after that transfer's own
 *  ledger fee) or kept in the DEX balance (an unused part too small to send). */
function refunded(r: Run, t: DexToken, where: 'Wallet' | 'DexBalance'): number {
  const raw = (r.answer()?.refunds ?? []).reduce((a, d) => {
    const x = where === 'Wallet' ? ('Wallet' in d ? d.Wallet : null) : ('DexBalance' in d ? d.DexBalance : null);
    return x && x.token.toText() === t.ledger ? a + x.amount : a;
  }, 0n);
  return whole(raw, t.decimals);
}

/** The Done page's legs for an open or add: `asked` the typed amounts, `paid` what the pool took. From the wallet the
 *  DEX pulls the amount asked, so the wallet's leg is that and its two ledger fees (approval, transfer) less what came
 *  back; an unused part kept in the DEX balance is a leg of its own. From the DEX balance only what the pool took left. */
export function addLegs(r: Run, rows: { t: DexToken; asked: number; paid: number }[], from: Place): Leg[] {
  if (from === 'dex') return rows.filter((x) => x.paid > 0).map((x) => ({ token: x.t, amount: -x.paid, place: 'dex' }));
  return rows.filter((x) => x.asked > 0).flatMap((x): Leg[] => {
    const wallet: Leg = { token: x.t, amount: -(x.asked + 2 * ledgerFee(x.t)) + refunded(r, x.t, 'Wallet'), place: 'wallet' };
    const kept = refunded(r, x.t, 'DexBalance');
    return kept > 0 ? [wallet, { token: x.t, amount: kept, place: 'dex' }] : [wallet];
  });
}

/** The Done page's legs for a remove or collect: what the DEX handed over as its reply lists it (a wallet delivery's
 *  amount is what landed, after its ledger fee), one leg per token and place in the preview's order; the preview's legs
 *  when the reply lists none. */
export function deliveredLegs(r: Run, preview: Leg[]): Leg[] {
  const list = r.answer()?.deliveries;
  if (!list) return preview;
  const legs = new Map<string, Leg>();
  for (const d of list) {
    const x = 'Wallet' in d ? d.Wallet : d.DexBalance;
    const place: Place = 'Wallet' in d ? 'wallet' : 'dex';
    const t = tokenOfLedger(x.token.toText());
    if (!t || x.amount === 0n) continue;
    const key = `${t.ledger} ${place}`;
    legs.set(key, { token: t, amount: (legs.get(key)?.amount ?? 0) + whole(x.amount, t.decimals), place });
  }
  const at = (l: Leg) => {
    const i = preview.findIndex((p) => p.token.ledger === l.token.ledger);
    return i < 0 ? preview.length : i;
  };
  return [...legs.values()].sort((a, b) => at(a) - at(b));
}

/** The most a deposit (the wallet less two ledger fees: the approval's and the transfer's) or a withdrawal (the DEX
 *  balance less one) can move, in raw units: exact, so Max never asks for more than the place holds. */
export function moveMaxRaw(t: DexToken, deposit: boolean): bigint {
  return deposit ? spendableRaw(t, 'wallet') : pos((useDexLive.getState().dexRaw[t.ledger] ?? 0n) - t.fee);
}

/** Wallet to DEX balance: the wallet pays the amount and two ledger fees; the DEX balance gets the amount. */
export const depositRunFor = (c: IcpCaller, t: DexToken, amount: number): Run => depositRun(c, { ledger: t.ledger, amount: payRaw(amount, t, 'wallet') });

/** DEX balance to wallet: the DEX balance pays the amount and the ledger fee; the wallet gets the amount. */
export function withdrawRunFor(c: IcpCaller, t: DexToken, amount: number): Run {
  return withdrawRun(c, { ledger: t.ledger, amount: min(rawOf(amount, t.decimals), moveMaxRaw(t, false)) });
}
