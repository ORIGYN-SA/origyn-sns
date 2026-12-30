'use client';
// DEX samples, round two, direction C ("Tidy B"), earn side: a new position on one page, as B, read top to bottom and left
// to right. Each section is a card with its number in the title row: left 1 Pair, 2 Fee tier, 3 Price range (the price now,
// or a new pool's starting price field in its place; the presets; the range chart with its handles; min and max with − and
// +); right 4 Amounts (where it pays from in the card's top row), Your position (what opens, B's summary and A's review
// rows), In your wallet (the steps the wallet will sign), Open position at the foot. The price range card takes the spare
// height, so both columns end level. A range fully above or below the price takes one token: the other field says so.
import { ChevronDownIcon } from '@/components/icons';
import { FIELD } from '@/components/ui/styles';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { isAmountText, NOT_AMOUNT_KEYS } from '@/lib/money';
import { PairLogos, RangeBadge, TokenLogo } from '../shell';
import { feeLabel, fmt, type DexToken } from '../data';
import { amountOf } from '../liquidity/model';
import { NewPoolPill, PresetChips, PriceField, RangeBar } from '../liquidity/parts';
import { RangeChart } from '../liquidity/RangeChart';
import { boundText, feesText, pctFrom, type Draft } from '../liquidity/useDraft';
import { approveStep, CARD, CardTitle, DetailRow, HAIRLINE, MoneyLine, signed, usd, type WalletStep } from './parts';
import { worthText } from '../positions/fixtures';

/** One token of the pair: a select field (the token picker opens from it). */
function TokenSelect({ t, onClick }: { t: DexToken; onClick?: () => void }) {
  return (
    <button type="button" onClick={onClick} className={cn(FIELD, 'flex h-12 w-full min-w-0 items-center gap-x-1.5 px-2.5 text-left hover:border-line-strong md:gap-x-2.5 md:px-3', tw.press)}>
      <TokenLogo t={t} size="h-6 w-6 md:h-7 md:w-7" />
      <span className="min-w-0 flex-1 truncate text-base font-semibold text-white">{t.symbol}</span>
      <ChevronDownIcon width={16} height={16} className="shrink-0 text-secondary" />
    </button>
  );
}

/** 1 Pair: the two tokens; a pair with no pool yet says so in the title row (not while the pools are `unknown`). `onPick`
 *  opens the token picker for a side. */
export function PairCard({ d, onPick, unknown = false }: { d: Draft; onPick?: (side: 'base' | 'quote') => void; unknown?: boolean }) {
  return (
    <div className={CARD}>
      <CardTitle n={1} title="Pair" right={d.pool === null && !unknown ? <NewPoolPill /> : undefined} />
      <div className="grid grid-cols-2 gap-3">
        <TokenSelect t={d.base} onClick={onPick ? () => onPick('base') : undefined} />
        <TokenSelect t={d.quote} onClick={onPick ? () => onPick('quote') : undefined} />
      </div>
    </div>
  );
}

/** 2 Fee tier: the four tiers in a row, each with its pool's APR and share of the pair's liquidity, or Not created
 *  (`unknown`: the pools have not loaded, so no tier can say it is not created). */
export function TierCard({ d, unknown = false }: { d: Draft; unknown?: boolean }) {
  return (
    <div className={CARD}>
      <CardTitle n={2} title="Fee tier" />
      <div className="grid grid-cols-2 gap-2 md:grid-cols-4 lg:grid-cols-2 xl:grid-cols-4">
        {d.tiers.map((t) => (
          <button
            key={t.fee}
            type="button"
            onClick={() => d.pickFee(t.fee)}
            className={cn(
              'flex min-w-0 flex-col items-start gap-0.5 rounded-2xl border bg-inset px-3 py-2.5 text-left',
              tw.quick,
              tw.pressCard,
              t.fee === d.fee ? 'border-blue-600' : 'border-line hover:border-line-strong',
            )}
          >
            <span className="text-base font-semibold text-white">{t.label}</span>
            {t.pool && t.share !== null ? (
              <>
                <span className="text-xs text-secondary">{fmt.pct(t.pool.apr)} APR</span>
                <span className="text-xs text-secondary">{Math.round(t.share * 100)}% of liquidity</span>
              </>
            ) : (
              <span className="text-xs text-secondary">{unknown ? 'Loading' : 'Not created'}</span>
            )}
          </button>
        ))}
      </div>
    </div>
  );
}

/** The pool's price now, its dollars and its 24 h change, as a details row. */
function CurrentPrice({ d }: { d: Draft }) {
  if (!d.pool || d.price === null) return null;
  const change = d.pool.change24h;
  // DetailRow's look; on a phone the dollars and the change wrap as a whole under the price
  return (
    <div className="flex min-h-7 items-center justify-between gap-3 text-sm">
      <span className="shrink-0 text-secondary">Current price</span>
      <span className="flex min-w-0 flex-wrap items-baseline justify-end gap-x-1.5 text-right">
        <span className="whitespace-nowrap font-semibold text-white">{fmt.price(d.price)} {d.quote.symbol} per {d.base.symbol}</span>
        {d.quote.priced && <span className="whitespace-nowrap text-secondary">{fmt.usd(d.price * d.quote.priceUsd)}</span>}
        <span className={cn('whitespace-nowrap', change >= 0 ? 'text-success' : 'text-fail')}>{signed(change, 2)}</span>
      </span>
    </div>
  );
}

/** A new pool's starting price, typed: 1 GLDT = … OGY, and what that makes one GLDT worth. */
function StartingPrice({ d }: { d: Draft }) {
  return (
    <div className="flex flex-col gap-y-2">
      <div className="flex min-h-7 items-center justify-between gap-3 text-sm">
        <span className="text-secondary">Starting price</span>
        <span className="font-semibold text-white">{!d.quote.priced ? '' : d.price === null ? '$0.00' : `${fmt.usd(d.price * d.quote.priceUsd)} per ${d.base.symbol}`}</span>
      </div>
      <label className={cn(FIELD, 'flex h-12 items-center gap-x-2 px-3')}>
        <span className="shrink-0 text-base text-secondary">1 {d.base.symbol} =</span>
        <input
          type="text"
          inputMode="decimal"
          aria-label="Starting price"
          placeholder="0"
          value={d.startText}
          onKeyDown={(e) => { if (NOT_AMOUNT_KEYS.has(e.key)) e.preventDefault(); }}
          onChange={(e) => { const t = e.target.value.replace(',', '.'); if (t.length <= 15 && isAmountText(t)) d.setStartText(t); }}
          className="h-8 w-full min-w-0 bg-transparent text-lg font-semibold text-white outline-none placeholder:text-faint"
        />
        <span className="shrink-0 text-base font-medium text-secondary">{d.quote.symbol}</span>
      </label>
    </div>
  );
}

/** 3 Price range: the price now (or the starting price), the presets, the chart with its handles, min and max. */
export function RangeCard({ d, className }: { d: Draft; className?: string }) {
  const unit = `${d.quote.symbol} per ${d.base.symbol}`;
  const full = d.lower === 0 && d.upper === Infinity;
  return (
    <div className={cn(CARD, 'min-w-0 gap-y-4', className)}>
      <CardTitle n={3} title="Price range" />
      {d.pool ? <CurrentPrice d={d} /> : <StartingPrice d={d} />}
      <PresetChips value={d.preset} onPick={d.pickPreset} />
      <div className="flex flex-auto shrink-0 flex-col">
        <RangeChart
          bars={d.bars}
          price={d.price}
          lower={d.lower}
          upper={d.upper}
          domain={d.domain}
          className={cn(d.pool ? 'h-44 md:h-48' : 'h-28 md:h-32', 'flex-auto shrink-0')}
          grow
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

/** An amount's dollars as its field shows them. */
export const usdOf = (text: string, t: DexToken) => {
  const v = Number(text);
  if (!t.priced) return '';
  return text && Number.isFinite(v) ? usd(v * t.priceUsd) : '$0.00';
};

/** Your position: what opens (its value now, the pair and tier, in range or not, the range against the price) and B's and
 *  A's review rows. */
export function SummaryCard({ d, className }: { d: Draft; className?: string }) {
  const unit = `${d.quote.symbol} per ${d.base.symbol}`;
  return (
    <div className={cn(CARD, className)}>
      <CardTitle title="Your position" right={<RangeBadge inRange={d.needs === 'both'} />} />
      <div className="flex w-full items-center gap-4">
        <PairLogos a={d.base} b={d.quote} size="h-10 w-10 md:h-12 md:w-12" />
        <div className="min-w-0">
          <p className="text-xl font-semibold leading-7 text-white md:text-2xl md:leading-8">{worthText([{ token: d.base, amount: d.baseAmount }, { token: d.quote, amount: d.quoteAmount }])}</p>
          <p className="text-sm text-secondary">{d.base.symbol} / {d.quote.symbol} · {feeLabel(d.fee)}</p>
        </div>
      </div>
      <RangeBar d={d} />
      <div className={cn(HAIRLINE, 'flex flex-col')}>
        <DetailRow k="Min price">{boundText(d.lower)} {unit}</DetailRow>
        <DetailRow k="Max price">{boundText(d.upper)} {unit}</DetailRow>
        {d.pool && <DetailRow k="Pool APR">{fmt.pct(d.pool.apr)}</DetailRow>}
        <DetailRow k="Ledger fees">{feesText(d)}</DetailRow>
        <DetailRow k="Pay from"><MoneyLine where={d.payFrom} /></DetailRow>
        <DetailRow k="Remove liquidity" tone="green">Anytime</DetailRow>
      </div>
    </div>
  );
}

/** The wallet's steps: a new pool is created first, then an approval per token paid from the wallet, then the position. */
export function stepsOf(d: Draft): WalletStep[] {
  return [
    ...(d.pool === null && d.price !== null ? [{ label: 'Create pool', sub: `1 ${d.base.symbol} = ${fmt.price(d.price)} ${d.quote.symbol}` }] : []),
    ...(d.payFrom === 'wallet' && d.baseAmount > 0 ? [approveStep(d.base, amountOf(d.baseAmount, d.base))] : []),
    ...(d.payFrom === 'wallet' && d.quoteAmount > 0 ? [approveStep(d.quote, amountOf(d.quoteAmount, d.quote))] : []),
    { label: 'Open position', sub: 'No gas' },
  ];
}
