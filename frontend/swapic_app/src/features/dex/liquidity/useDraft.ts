'use client';
// DEX samples, liquidity area: one new position being set up (pair, fee tier, range, amounts, where it is paid from), with
// everything the screens show derived from it. Both directions use it; each board opens it in its own state.
import * as React from 'react';
import { fmt, poolOf, type DexPool, type DexToken, type FeePips, type LiquidityBar } from '../data';
import {
  baseFor, centDigits, domainOf, inputText, ledgerFee, needsOf, parseAmount, presetRange, quoteFor, snap, spacingOf, spendable, stepOf,
  tiersOf, tokenOf, type DraftInit, type Needs, type PayFrom, type Preset, type TierFacts,
} from './model';

export interface Draft {
  base: DexToken;
  quote: DexToken;
  fee: FeePips;
  tiers: TierFacts[];
  /** The pool of the tier picked; null when it is not created yet (the new pool state). */
  pool: DexPool | null;
  startText: string;
  /** The pool's price, or the starting price typed for a new pool; null until one is typed. */
  price: number | null;
  preset: Preset;
  lower: number;
  upper: number;
  needs: Needs;
  /** What the amount fields show (the one typed, the other computed). */
  baseText: string;
  quoteText: string;
  baseAmount: number;
  quoteAmount: number;
  valueUsd: number;
  payFrom: PayFrom;
  /** "Not enough ICP in your wallet", per side. */
  baseMessage?: string;
  quoteMessage?: string;
  /** Ledger fees the wallet pays on top (approve and deposit, per token that goes in); empty from the DEX balance. */
  fees: { token: DexToken; amount: number }[];
  bars: LiquidityBar[];
  domain: [number, number];
  pickFee: (f: FeePips) => void;
  pickPreset: (p: Preset) => void;
  setStartText: (t: string) => void;
  /** A typed, stepped or dragged bound: snapped to the tier, kept at least one step from the other bound. */
  setBound: (which: 'lower' | 'upper', price: number) => void;
  stepBound: (which: 'lower' | 'upper', dir: 1 | -1) => void;
  setBaseText: (t: string) => void;
  setQuoteText: (t: string) => void;
  max: (side: 'base' | 'quote') => void;
  setPayFrom: (p: PayFrom) => void;
}

export function useDraft(init: DraftInit): Draft {
  const base = tokenOf(init.base);
  const quote = tokenOf(init.quote);
  const [fee, setFee] = React.useState<FeePips>(init.fee);
  const [startText, setStartText] = React.useState(init.startText ?? '');
  const [preset, setPreset] = React.useState<Preset>(init.preset);
  const [custom, setCustom] = React.useState<[number, number] | null>(init.range ?? null);
  const [edited, setEdited] = React.useState<'base' | 'quote'>('base');
  const [typedBase, setTypedBase] = React.useState(init.baseText ?? '');
  const [typedQuote, setTypedQuote] = React.useState('');
  const [payFrom, setPayFrom] = React.useState<PayFrom>(init.payFrom ?? 'wallet');

  const tiers = React.useMemo(() => tiersOf(init.base, init.quote), [init.base, init.quote]);
  const pool = poolOf(init.base, init.quote, fee) ?? null;
  const spacing = spacingOf(fee);
  const start = parseAmount(startText);
  const price = pool ? pool.price : start > 0 ? start : null;

  let lower = 0;
  let upper = Infinity;
  if (price !== null) {
    if (preset === 'custom' && custom) {
      lower = custom[0] === 0 ? 0 : snap(custom[0], spacing, base, quote);
      upper = custom[1] === Infinity ? Infinity : snap(custom[1], spacing, base, quote);
    } else if (preset !== 'custom') {
      [lower, upper] = presetRange(preset, price, spacing, base, quote);
    }
  }
  const needs: Needs = price === null ? 'both' : needsOf(price, lower, upper);

  const typedB = parseAmount(typedBase);
  const typedQ = parseAmount(typedQuote);
  let baseAmount = typedB;
  let quoteAmount = typedQ;
  if (price !== null) {
    if (needs === 'both') {
      if (edited === 'base') quoteAmount = quoteFor(typedB, price, lower, upper);
      else baseAmount = baseFor(typedQ, price, lower, upper);
    } else if (needs === 'base') quoteAmount = 0;
    else baseAmount = 0;
  }
  const baseText = needs === 'quote' ? '' : edited === 'base' || needs === 'base' ? typedBase : inputText(baseAmount, base);
  const quoteText = needs === 'base' ? '' : edited === 'quote' || needs === 'quote' ? typedQuote : inputText(quoteAmount, quote);

  const where = payFrom === 'dex' ? 'DEX balance' : 'wallet';
  const short = (t: DexToken, v: number) => (v > spendable(t, payFrom) ? `Not enough ${t.symbol} in your ${where}` : undefined);
  const fees = payFrom === 'dex' ? [] : [
    ...(needs !== 'quote' ? [{ token: base, amount: 2 * ledgerFee(base) }] : []),
    ...(needs !== 'base' ? [{ token: quote, amount: 2 * ledgerFee(quote) }] : []),
  ];
  const bars = pool?.liquidity ?? [];

  const setRange = (r: [number, number]) => {
    setPreset('custom');
    setCustom(r);
  };
  const setBound = (which: 'lower' | 'upper', p: number) => {
    if (price === null || !(p > 0) || !Number.isFinite(p)) return;
    const s = snap(p, spacing, base, quote);
    if (which === 'lower') {
      const cap = upper === Infinity ? s : stepOf(upper, spacing, base, quote, -1);
      setRange([Math.min(s, cap), upper]);
    } else {
      const floor = lower === 0 ? s : stepOf(lower, spacing, base, quote, 1);
      setRange([lower, Math.max(s, floor)]);
    }
  };

  return {
    base, quote, fee, tiers, pool, startText, price, preset, lower, upper, needs,
    baseText, quoteText, baseAmount, quoteAmount,
    valueUsd: baseAmount * base.priceUsd + quoteAmount * quote.priceUsd,
    payFrom,
    baseMessage: needs === 'quote' ? undefined : short(base, baseAmount),
    quoteMessage: needs === 'base' ? undefined : short(quote, quoteAmount),
    fees,
    bars,
    domain: domainOf(bars, price ?? 1),
    pickFee: (f) => {
      // a tier with no pool yet starts at the pair's price on another tier, when there is one
      if (!poolOf(init.base, init.quote, f) && !startText) {
        const other = tiers.find((t) => t.pool)?.pool;
        if (other) setStartText(fmt.price(other.price).replace(/,/g, ''));
      }
      setFee(f);
    },
    pickPreset: (p) => {
      if (p === 'custom') setCustom([lower, upper]);
      setPreset(p);
    },
    setStartText,
    setBound,
    stepBound: (which, dir) => {
      const v = which === 'lower' ? lower : upper;
      if (price === null || v === 0 || v === Infinity) return;
      setBound(which, stepOf(v, spacing, base, quote, dir));
    },
    setBaseText: (t) => { setEdited('base'); setTypedBase(t); },
    setQuoteText: (t) => { setEdited('quote'); setTypedQuote(t); },
    max: (side) => {
      const mb = spendable(base, payFrom);
      const mq = spendable(quote, payFrom);
      // rounded down to what the field shows, so the other side never lands a hair over its balance
      const down = (v: number, t: DexToken) => { const k = 10 ** centDigits(t); return Math.floor(v * k * (1 - 1e-9)) / k; };
      if (side === 'base') {
        const b = price !== null && needs === 'both' ? Math.min(mb, baseFor(mq, price, lower, upper)) : mb;
        setEdited('base');
        setTypedBase(inputText(down(b, base), base));
      } else {
        const q = price !== null && needs === 'both' ? Math.min(mq, quoteFor(mb, price, lower, upper)) : mq;
        setEdited('quote');
        setTypedQuote(inputText(down(q, quote), quote));
      }
    },
    setPayFrom,
  };
}

/** "0.0002 ICP + 0.02 ckUSDC", or None from the DEX balance. */
export const feesText = (d: Draft) => (d.fees.length ? d.fees.map((f) => `${fmt.amount(f.amount)} ${f.token.symbol}`).join(' + ') : 'None');
/** A bound as a price, or 0 and ∞ for a full range. */
export const boundText = (v: number) => (v === 0 ? '0' : v === Infinity ? '∞' : fmt.price(v));
/** "−20.0%" from the price now. */
export const pctFrom = (v: number, price: number | null) => {
  if (price === null || v === 0 || v === Infinity) return null;
  const p = ((v - price) / price) * 100;
  return `${p > 0 ? '+' : p < 0 ? '−' : ''}${Math.abs(p).toFixed(1)}%`;
};
