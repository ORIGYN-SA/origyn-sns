'use client';
// The Pool tab: one new position being set up, as ../../liquidity/useDraft works it out (the same math and the
// same Draft the C cards draw), with its state held by the Pool tab (so it lives on while the token picker shows) and its
// pools and balances read from the prototype's store (a pool created here is a pool from then on; balances move).
// Where it pays from follows the prototype's rule: the wallet, unless the DEX balance holds some of the tokens the range
// takes; then the one choice (`choice`) shows.
import { FEE_TIERS, fmt, tokenOrStandIn, type DexPool, type DexToken, type FeePips, type TokenSymbol } from '../../data';
import {
  baseFor, centDigits, domainOf, inputText, ledgerFee, needsOf, parseAmount, presetRange, quoteFor, snap, spacingOf, stepOf,
  type DraftInit, type Needs, type PayFrom, type Preset, type TierFacts,
} from '../../liquidity/model';
import type { Draft } from '../../liquidity/useDraft';

export interface DraftState {
  base: TokenSymbol;
  quote: TokenSymbol;
  fee: FeePips;
  startText: string;
  preset: Preset;
  custom: [number, number] | null;
  edited: 'base' | 'quote';
  typedBase: string;
  typedQuote: string;
  payFrom: PayFrom;
}

type Balances = Record<TokenSymbol, number>;
export interface DraftWorld { pools: DexPool[]; wallet: Balances; dex: Balances }

/** The pool of a pair at a tier, either way round. */
export const poolIn = (pools: DexPool[], a: TokenSymbol, b: TokenSymbol, fee?: FeePips) =>
  pools.find((p) => ((p.base.symbol === a && p.quote.symbol === b) || (p.base.symbol === b && p.quote.symbol === a)) && (fee === undefined || p.fee === fee));

/** A pool seen from `base`: as it is when `base` is its base, else turned round (price, change, reserves, liquidity bars
 *  and price series inverted). A draft keeps the order it was made in, and a pool's order can change after (it follows
 *  the tokens' USD prices: prices cross, a token gains or loses a price, a pool created the other way shows up). */
export function facing(pool: DexPool, base: TokenSymbol): DexPool {
  if (pool.base.symbol === base) return pool;
  const inv = (v: number) => (v === 0 ? Infinity : v === Infinity ? 0 : 1 / v);
  return {
    ...pool,
    base: pool.quote,
    quote: pool.base,
    base0: !pool.base0,
    price: inv(pool.price),
    change24h: 100 / (1 + pool.change24h / 100) - 100,
    reserveBase: pool.reserveQuote,
    reserveQuote: pool.reserveBase,
    liquidity: pool.liquidity.map((b) => ({ priceLow: inv(b.priceHigh), priceHigh: inv(b.priceLow), liquidity: b.liquidity })).reverse(),
    prices: pool.prices.map((p) => ({ ...p, price: inv(p.price) })),
  };
}

/** A pair in its pools' own order (the price is quote per base): as a pool of it writes it, else as picked. */
export function oriented(pools: DexPool[], a: TokenSymbol, b: TokenSymbol): [TokenSymbol, TokenSymbol] {
  const p = poolIn(pools, a, b);
  return p ? [p.base.symbol as TokenSymbol, p.quote.symbol as TokenSymbol] : [a, b];
}

/** The pair's price from the tokens' dollar prices, written as a field takes it: 314.29 (empty when a price is unknown). */
export function marketText(a: TokenSymbol, b: TokenSymbol): string {
  const pa = tokenOrStandIn(a).priceUsd;
  const pb = tokenOrStandIn(b).priceUsd;
  return pa > 0 && pb > 0 ? fmt.price(pa / pb).replace(/,/g, '') : '';
}

/** A fresh draft: a pool's pair and tier (or a pair with no pool yet, at its market price), the Wide range, no amounts. */
export function draftOf(init: DraftInit, pools: DexPool[]): DraftState {
  const [base, quote] = oriented(pools, init.base, init.quote);
  const any = poolIn(pools, base, quote);
  return {
    base,
    quote,
    fee: init.fee,
    startText: init.startText ?? (poolIn(pools, base, quote, init.fee) ? '' : any ? fmt.price(facing(any, base).price).replace(/,/g, '') : marketText(base, quote)),
    preset: init.preset,
    custom: init.range ?? null,
    edited: 'base',
    typedBase: init.baseText ?? '',
    typedQuote: '',
    payFrom: init.payFrom ?? 'wallet',
  };
}

/** The pair changed (a token picked): its pools' order, the deepest tier that has a pool (else 0.3%), the Wide range, no
 *  amounts; a pair with no pool starts at its market price. */
export function withPair(s: DraftState, a: TokenSymbol, b: TokenSymbol, pools: DexPool[]): DraftState {
  const [base, quote] = oriented(pools, a, b);
  const deepest = pools.filter((p) => poolIn([p], base, quote)).sort((x, y) => y.tvlUsd - x.tvlUsd)[0];
  const fee = deepest?.fee ?? 3000;
  return { ...s, base, quote, fee, startText: deepest ? '' : marketText(base, quote), preset: 'wide', custom: null, edited: 'base', typedBase: '', typedQuote: '' };
}

/** The four tiers of a pair, with their own numbers (the store's pools). */
function tiersIn(pools: DexPool[], a: TokenSymbol, b: TokenSymbol): TierFacts[] {
  const rows = FEE_TIERS.map((t) => ({ fee: t.fee, label: t.label, pool: poolIn(pools, a, b, t.fee) ?? null }));
  const total = rows.reduce((s, r) => s + (r.pool?.tvlUsd ?? 0), 0);
  return rows.map((r) => ({ ...r, share: r.pool && total > 0 ? r.pool.tvlUsd / total : null }));
}

export interface ProtoDraft extends Draft {
  /** The DEX balance holds some of the tokens the range takes: the one Wallet or DEX balance choice shows. */
  choice: boolean;
  /** The tokens the range takes at the price now. */
  needed: DexToken[];
  /** What a place holds of a token. */
  balanceAt: (t: DexToken, place: PayFrom) => number;
  /** Everything set: a price, an amount, enough of each token. */
  ready: boolean;
}

export function deriveDraft(s: DraftState, set: (f: (s: DraftState) => DraftState) => void, w: DraftWorld): ProtoDraft {
  const base = tokenOrStandIn(s.base);
  const quote = tokenOrStandIn(s.quote);
  const tiers = tiersIn(w.pools, s.base, s.quote);
  const found = poolIn(w.pools, s.base, s.quote, s.fee);
  const pool = found ? facing(found, s.base) : null;
  const spacing = spacingOf(s.fee);
  const start = parseAmount(s.startText);
  const price = pool ? pool.price : start > 0 ? start : null;

  let lower = 0;
  let upper = Infinity;
  if (price !== null) {
    if (s.preset === 'custom' && s.custom) {
      lower = s.custom[0] === 0 ? 0 : snap(s.custom[0], spacing, base, quote);
      upper = s.custom[1] === Infinity ? Infinity : snap(s.custom[1], spacing, base, quote);
    } else if (s.preset !== 'custom') {
      [lower, upper] = presetRange(s.preset, price, spacing, base, quote);
    }
  }
  const needs: Needs = price === null ? 'both' : needsOf(price, lower, upper);

  const typedB = parseAmount(s.typedBase);
  const typedQ = parseAmount(s.typedQuote);
  let baseAmount = typedB;
  let quoteAmount = typedQ;
  if (price !== null) {
    if (needs === 'both') {
      if (s.edited === 'base') quoteAmount = quoteFor(typedB, price, lower, upper);
      else baseAmount = baseFor(typedQ, price, lower, upper);
    } else if (needs === 'base') quoteAmount = 0;
    else baseAmount = 0;
  }
  const baseText = needs === 'quote' ? '' : s.edited === 'base' || needs === 'base' ? s.typedBase : inputText(baseAmount, base);
  const quoteText = needs === 'base' ? '' : s.edited === 'quote' || needs === 'quote' ? s.typedQuote : inputText(quoteAmount, quote);

  const needed = [...(needs !== 'quote' ? [base] : []), ...(needs !== 'base' ? [quote] : [])];
  const balanceAt = (t: DexToken, place: PayFrom) => (place === 'dex' ? w.dex : w.wallet)[t.symbol as TokenSymbol] ?? 0;
  const choice = needed.some((t) => balanceAt(t, 'dex') > 0);
  const payFrom: PayFrom = choice ? s.payFrom : 'wallet';
  // the wallet keeps two ledger fees per token (the approval's and the transfer's)
  const spendable = (t: DexToken) => (payFrom === 'dex' ? balanceAt(t, 'dex') : Math.max(0, balanceAt(t, 'wallet') - 2 * ledgerFee(t)));
  const where = payFrom === 'dex' ? 'DEX balance' : 'wallet';
  const short = (t: DexToken, v: number) => (v > spendable(t) + 1e-12 ? `Not enough ${t.symbol} in your ${where}` : undefined);
  const fees = payFrom === 'dex' ? [] : needed.map((t) => ({ token: t, amount: 2 * ledgerFee(t) }));
  const bars = pool?.liquidity ?? [];
  const valueUsd = baseAmount * base.priceUsd + quoteAmount * quote.priceUsd;
  const baseMessage = needs === 'quote' ? undefined : short(base, baseAmount);
  const quoteMessage = needs === 'base' ? undefined : short(quote, quoteAmount);

  const setRange = (r: [number, number]) => set((x) => ({ ...x, preset: 'custom', custom: r }));
  const setBound = (which: 'lower' | 'upper', p: number) => {
    if (price === null || !(p > 0) || !Number.isFinite(p)) return;
    const v = snap(p, spacing, base, quote);
    if (which === 'lower') {
      const cap = upper === Infinity ? v : stepOf(upper, spacing, base, quote, -1);
      setRange([Math.min(v, cap), upper]);
    } else {
      const floor = lower === 0 ? v : stepOf(lower, spacing, base, quote, 1);
      setRange([lower, Math.max(v, floor)]);
    }
  };

  return {
    base, quote, fee: s.fee, tiers, pool, startText: s.startText, price, preset: s.preset, lower, upper, needs,
    baseText, quoteText, baseAmount, quoteAmount, valueUsd, payFrom, baseMessage, quoteMessage, fees, bars,
    domain: domainOf(bars, price ?? 1),
    choice, needed, balanceAt,
    // amounts, not dollars: a token with no USD price yet can still go into a position
    ready: (baseAmount > 0 || quoteAmount > 0) && !baseMessage && !quoteMessage && price !== null,
    pickFee: (f) => set((x) => {
      // a tier with no pool yet starts at the pair's price on another tier (or the market's), when none is typed
      if (poolIn(w.pools, x.base, x.quote, f) || x.startText) return { ...x, fee: f };
      const other = tiers.find((t) => t.pool)?.pool;
      return { ...x, fee: f, startText: other ? fmt.price(facing(other, x.base).price).replace(/,/g, '') : marketText(x.base, x.quote) };
    }),
    pickPreset: (p) => set((x) => (p === 'custom' ? { ...x, preset: p, custom: [lower, upper] } : { ...x, preset: p })),
    setStartText: (t) => set((x) => ({ ...x, startText: t })),
    setBound,
    stepBound: (which, dir) => {
      const v = which === 'lower' ? lower : upper;
      if (price === null || v === 0 || v === Infinity) return;
      setBound(which, stepOf(v, spacing, base, quote, dir));
    },
    setBaseText: (t) => set((x) => ({ ...x, edited: 'base', typedBase: t })),
    setQuoteText: (t) => set((x) => ({ ...x, edited: 'quote', typedQuote: t })),
    max: (side) => {
      const mb = spendable(base);
      const mq = spendable(quote);
      // rounded down to what the field shows, so the other side never lands a hair over its balance
      const down = (v: number, t: DexToken) => { const k = 10 ** centDigits(t); return Math.floor(v * k * (1 - 1e-9)) / k; };
      if (side === 'base') {
        const b = price !== null && needs === 'both' ? Math.min(mb, baseFor(mq, price, lower, upper)) : mb;
        set((x) => ({ ...x, edited: 'base', typedBase: inputText(down(b, base), base) }));
      } else {
        const q = price !== null && needs === 'both' ? Math.min(mq, quoteFor(mb, price, lower, upper)) : mq;
        set((x) => ({ ...x, edited: 'quote', typedQuote: inputText(down(q, quote), quote) }));
      }
    },
    setPayFrom: (p) => set((x) => ({ ...x, payFrom: p })),
  };
}
