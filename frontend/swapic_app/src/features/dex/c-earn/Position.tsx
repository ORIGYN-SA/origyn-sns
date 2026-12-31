'use client';
// DEX samples, round two, direction C ("Tidy B"), earn side: one position, #12 (ICP / ckUSDC 0.3%). B's page regrouped: the
// header row names it (Back, the pair, its tier, its number, in range or not); the tiles give its numbers (Value, Unclaimed
// fees, Fees earned, Fee APR, each with its small line; B's "Opened 8 Dec" and Fee APR moved here from the header, so
// nothing shows twice); left the price range (min, the price now, max, over the pool's liquidity) and the fees it earned by
// day; right the tokens it holds (each token's amount, part and fees) and one card for what you can do, Add | Remove |
// Collect, with Wallet | DEX balance in its top row (where Remove and Collect send to, where Add pays from); then In your
// wallet and the one blue button. The left cards take the spare height, so both columns end level. Phones read it as one
// list: tokens, range, the action card, its steps and button, then the fees chart.
import * as React from 'react';
import { Avatar } from '@/components/ui/avatar';
import { VolumeChart } from '@/components/ui/volume-chart';
import { cn } from '@/lib/cn';
import { FeeChip, PairLogos, RangeBadge } from '../shell';
import { fmt, inRange, type DexPosition, type DexToken } from '../data';
import {
  amountText, amt, collectView, dayText, earnedUsd, feeApr, feesText, feesWorth, keptNote, pairName, positionWorth, rangeView,
  rate, removeView, sharesOf, STABLE, unitOf, worthText,
} from '../positions/fixtures';
import { BackLink, NumberChip, PctChips, TokenRow } from '../positions/parts';
import { RangeChart } from './charts';
import { CARD, CARD_TITLE, CardTitle, DetailRow, HAIRLINE, MoneyLine, signed, Tiles, usd, usdFor, type Money } from './parts';

/** Which part of the action card is open. */
export type PositionTab = 'add' | 'remove' | 'collect';
export const TABS: { value: PositionTab; label: string }[] = [
  { value: 'add', label: 'Add' },
  { value: 'remove', label: 'Remove' },
  { value: 'collect', label: 'Collect' },
];

/** An Add field's text: stables to the cent (480.07), others to 4 places (B's). */
export const addText = (v: number, t: DexToken) => (STABLE.has(t.symbol) ? v.toFixed(2) : String(Number(v.toFixed(4))));

// ---------------------------------------------------------------- what it is, what it holds

export function Header({ p, onBack }: { p: DexPosition; onBack?: () => void }) {
  return (
    <div className="flex w-full min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
      <BackLink onClick={onBack} />
      <span className="h-6 w-px bg-line max-md:hidden" />
      <PairLogos a={p.pool.base} b={p.pool.quote} size="h-8 w-8 md:h-10 md:w-10" />
      <p className="whitespace-nowrap text-2xl font-semibold text-white md:text-3xl">{pairName(p.pool)}</p>
      <div className="flex items-center gap-x-1">
        <FeeChip fee={p.pool.fee} />
        <NumberChip id={p.id} />
        <RangeBadge inRange={inRange(p)} />
      </div>
    </div>
  );
}

export function PositionTiles({ p }: { p: DexPosition }) {
  return (
    <Tiles
      rows={[
        { label: 'Value', value: positionWorth(p), sub: `opened ${dayText(p.openedAt)}` },
        { label: 'Unclaimed fees', value: feesWorth(p), tone: 'text-success', sub: 'ready to collect' },
        { label: 'Fees earned', value: usd(earnedUsd(p)), sub: `${usd(p.collectedUsd)} collected` },
        { label: 'Fee APR', value: rate(feeApr(p)), sub: `pool average ${fmt.pct(p.pool.apr)}` },
      ]}
    />
  );
}

/** One of the range's three prices: its name, the price, how far from now (the 24 hour change for the price now). On a
 *  phone the note goes under the price (three side by side have no room for both). */
function Stat({ label, value, note, tone, align }: { label: string; value: string; note: string; tone?: string; align?: string }) {
  return (
    <div className={cn('min-w-0', align)}>
      <p className="text-xs text-secondary">{label}</p>
      <p className="font-semibold text-white">
        {value}
        <span className={cn('text-xs font-medium max-md:block md:ml-1', tone ?? 'text-secondary')}>{note}</span>
      </p>
    </div>
  );
}

export function RangeCard({ p, className }: { p: DexPosition; className?: string }) {
  const r = rangeView(p);
  const away = (v: number) => signed((v / r.price - 1) * 100);
  const change = p.pool.change24h;
  return (
    <div className={cn(CARD, className)}>
      <CardTitle title="Price range" right={unitOf(p.pool)} />
      <div className="grid grid-cols-[auto_1fr_auto] gap-3 whitespace-nowrap">
        <Stat label="Min price" value={fmt.price(r.lower)} note={r.full ? '' : away(r.lower)} />
        <Stat label="Current price" value={fmt.price(r.price)} note={`${signed(change, 2)} 24H`} tone={change >= 0 ? 'text-success' : 'text-fail'} align="text-center" />
        <Stat label="Max price" value={fmt.price(r.upper)} note={r.full ? '' : away(r.upper)} align="text-right" />
      </div>
      <div className="h-[170px] w-full lg:min-h-[170px] lg:flex-1">
        <RangeChart p={p} height="100%" />
      </div>
    </div>
  );
}

/** The fees it earned, a bar a day; a bar under the pointer gives its day's dollars in the title row. `days`: its fees by
 *  day (#12's by default). */
export function FeesCard({ p, className, days }: { p: DexPosition; className?: string; days: { day: number; usd: number }[] }) {
  const [hover, setHover] = React.useState<number>(Number.NaN);
  const data = days.map((d) => ({ date: dayText(d.day), value: d.usd, fees: d.usd }));
  return (
    <div className={cn(CARD, className)} onMouseLeave={() => setHover(Number.NaN)}>
      <CardTitle title="Fees by day" right={Number.isNaN(hover) ? `since ${dayText(p.openedAt)}` : `${usd(hover)} that day`} />
      <div className="h-[150px] w-full lg:min-h-[150px] lg:flex-1">
        <VolumeChart chartData={data} setHovered={setHover} height="100%" />
      </div>
    </div>
  );
}

/** Each token: its part of the value, the amount in the position, its unclaimed fees. The title row names the columns. */
export function TokensCard({ p, className }: { p: DexPosition; className?: string }) {
  const [sb, sq] = sharesOf(p);
  const rows: [DexToken, number, number, number][] = [[p.pool.base, p.amountBase, sb, p.feesBase], [p.pool.quote, p.amountQuote, sq, p.feesQuote]];
  return (
    <div className={cn(CARD, className)}>
      <div className="grid grid-cols-[1fr_auto_auto] items-center gap-x-6 gap-y-3 text-sm">
        <p className={cn(CARD_TITLE, 'flex min-h-7 items-center')}>Your tokens</p>
        <span className="text-right text-secondary">In position</span>
        <span className="text-right text-secondary">Fees</span>
        {rows.map(([t, a, share, fees]) => (
          <React.Fragment key={t.symbol}>
            <div className="flex min-w-0 items-center gap-x-3">
              <Avatar src={t.logo} alt={t.symbol} className="h-9 w-9" />
              <p className="truncate font-semibold text-white">
                {t.symbol} <span className="text-xs font-medium text-secondary">{Math.round(share)}%</span>
              </p>
            </div>
            <p className="text-right font-semibold text-white">{amountText(a, t)}</p>
            <p className="text-right font-semibold text-success">{amountText(fees, t)}</p>
          </React.Fragment>
        ))}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- what you can do


/** Remove: how much (B's chips), what you receive per token with its fees (to the wallet after the ledger fee), what stays. */
export function RemoveBody({ p, pct, onPct, to }: { p: DexPosition; pct: number; onPct: (v: number) => void; to: Money }) {
  const v = removeView(p, pct, to);
  return (
    <>
      <div className="flex items-baseline justify-between gap-3">
        <p className="text-2xl font-semibold leading-8 text-white">{pct}%</p>
        <p className="text-sm text-secondary">{worthText(v.rows.map((r) => ({ token: r.t, amount: r.liquidity })))}</p>
      </div>
      <div className="-mt-3">
        <PctChips id="c-remove" value={pct} onPick={onPct} />
      </div>
      <div className={cn(HAIRLINE, 'flex flex-col gap-y-3')}>
        <DetailRow k="You receive, fees included">{worthText(v.rows.map((r) => ({ token: r.t, amount: r.lands })))}</DetailRow>
        {v.rows.map((r) => (
          <TokenRow key={r.t.symbol} t={r.t} title={amt(r.lands, r.t)} sub={`${amountText(r.liquidity, r.t)} + ${amountText(r.fees, r.t)} in fees${keptNote(r, to)}`} right={usdFor(r.lands, r.t)} />
        ))}
      </div>
      <div className={cn(HAIRLINE, 'flex flex-col')}>
        <DetailRow k="Ledger fees">{feesText(v.rows)}</DetailRow>
        <DetailRow k="Left in position">
          {worthText([{ token: p.pool.base, amount: p.amountBase - (v.rows[0]?.liquidity ?? 0) }, { token: p.pool.quote, amount: p.amountQuote - (v.rows[1]?.liquidity ?? 0) }])}
        </DetailRow>
        <DetailRow k="Send to"><MoneyLine where={to} /></DetailRow>
      </div>
    </>
  );
}

/** Collect: every unclaimed fee, per token, as it lands; the position stays open. */
export function CollectBody({ p, to }: { p: DexPosition; to: Money }) {
  const v = collectView(p, to);
  return (
    <>
      <div className="flex flex-col gap-y-3">
        <DetailRow k="You receive">{worthText(v.rows.map((r) => ({ token: r.t, amount: r.lands })))}</DetailRow>
        {v.rows.map((r) => <TokenRow key={r.t.symbol} t={r.t} title={amt(r.lands, r.t)} sub={`${amountText(r.fees, r.t)} earned${keptNote(r, to)}`} right={usdFor(r.lands, r.t)} />)}
      </div>
      <div className={cn(HAIRLINE, 'flex flex-col')}>
        <DetailRow k="Ledger fees">{feesText(v.rows)}</DetailRow>
        <DetailRow k="Position">Stays open</DetailRow>
        <DetailRow k="Send to"><MoneyLine where={to} /></DetailRow>
      </div>
    </>
  );
}
