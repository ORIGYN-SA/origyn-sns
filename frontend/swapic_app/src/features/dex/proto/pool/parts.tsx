'use client';
// DEX prototype, pool part: the pieces its pages add to C's, in C's look (its cards, title rows, details rows, amount
// boxes, the fee tier cards' picked border):
//  - PlacePick: where tokens come from or go to (Jeff 2026-12-17, the lead's rule, the swap follows it too): the wallet is
//    the default and the only place shown while the DEX balance holds none of the tokens; once it holds some, ONE choice
//    shows both places with what each holds.
//  - AmountsCard (a new position's amounts), AddBody (Add on a position), StepsLive (the wallet's steps, ticking).
//  - DonePage: what happened, after the wallet's steps (a check that draws in, the live delivered glow, the moves).
//  - TokenPage: the token picker, a page of its own in the panel (the live Stake From picker's place).
//  - RecentCard: the DEX balance's recent moves (the prototype's own first, then the sample's older ones).
import * as React from 'react';
import BoxHeader from '@/components/ui/box-header';
import ActionButton from '@/components/ui/action-button';
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { Steps } from '@/components/orders/Steps';
import type { StepView } from '@/components/orders/types';
import { QUIET } from '@/components/ui/styles';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { LiveRing } from '@/features/swap/components/SwapStatus';
import { fmt, tokenOrStandIn, type DexPool, type DexPosition, type DexToken, type TokenSymbol } from '../../data';
import { addText } from '../../c-earn/Position';
import { PairLogos, TokenLogo } from '../../shell';
import { amountOf, ledgerFee, type PayFrom } from '../../liquidity/model';
import { usdOf } from '../../c-earn/NewPosition';
import { AmountBox, BACK, CARD, CardTitle, DetailRow, HAIRLINE, MoneyLine, stepsText, usdFor, type WalletStep } from '../../c-earn/parts';
import { ICP_BADGE, amt, amountText, worthText } from '../../positions/fixtures';
import { Badged, TokenRow, typed } from '../../positions/parts';
import { SearchField } from '../../explore/parts';
import type { Move } from '../store';
import type { ProtoDraft } from './draft';
import { CardSwap, Reveal, type StepState } from './motion';

export type Place = PayFrom;
const PLACES: { value: Place; label: string }[] = [
  { value: 'wallet', label: 'Wallet' },
  { value: 'dex', label: 'DEX balance' },
];

/** Your wallet or the DEX balance, as one choice: two cards in the fee tier cards' look, each with what it holds of the
 *  tokens; the picked one has the blue edge. `label`: Pay from or Send to. */
export function PlacePick({ label, value, onChange, tokens, balanceAt }: {
  label: string;
  value: Place;
  onChange: (p: Place) => void;
  tokens: DexToken[];
  balanceAt: (t: DexToken, p: Place) => number;
}) {
  return (
    <div className="flex flex-col gap-y-2">
      <p className="text-sm text-secondary">{label}</p>
      <div className="grid grid-cols-2 gap-2">
        {PLACES.map(({ value: p, label: name }) => (
          <button
            key={p}
            type="button"
            aria-pressed={value === p}
            onClick={() => onChange(p)}
            className={cn(
              'flex min-w-0 flex-col items-start gap-0.5 rounded-2xl border bg-inset px-3 py-2.5 text-left',
              tw.quick,
              tw.pressCard,
              value === p ? 'border-blue-600' : 'border-line hover:border-line-strong',
            )}
          >
            <span className="text-sm font-semibold text-white">{name}</span>
            {tokens.map((t) => (
              <span key={t.symbol} className="max-w-full truncate text-xs text-secondary">{amountOf(balanceAt(t, p), t)} {t.symbol}</span>
            ))}
          </button>
        ))}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- amounts

/** 4 Amounts of a new position: the one choice (only while the DEX balance holds some of the tokens the range takes), then
 *  the two tokens, the second following the first; each shows what its place holds. */
export function AmountsCard({ d }: { d: ProtoDraft }) {
  const balance = (t: DexToken) => amountOf(d.balanceAt(t, d.payFrom), t);
  return (
    <div className={CARD}>
      <CardTitle n={4} title="Amounts" />
      <div className="flex flex-col">
        <Reveal show={d.choice} className="pb-3">
          <PlacePick label="Pay from" value={d.payFrom} onChange={d.setPayFrom} tokens={d.needed} balanceAt={d.balanceAt} />
        </Reveal>
        <div className="flex flex-col gap-y-3">
          <AmountBox
            t={d.base}
            text={d.baseText}
            onText={d.setBaseText}
            usdText={usdOf(d.baseText, d.base)}
            balanceText={balance(d.base)}
            onMax={() => d.max('base')}
            message={d.baseMessage}
            notNeeded={d.needs === 'quote'}
          />
          <AmountBox
            t={d.quote}
            text={d.quoteText}
            onText={d.setQuoteText}
            usdText={usdOf(d.quoteText, d.quote)}
            balanceText={balance(d.quote)}
            onMax={() => d.max('quote')}
            message={d.quoteMessage}
            notNeeded={d.needs === 'base'}
          />
        </div>
      </div>
    </div>
  );
}

export type AddText = { base: string; quote: string };

/** Add to a position at its own mix: a side it holds none of is not needed. From the wallet each token is approved first
 *  (two ledger fees a token); from the DEX balance nothing is charged. */
export function addView(p: DexPosition, add: AddText, from: Place, balanceAt: (t: DexToken, p: Place) => number) {
  const none = p.amountBase <= 0 && p.amountQuote <= 0;
  const needBase = none || p.amountBase > 0;
  const needQuote = none || p.amountQuote > 0;
  const rows = ([[p.pool.base, add.base, needBase], [p.pool.quote, add.quote, needQuote]] as const).map(([t, text, needed]) => {
    const amount = needed ? typed(text) : 0;
    const fees = from === 'wallet' && amount > 0 ? 2 * ledgerFee(t) : 0;
    const balance = balanceAt(t, from);
    return { t, text: needed ? text : '', amount, fees, balance, needed, over: amount + fees > balance + 1e-12 };
  });
  const needed = rows.filter((r) => r.needed);
  return {
    rows,
    needed,
    feesText: rows.filter((r) => r.fees > 0).map((r) => amt(r.fees, r.t)).join(', ') || 'None',
    paysText: needed.map((r) => amt(r.amount + r.fees, r.t)).join(', '),
    ok: needed.some((r) => r.amount > 0) && rows.every((r) => !r.over),
  };
}

export function AddBody({ p, add, onAdd, from, onFrom, choice, balanceAt }: {
  p: DexPosition;
  add: AddText;
  onAdd: (a: AddText) => void;
  from: Place;
  onFrom: (p: Place) => void;
  /** The DEX balance holds some of the pool's tokens: the one choice shows. */
  choice: boolean;
  balanceAt: (t: DexToken, p: Place) => number;
}) {
  const { base, quote } = p.pool;
  const v = addView(p, add, from, balanceAt);
  const both = v.needed.length === 2;
  const ratio = p.amountQuote / p.amountBase;
  // typing one amount sets the other, so the position keeps its mix
  const next = (t: DexToken, x: string): AddText =>
    !both ? (t === base ? { base: x, quote: '' } : { base: '', quote: x })
      : t === base ? { base: x, quote: x ? addText(typed(x) * ratio, quote) : '' } : { base: x ? addText(typed(x) / ratio, base) : '', quote: x };
  const where = from === 'wallet' ? 'your wallet' : 'your DEX balance';
  return (
    <>
      <div className="flex flex-col">
        <Reveal show={choice} className="pb-3">
          <PlacePick label="Pay from" value={from} onChange={onFrom} tokens={v.needed.map((r) => r.t)} balanceAt={balanceAt} />
        </Reveal>
        <div className="flex flex-col gap-y-2">
          {v.rows.map((r) => (
            <AmountBox
              key={r.t.symbol}
              t={r.t}
              text={r.text}
              onText={(x) => onAdd(next(r.t, x))}
              usdText={usdFor(r.amount, r.t)}
              balanceText={amountText(r.balance, r.t)}
              onMax={() => onAdd(next(r.t, addText(Math.max(0, r.balance - (from === 'wallet' ? 2 * ledgerFee(r.t) : 0)) * (1 - 1e-9), r.t)))}
              message={r.over ? `Not enough ${r.t.symbol} in ${where}` : undefined}
              notNeeded={!r.needed}
            />
          ))}
        </div>
      </div>
      <div className={cn(HAIRLINE, 'flex flex-col')}>
        <DetailRow k="Ledger fees">{v.feesText}</DetailRow>
        <DetailRow k={from === 'wallet' ? 'Your wallet pays' : 'DEX balance pays'}>{v.paysText}</DetailRow>
        <DetailRow k="Position after">
          {worthText([{ token: base, amount: p.amountBase }, { token: quote, amount: p.amountQuote }, ...v.rows.map((r) => ({ token: r.t, amount: r.amount }))])}
        </DetailRow>
        <DetailRow k="Pay from"><MoneyLine where={from} /></DetailRow>
      </div>
    </>
  );
}

// ---------------------------------------------------------------- the wallet's steps

/** "In your wallet": the steps ahead, numbered; while the wallet signs each checks in (the live steps). A change of which
 *  steps there are swaps the list in place (CardSwap), so the card glides to its new height. */
export function StepsLive({ steps, states, error, className }: { steps: WalletStep[]; states: StepState[] | null; error?: string | null; className?: string }) {
  const views: StepView[] = steps.map((s, i) => {
    const state = states?.[i] ?? 'todo';
    return { key: `w${i}`, label: s.label, sub: state === 'wait' ? 'Check your wallet' : s.sub, state };
  });
  return (
    <div className={cn(CARD, className)}>
      <CardTitle title="In your wallet" right={stepsText(steps.length)} />
      <CardSwap id={steps.map((s) => s.label).join('|')}>
        <Steps steps={views} numbered animated />
      </CardSwap>
      <Reveal show={!!error}>
        <p className="pt-1 text-sm font-medium text-fail">{error}</p>
      </Reveal>
    </div>
  );
}

/** "Lets Swapic take 100 ICP from your wallet", or without an amount before one is typed. */
export const approveFor = (t: DexToken, amount: number): WalletStep => ({
  label: `Approve ${t.symbol}`,
  sub: amount > 0 ? `Lets Swapic take ${amountText(amount, t)} ${t.symbol} from your wallet` : `Lets Swapic take ${t.symbol} from your wallet`,
});
export const NO_GAS = 'No gas';

// ---------------------------------------------------------------- done

/** One move of a finished action: a token that left a place (negative) or arrived (positive). */
export interface Leg { token: DexToken; amount: number; place: Place }

export interface DoneInfo {
  title: string;
  /** The pool it was about (its two logos), a new pool's pair, or the token (the DEX balance's moves). */
  pool?: DexPool;
  pair?: [DexToken, DexToken];
  token?: DexToken;
  big: string;
  small: string;
  legs: Leg[];
  /** Done goes back this many pages (to where the action started). */
  back: number;
  /** A new position: View position opens it. */
  view?: number;
}

const legSub = (l: Leg) => (l.amount < 0 ? (l.place === 'wallet' ? 'From your wallet' : 'From your DEX balance') : l.place === 'wallet' ? 'To your wallet' : 'To your DEX balance');
const signedAmt = (l: Leg) => `${l.amount < 0 ? '−' : '+'}${amt(Math.abs(l.amount), l.token)}`;

/** After the wallet's steps: the live Delivered circle (another flow's page: the Swapic mark; the ring closes green, the
 *  check draws in, the glow comes up), what it was, every token that moved and where, then Done (and View position for a
 *  new one). */
export function DonePage({ done, onDone, onView }: { done: DoneInfo; onDone: () => void; onView?: () => void }) {
  return (
    <>
      <div className={cn('w-full', BACK)}><BoxHeader title={done.title} /></div>
      <div className={cn(CARD, 'w-full items-center gap-y-3 py-8 text-center md:py-10')}>
        <LiveRing phase="delivered" logo={SWAPIC_LOGO} badge progress={1} fillFor={0} />
        <div className="mt-3 flex items-center gap-x-2">
          {done.pool ? (
            <PairLogos a={done.pool.base} b={done.pool.quote} size="h-6 w-6" />
          ) : done.pair ? (
            <PairLogos a={done.pair[0]} b={done.pair[1]} size="h-6 w-6" />
          ) : done.token ? (
            <TokenLogo t={done.token} size="h-6 w-6" />
          ) : null}
          <p className="text-lg font-semibold text-white">{done.big}</p>
        </div>
        <p className="text-sm font-medium text-secondary">{done.small}</p>
      </div>
      {done.legs.length > 0 && (
        <div className={cn(CARD, 'w-full')}>
          {done.legs.map((l, i) => (
            <TokenRow
              key={i}
              t={l.token}
              badge={l.place === 'dex' ? SWAPIC_LOGO : ICP_BADGE}
              title={signedAmt(l)}
              sub={legSub(l)}
              right={usdFor(Math.abs(l.amount), l.token)}
              tone={l.amount < 0 ? 'text-secondary' : 'text-white'}
            />
          ))}
        </div>
      )}
      <div className="flex w-full items-center gap-x-2">
        {onView ? (
          <>
            <button type="button" onClick={onDone} className={cn(QUIET, 'h-12 shrink-0 px-5')}>Done</button>
            <ActionButton isDisabled={false} onClick={onView}>View position</ActionButton>
          </>
        ) : (
          <ActionButton isDisabled={false} onClick={onDone}>Done</ActionButton>
        )}
      </div>
    </>
  );
}

// ---------------------------------------------------------------- token picker

/** A page that picks a token: a search, then a row per token with what the place holds of it (the picked one marked). */
export function TokenPage({ title, tokens, picked, place, balanceAt, onPick, onBack }: {
  title: string;
  tokens: DexToken[];
  picked?: TokenSymbol;
  place: Place;
  balanceAt: (t: DexToken, p: Place) => number;
  onPick: (s: TokenSymbol) => void;
  onBack: () => void;
}) {
  const [q, setQ] = React.useState('');
  const w = q.trim().toLowerCase();
  const rows = tokens.filter((t) => !w || t.symbol.toLowerCase().includes(w) || t.name.toLowerCase().includes(w));
  return (
    <>
      <div className={cn('w-full', BACK)}><BoxHeader title={title} onBack={onBack} /></div>
      <div className={cn(CARD, 'w-full')}>
        <SearchField value={q} onChange={setQ} placeholder="Search tokens" />
        <div className="flex flex-col">
          {rows.map((t) => {
            const on = t.symbol === picked;
            const has = balanceAt(t, place);
            return (
              <button
                key={t.symbol}
                type="button"
                onClick={() => onPick(t.symbol as TokenSymbol)}
                className={cn('-mx-3 flex items-center justify-between gap-3 rounded-xl px-3 py-2.5 text-left hover:bg-white/[0.05]', tw.quick, tw.pressRow, on && 'bg-white/[0.05]')}
              >
                <span className="flex min-w-0 items-center gap-x-3">
                  <Badged t={t} badge={place === 'dex' ? SWAPIC_LOGO : ICP_BADGE} size="h-9 w-9" badgeSize="h-4 w-4" />
                  <span className="min-w-0">
                    <span className="block truncate text-sm font-semibold text-white">{t.symbol}</span>
                    <span className="block truncate text-xs text-secondary">{t.name}</span>
                  </span>
                </span>
                <span className="shrink-0 text-right">
                  <span className="block text-sm font-semibold text-white">{amountOf(has, t)}</span>
                  <span className="block text-xs text-secondary">{usdFor(has, t)}</span>
                </span>
              </button>
            );
          })}
          {!rows.length && <p className="py-3 text-center text-sm text-secondary">No tokens found</p>}
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------- recent moves

const KIND_WORD: Record<Move['kind'], string> = {
  swap: 'Swap', open: 'Open position', add: 'Add liquidity', remove: 'Remove liquidity', collect: 'Collect fees', deposit: 'Deposit', withdraw: 'Withdraw', createPool: 'Create pool',
};

interface RecentRow { key: string; token: DexToken; title: string; sub: string; amount: number }

/** The DEX balance's moves, newest first: each leg of your DEX activity that moved tokens in or out of it. Five show; See
 *  all opens the rest; none says so. */
export function RecentCard({ moves, className }: { moves: Move[]; className?: string }) {
  const [all, setAll] = React.useState(false);
  const now = Date.now();
  const rows: RecentRow[] = moves.flatMap((m) =>
    m.legs
      .filter((l) => l.place === 'dex' && l.amount !== 0)
      .map((l, i) => ({ key: `m${m.id}-${i}`, token: tokenOrStandIn(l.symbol), title: KIND_WORD[m.kind], sub: fmt.ago(m.at, now), amount: l.amount })),
  );
  const row = (r: RecentRow) => (
    <TokenRow
      key={r.key}
      t={r.token}
      badge={ICP_BADGE}
      title={r.title}
      sub={r.sub}
      right={`${r.amount > 0 ? '+' : '−'}${amt(Math.abs(r.amount), r.token)}`}
      tone={r.amount > 0 ? 'text-white' : 'text-secondary'}
    />
  );
  return (
    <div className={cn(CARD, className)}>
      <CardTitle
        title="Recent"
        right={rows.length > 5 ? <button type="button" onClick={() => setAll((a) => !a)} className={cn(QUIET, 'h-7 shrink-0 px-2.5 text-xs')}>{all ? 'Show less' : 'See all'}</button> : undefined}
      />
      {rows.length ? rows.slice(0, 5).map(row) : <p className="text-sm text-secondary">No deposits or withdrawals yet</p>}
      <Reveal show={all} className="flex flex-col gap-y-3">{rows.slice(5).map(row)}</Reveal>
    </div>
  );
}
