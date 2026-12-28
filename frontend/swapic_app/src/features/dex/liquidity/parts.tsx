'use client';
// DEX samples, liquidity area: the pieces both directions build a new position from, each in the app's own look: the token
// button and the amount card are the Swap and Stake cards (TokenCard, AmountCard) class for class, the preset chips are
// Withdraw's percent chips with their sliding pill, the summary is Stake's result card, the fields are the app's FIELD.
import * as React from 'react';
import { Minus } from 'lucide-react';
import { Card } from '@/components/ui/card';
import { Rows } from '@/components/design/Rows';
import { statCard } from '@/components/design/stat-card';
import { ChevronDownIcon, PlusIcon, SparkleIcon } from '@/components/icons';
import { NOTE_BLUE, QUIET } from '@/components/ui/styles';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { isAmountText, NOT_AMOUNT_KEYS } from '@/lib/money';
import { SlidingPill } from '@/features/pool/components/parts';
import { PairLogos, RangeBadge, Segmented, TokenLogo } from '../shell';
import { feeLabel, fmt, type DexToken, type FeePips } from '../data';
import { amountOf, dexBalance, PRESETS, walletBalance, type PayFrom, type Preset, type TierFacts } from './model';
import { RangeChart } from './RangeChart';
import { boundText, feesText, pctFrom, type Draft } from './useDraft';

/** A group's name above its cards. */
export function Heading({ children, right }: { children: React.ReactNode; right?: React.ReactNode }) {
  return (
    <div className="flex min-h-6 items-center justify-between gap-3">
      <p className="text-sm font-medium text-secondary">{children}</p>
      {right}
    </div>
  );
}

/** One token of the pair: opens the token page (TokenCard's surface and press). */
export function TokenButton({ t, onClick, compact }: { t: DexToken; onClick?: () => void; compact?: boolean }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        'flex w-full min-w-0 items-center gap-2 rounded-3xl border border-line bg-input-fields p-3 text-left hover:border-line-strong md:gap-3',
        compact ? 'md:p-4' : 'md:p-5',
        tw.quick,
        tw.pressCard,
      )}
    >
      <TokenLogo t={t} size={compact ? 'h-8 w-8 md:h-9 md:w-9' : 'h-8 w-8 md:h-10 md:w-10'} />
      <span className={cn('min-w-0 flex-1 truncate text-base font-semibold text-white', compact ? 'md:text-lg' : 'md:text-xl')}>{t.symbol}</span>
      <ChevronDownIcon className="shrink-0 text-secondary" />
    </button>
  );
}

/** The four fee tiers as cards, each with its own numbers; the picked one blue. `dense`: two lines, the APR beside the tier. */
export function FeeTiers({ tiers, fee, onPick, className, dense }: { tiers: TierFacts[]; fee: FeePips; onPick: (f: FeePips) => void; className?: string; dense?: boolean }) {
  return (
    <div className={cn('grid gap-3', className)}>
      {tiers.map((t) => (
        <button
          key={t.fee}
          type="button"
          onClick={() => onPick(t.fee)}
          className={cn(
            'flex min-w-0 flex-col items-start gap-1 rounded-3xl border bg-input-fields p-4 text-left',
            tw.quick,
            tw.pressCard,
            t.fee === fee ? 'border-blue-600' : 'border-line hover:border-line-strong',
          )}
        >
          <span className="flex w-full items-baseline justify-between gap-2">
            <span className="text-base font-semibold text-white md:text-lg">{t.label}</span>
            {dense && t.pool && <span className="truncate text-xs text-secondary">{fmt.pct(t.pool.apr)} APR</span>}
          </span>
          {t.pool && t.share !== null ? (
            <>
              <span className="text-xs text-secondary">{Math.round(t.share * 100)}% of liquidity</span>
              {!dense && <span className="text-xs text-secondary">{fmt.pct(t.pool.apr)} APR</span>}
            </>
          ) : (
            <span className="text-xs text-secondary">Not created</span>
          )}
        </button>
      ))}
    </div>
  );
}

/** Full range, Wide, Narrow, Custom: Withdraw's percent chips. */
export function PresetChips({ value, onPick }: { value: Preset; onPick: (p: Preset) => void }) {
  const id = React.useId();
  return (
    <div className="flex items-center gap-2 md:gap-2.5">
      {PRESETS.map((p) => {
        const on = p.value === value;
        return (
          <button
            key={p.value}
            type="button"
            onClick={() => onPick(p.value)}
            className={cn(
              'relative flex h-8 min-w-0 flex-1 cursor-pointer items-center justify-center whitespace-nowrap rounded-full px-2 text-xs',
              tw.quick,
              tw.press,
              on ? 'font-medium text-white' : 'bg-white/[0.06] text-secondary hover:bg-white/10',
            )}
          >
            {on && <SlidingPill id={`preset-${id}`} />}
            <span className="relative">{p.label}</span>
          </button>
        );
      })}
    </div>
  );
}

const STEP = cn(QUIET, 'h-8 w-8 shrink-0 disabled:pointer-events-none disabled:opacity-40');

/** Min price or Max price: typed (snapped on leaving the field), or stepped one tick spacing with − and +. */
export function PriceField({ label, value, unit, pct, onStep, onCommit, disabled }: {
  label: string; value: number; unit: string; pct: string | null; onStep: (dir: 1 | -1) => void; onCommit: (v: number) => void; disabled?: boolean;
}) {
  const [text, setText] = React.useState<string | null>(null);
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-2xl border border-line bg-inset p-3 transition-colors duration-100 focus-within:border-line-strong md:p-4">
      <div className="min-w-0 flex-1">
        <div className="flex items-center justify-between gap-2">
          <p className="text-xs font-medium text-secondary md:text-sm">{label}</p>
          {pct && <p className="text-xs text-secondary">{pct}</p>}
        </div>
        <input
          type="text"
          inputMode="decimal"
          aria-label={label}
          disabled={disabled}
          value={text ?? boundText(value)}
          onFocus={() => setText(boundText(value).replace(/,/g, ''))}
          onChange={(e) => { const t = e.target.value.replace(',', '.'); if (/^\d*\.?\d*$/.test(t)) setText(t); }}
          onBlur={() => { const v = Number(text); if (text && v > 0) onCommit(v); setText(null); }}
          onKeyDown={(e) => { if (e.key === 'Enter') e.currentTarget.blur(); }}
          className="h-8 w-full bg-transparent text-lg font-semibold text-white outline-none disabled:text-white md:text-xl"
        />
        <p className="truncate text-xs text-secondary">{unit}</p>
      </div>
      <div className="flex shrink-0 flex-col gap-1.5">
        <button type="button" aria-label={`${label} up`} disabled={disabled} onClick={() => onStep(1)} className={STEP}><PlusIcon width={16} height={16} /></button>
        <button type="button" aria-label={`${label} down`} disabled={disabled} onClick={() => onStep(-1)} className={STEP}><Minus size={16} strokeWidth={1.75} aria-hidden /></button>
      </div>
    </div>
  );
}

/** The price range: presets, the price, the chart and the two bounds. `grow`: the chart takes the card's spare height;
 *  `dense`: the presets and the price share one row on wide screens. */
export function RangeCard({ d, plot, grow, dense, className }: { d: Draft; plot: string; grow?: boolean; dense?: boolean; className?: string }) {
  const unit = `${d.quote.symbol} per ${d.base.symbol}`;
  const full = d.lower === 0 && d.upper === Infinity;
  const price = (
    <div className={cn('flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 text-sm', dense && 'lg:flex-col lg:items-end lg:gap-y-0.5')}>
      <span className={cn('text-secondary', dense && 'lg:text-xs')}>{d.pool ? 'Current price' : 'Starting price'}</span>
      <span className="font-semibold text-white">
        {d.price === null ? '-' : `${fmt.price(d.price)} ${unit}`}
        {d.price !== null && <span className="ml-1.5 font-normal text-secondary">{fmt.usd(d.price * d.quote.priceUsd)}</span>}
        {dense && d.pool && <span className={cn('ml-1.5 font-normal', d.pool.change24h >= 0 ? 'text-success' : 'text-fail')}>{fmt.pct(d.pool.change24h, true)}</span>}
      </span>
    </div>
  );
  return (
    <div className={cn(statCard, 'min-w-0 gap-y-4', className)}>
      {dense ? (
        <div className="flex flex-col gap-4 lg:flex-row lg:items-center lg:justify-between">
          <div className="lg:w-[360px] lg:shrink-0"><PresetChips value={d.preset} onPick={d.pickPreset} /></div>
          {price}
        </div>
      ) : (
        <>
          <PresetChips value={d.preset} onPick={d.pickPreset} />
          {price}
        </>
      )}
      <div className={cn('flex flex-col', grow && 'flex-auto shrink-0')}>
        <RangeChart
          bars={d.bars}
          price={d.price}
          lower={d.lower}
          upper={d.upper}
          domain={d.domain}
          className={cn(plot, grow && 'flex-auto shrink-0')}
          grow={grow}
          onBound={d.setBound}
          empty="No liquidity yet"
          priceTag
        />
      </div>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <PriceField label="Min price" value={d.lower} unit={unit} pct={pctFrom(d.lower, d.price)} disabled={full || d.lower === 0} onStep={(dir) => d.stepBound('lower', dir)} onCommit={(v) => d.setBound('lower', v)} />
        <PriceField label="Max price" value={d.upper} unit={unit} pct={pctFrom(d.upper, d.price)} disabled={full || d.upper === Infinity} onStep={(dir) => d.stepBound('upper', dir)} onCommit={(v) => d.setBound('upper', v)} />
      </div>
    </div>
  );
}

/** The pool is new: a small blue state pill. */
export const NewPoolPill = () => (
  <span className={cn('inline-flex h-6 shrink-0 items-center gap-x-1.5 rounded-full px-2.5 text-xs font-medium text-white', NOTE_BLUE)}>
    <SparkleIcon width={16} height={16} className="text-blue-300" />
    New pool
  </span>
);

/** A new pool's starting price: 1 GLDT = … OGY, and what that makes the base worth. `dense`: one row on wide screens;
 *  `label`: the card says what it is (when no heading above it does). */
export function StartingPrice({ d, dense, label }: { d: Draft; dense?: boolean; label?: boolean }) {
  return (
    <Card className={cn('cursor-auto flex-col items-stretch gap-2 p-4 md:p-5', dense && 'lg:flex-row lg:items-center lg:gap-4 lg:py-4')}>
      {label && <p className="shrink-0 text-xs font-medium text-secondary md:text-sm">Starting price</p>}
      <div className="flex w-full min-w-0 items-center gap-3 lg:flex-1">
        <span className="shrink-0 text-lg text-secondary md:text-xl">1 {d.base.symbol} =</span>
        <label className="flex h-12 min-w-0 flex-1 items-center gap-2 rounded-xl border border-line bg-white/[0.06] px-3 transition-colors duration-100 focus-within:border-line-strong">
          <input
            type="text"
            inputMode="decimal"
            aria-label="Starting price"
            placeholder="0"
            value={d.startText}
            onKeyDown={(e) => { if (NOT_AMOUNT_KEYS.has(e.key)) e.preventDefault(); }}
            onChange={(e) => { const t = e.target.value.replace(',', '.'); if (t.length <= 15 && isAmountText(t)) d.setStartText(t); }}
            className="h-8 w-full min-w-0 bg-transparent text-xl text-white outline-none placeholder:text-faint md:text-2xl"
          />
          <span className="shrink-0 text-base font-medium text-secondary md:text-lg">{d.quote.symbol}</span>
        </label>
      </div>
      <p className={cn('text-xs font-normal text-secondary md:text-sm', dense && 'lg:shrink-0')}>
        {d.price === null ? '$0.00' : `${fmt.usd(d.price * d.quote.priceUsd)} per ${d.base.symbol}`}
      </p>
    </Card>
  );
}

/** AmountCard, class for class, for one side of the pair; `notNeeded`: the range takes none of this token. */
export function PairAmountCard({ t, text, onText, balance, onMax, message, notNeeded }: {
  t: DexToken; text: string; onText: (t: string) => void; balance: number; onMax: () => void; message?: string; notNeeded?: boolean;
}) {
  const v = Number(text);
  const usd = text && Number.isFinite(v) ? fmt.usd(v * t.priceUsd, { compact: false }) : '$0.00';
  return (
    <Card className="cursor-auto flex-col items-stretch gap-3 p-4 md:p-5">
      <div className="flex w-full items-center justify-between gap-3 text-xs font-medium md:text-sm">
        <p className="text-secondary">{t.symbol}</p>
        {!notNeeded && (
          <div className="flex min-w-0 items-center gap-2 font-normal text-secondary">
            <span className="truncate">Balance <span className="text-white">{amountOf(balance, t)}</span></span>
            <button
              type="button"
              onClick={onMax}
              className={cn('shrink-0 rounded-full bg-white/[0.08] px-2.5 py-0.5 text-xs font-medium text-white hover:bg-white/[0.14]', tw.quick, tw.press)}
            >
              Max
            </button>
          </div>
        )}
      </div>
      <div className="flex w-full items-center gap-3 md:gap-4">
        <TokenLogo t={t} size={cn('h-9 w-9 md:h-12 md:w-12', notNeeded && 'opacity-40 grayscale')} />
        <div className="flex min-w-0 flex-1 flex-col">
          {notNeeded ? (
            <p className="flex h-8 items-center text-lg font-normal text-secondary md:text-xl">Not needed</p>
          ) : (
            <input
              type="text"
              inputMode="decimal"
              autoComplete="off"
              aria-label={`${t.symbol} amount`}
              placeholder="Enter amount"
              value={text}
              onKeyDown={(e) => { if (NOT_AMOUNT_KEYS.has(e.key)) e.preventDefault(); }}
              onChange={(e) => { const x = e.target.value.replace(',', '.'); if (x.length <= 15 && isAmountText(x)) onText(x); }}
              className="h-8 w-full bg-transparent text-primary outline-none placeholder:text-lg placeholder:font-normal placeholder:text-faint md:placeholder:text-xl"
            />
          )}
          <p className="min-h-4 text-xs font-normal leading-4 md:min-h-5 md:text-sm md:leading-5">
            {message ? <span key={message} className="block animate-slide-in-from-top text-warn">{message}</span> : <span className="text-secondary">{notNeeded ? `0 ${t.symbol}` : usd}</span>}
          </p>
        </div>
      </div>
    </Card>
  );
}

/** The two amounts of a draft, the second following the first. */
export function PairAmounts({ d }: { d: Draft }) {
  const bal = (t: DexToken) => (d.payFrom === 'dex' ? dexBalance(t) : walletBalance(t));
  return (
    <>
      <PairAmountCard t={d.base} text={d.baseText} onText={d.setBaseText} balance={bal(d.base)} onMax={() => d.max('base')} message={d.baseMessage} notNeeded={d.needs === 'quote'} />
      <PairAmountCard t={d.quote} text={d.quoteText} onText={d.setQuoteText} balance={bal(d.quote)} onMax={() => d.max('quote')} message={d.quoteMessage} notNeeded={d.needs === 'base'} />
    </>
  );
}


/** Pay from: the wallet (two ledger fees per token) or the DEX balance (none). */
export function PayFromRow({ value, onChange }: { value: PayFrom; onChange: (p: PayFrom) => void }) {
  const id = React.useId();
  return (
    <div className="flex items-center justify-between gap-3">
      <p className="text-sm font-medium text-secondary">Pay from</p>
      <Segmented id={`pay-${id}`} items={[{ value: 'wallet', label: 'Wallet' }, { value: 'dex', label: 'DEX balance' }]} value={value} onChange={onChange} />
    </div>
  );
}

/** A label's place on the range bar: centred on its point, held inside the bar at the ends. */
const labelAt = (pct: number): React.CSSProperties => ({ left: `${pct}%`, transform: `translateX(${pct < 8 ? '0' : pct > 92 ? '-100%' : '-50%'})` });

/** The range against the price at a glance: the bounds as a blue stretch on a track, the price as a white mark. */
export function RangeBar({ d }: { d: Draft }) {
  const p = d.price;
  const full = d.lower === 0 && d.upper === Infinity;
  let l = 0;
  let u = 100;
  let m = 50;
  if (!full && p !== null) {
    // the track spans the bounds and the price, with a quarter of that span on each side
    const lo = Math.min(d.lower === 0 ? p : d.lower, p);
    const hi = Math.max(d.upper === Infinity ? p : d.upper, p);
    const pad = (hi - lo) * 0.25 || p * 0.1;
    const x = (v: number) => ((v - (lo - pad)) / (hi - lo + 2 * pad)) * 100;
    l = d.lower === 0 ? 0 : x(d.lower);
    u = d.upper === Infinity ? 100 : x(d.upper);
    m = x(p);
  }
  return (
    <div className="relative h-[52px] w-full text-xs font-normal">
      {p !== null && <span className="absolute top-0 whitespace-nowrap font-medium text-white" style={labelAt(m)}>{fmt.price(p)}</span>}
      <div className="absolute inset-x-0 top-[22px] h-2 rounded-full bg-white/[0.08]">
        <div className="absolute inset-y-0 rounded-full bg-[#2160D5]" style={{ left: `${l}%`, width: `${u - l}%` }} />
        {p !== null && <div className="absolute -inset-y-1 w-0.5 -translate-x-1/2 rounded-full bg-white" style={{ left: `${m}%` }} />}
      </div>
      <span className="absolute bottom-0 whitespace-nowrap text-secondary" style={labelAt(l)}>{boundText(d.lower)}</span>
      <span className="absolute bottom-0 whitespace-nowrap text-secondary" style={labelAt(u)}>{boundText(d.upper)}</span>
    </div>
  );
}

/** What opens: Stake's result card, with the pair, its value now, the range and the ledger fees. */
export function PositionSummary({ d, className, bar = true, priceRow = true }: { d: Draft; className?: string; bar?: boolean; priceRow?: boolean }) {
  const unit = `${d.quote.symbol} per ${d.base.symbol}`;
  const rows: [string, string, string?][] = [
    ['Min price', `${boundText(d.lower)} ${unit}`],
    ['Max price', `${boundText(d.upper)} ${unit}`],
    ...(priceRow ? [[d.pool ? 'Current price' : 'Starting price', d.price === null ? '-' : `${fmt.price(d.price)} ${unit}`] as [string, string]] : []),
    ...(d.pool ? [['Pool APR', fmt.pct(d.pool.apr)] as [string, string]] : []),
    ['Ledger fees', feesText(d)],
  ];
  return (
    <Card className={cn('cursor-auto flex-col items-start justify-between gap-3', className)}>
      <div className="flex w-full flex-col gap-3">
        <div className="flex w-full items-center justify-between gap-3">
          <p className="text-sm font-semibold">Your position</p>
          <RangeBadge inRange={d.needs === 'both'} />
        </div>
        <div className="flex w-full items-center gap-4">
          <PairLogos a={d.base} b={d.quote} size="h-10 w-10 md:h-12 md:w-12" />
          <div className="min-w-0">
            <p>{fmt.usd(d.valueUsd, { compact: false })}</p>
            <p className="text-sm font-normal text-secondary">{d.base.symbol} / {d.quote.symbol} · {feeLabel(d.fee)}</p>
          </div>
        </div>
        {bar && <RangeBar d={d} />}
      </div>
      <Rows rows={rows} />
    </Card>
  );
}
