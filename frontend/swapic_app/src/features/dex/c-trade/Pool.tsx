'use client';
// Direction C ("Tidy B"): one pool's page under DEX pools. One header row says which pool, its price
// (a click turns it around) and what you can do (Swap, Add liquidity). Then B's two columns, ending level: left the big
// chart (Price, Volume, Liquidity over 1D, 1W, 1M) and the transactions; right the pool's numbers two by two, what it holds
// (the amounts and one bar split by value), its two tokens, and your positions in it, each a row, not a box.
import * as React from 'react';
import { PlusIcon, SwapIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { fmt, inRange, type DexPool, type DexPosition, type PoolActivity } from '../data';
import { FeeChip, PairLogos, RangeBadge, TokenLogo } from '../shell';
import { amountText, dayChange, priceText } from '../explore/fixtures';
import { feesWorth, positionWorth } from '../positions/fixtures';
import { BLUE, Back, Change, PricePill } from '../explore/parts';
import { TxRows } from './Activity';
import { PoolChartC } from './PoolChart';
import { CARD, CardTitle, QUIET_MD } from './parts';

const LABEL = 'text-sm text-secondary';

/** The pool's numbers, two by two. */
function Stats({ pool }: { pool: DexPool }) {
  const stats: [string, string, number?][] = [
    ['TVL', fmt.usd(pool.tvlUsd), dayChange(pool.days, 'tvlUsd')],
    ['Volume 24H', fmt.usd(pool.volume24hUsd), dayChange(pool.days, 'volumeUsd')],
    ['Fees 24H', fmt.usd(pool.fees24hUsd)],
    ['APR', fmt.pct(pool.apr)],
    ['Swaps 24H', pool.swaps24h.toLocaleString('en-US')],
    ['Open positions', pool.positions.toLocaleString('en-US')],
  ];
  return (
    <div className={CARD}>
      <CardTitle title="Pool stats" />
      <div className="grid grid-cols-2 gap-x-4 gap-y-4">
        {stats.map(([label, value, change]) => (
          <div key={label} className="min-w-0">
            <p className={LABEL}>{label}</p>
            <p className="whitespace-nowrap font-semibold text-white md:text-lg">
              {value}
              {change !== undefined && Number.isFinite(change) && <Change v={change} className="ml-1.5 text-xs font-medium" />}
            </p>
          </div>
        ))}
      </div>
    </div>
  );
}

/** What the pool holds: both amounts, and one bar split by their value. */
function Balances({ pool }: { pool: DexPool }) {
  const base = pool.reserveBase * pool.base.priceUsd;
  const quote = pool.reserveQuote * pool.quote.priceUsd;
  const share = Math.round((base / (base + quote)) * 100);
  return (
    <div className={CARD}>
      <CardTitle title="Pool balances" />
      <div className="flex items-center justify-between gap-3 text-sm">
        <div className="flex min-w-0 items-center gap-x-2">
          <TokenLogo t={pool.base} size="h-6 w-6" />
          <span className="truncate font-semibold text-white">{amountText(pool.reserveBase, pool.base)} {pool.base.symbol}</span>
        </div>
        <div className="flex min-w-0 items-center gap-x-2">
          <span className="truncate font-semibold text-white">{amountText(pool.reserveQuote, pool.quote)} {pool.quote.symbol}</span>
          <TokenLogo t={pool.quote} size="h-6 w-6" />
        </div>
      </div>
      <div className="flex h-2 w-full gap-x-1">
        <div className="h-full rounded-full bg-[#2160D5]" style={{ width: `${share}%` }} />
        <div className="h-full flex-1 rounded-full bg-white/25" />
      </div>
      <div className="flex items-center justify-between text-xs text-secondary">
        <span>{share}% · {fmt.usd(base)}</span>
        <span>{fmt.usd(quote)} · {100 - share}%</span>
      </div>
    </div>
  );
}

/** The pool's two tokens: price, 24 h change and ledger. */
function Tokens({ pool }: { pool: DexPool }) {
  return (
    <div className={CARD}>
      <CardTitle title="Tokens" />
      {[pool.base, pool.quote].map((t) => (
        <div key={t.ledger} className="flex items-center justify-between gap-3">
          <div className="flex min-w-0 items-center gap-x-3">
            <TokenLogo t={t} size="h-8 w-8" />
            <div className="min-w-0">
              <p className="truncate text-sm font-semibold text-white">{t.symbol}</p>
              <p className="truncate font-mono text-xs text-secondary">{t.ledger}</p>
            </div>
          </div>
          <div className="shrink-0 text-right">
            <p className="text-sm font-semibold text-white">${priceText(t.priceUsd)}</p>
            <Change v={t.change24h} className="text-xs font-medium" />
          </div>
        </div>
      ))}
    </div>
  );
}

/** One of your positions, a row of the card: its number, in range or not, its value, its amounts, its price range (in
 *  the page's price direction) and the fees it holds. */
function PositionRow({ p, flipped, onClick }: { p: DexPosition; flipped: boolean; onClick?: () => void }) {
  const [a, b] = flipped ? [p.pool.quote, p.pool.base] : [p.pool.base, p.pool.quote];
  const [lo, hi] = flipped ? [1 / p.upper, 1 / p.lower] : [p.lower, p.upper];
  return (
    <button type="button" onClick={onClick} className="-mx-3 flex flex-col gap-y-1.5 rounded-xl px-3 py-2.5 text-left transition-colors duration-100 hover:bg-white/[0.04]">
      <span className="flex w-full items-center justify-between gap-2">
        <span className="flex items-center gap-x-2">
          <span className="font-semibold text-white">#{p.id}</span>
          <RangeBadge inRange={inRange(p)} />
        </span>
        <span className="font-semibold text-white">{positionWorth(p, { compact: true })}</span>
      </span>
      <span className="text-xs text-secondary">{amountText(p.amountBase, p.pool.base)} {p.pool.base.symbol} · {amountText(p.amountQuote, p.pool.quote)} {p.pool.quote.symbol}</span>
      <span className="flex w-full items-center justify-between gap-2 text-xs">
        <span className="text-secondary">{p.fullRange ? 'Full range' : `${priceText(lo)} to ${priceText(hi)} ${b.symbol} per ${a.symbol}`}</span>
        <span className="shrink-0 font-medium text-success">{feesWorth(p, { compact: true })} fees</span>
      </span>
    </button>
  );
}

function YourPositions({ mine, flipped, className, onPosition }: { mine: DexPosition[]; flipped: boolean; className?: string; onPosition?: (p: DexPosition) => void }) {
  return (
    <div className={cn(CARD, className)}>
      <CardTitle title="Your positions" right={String(mine.length)} />
      {mine.length ? (
        <div className="flex flex-col divide-y divide-line">{mine.map((p) => <PositionRow key={p.id} p={p} flipped={flipped} onClick={onPosition ? () => onPosition(p) : undefined} />)}</div>
      ) : (
        <p className="text-sm text-secondary">No position in this pool yet</p>
      )}
    </div>
  );
}

/** The header row: Back, the pool, its price (a click turns it around); Swap and Add liquidity at right. `onSwap` null:
 *  no Swap button (the prototype shows it only where a swap can open). */
function Header({ pool, flipped, onFlip, onBack, onSwap, onAdd }: { pool: DexPool; flipped: boolean; onFlip: () => void; onBack?: () => void; onSwap?: (() => void) | null; onAdd?: () => void }) {
  return (
    <div className="flex w-full flex-wrap items-center justify-between gap-x-6 gap-y-3">
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-3">
        <Back onClick={onBack} />
        <span className="h-6 w-px bg-line max-md:hidden" />
        <div className="flex items-center gap-x-3 max-md:w-full">
          <PairLogos a={pool.base} b={pool.quote} size="h-8 w-8 md:h-10 md:w-10" />
          <p className="whitespace-nowrap text-2xl font-semibold text-white md:text-3xl">{pool.base.symbol} / {pool.quote.symbol}</p>
          <FeeChip fee={pool.fee} />
        </div>
        <PricePill pool={pool} flipped={flipped} onFlip={onFlip} />
      </div>
      <div className="flex w-full items-center gap-3 md:w-auto">
        {onSwap !== null && (
          <button type="button" onClick={onSwap} className={cn(QUIET_MD, 'max-md:flex-1')}>
            <SwapIcon width={16} height={16} />
            Swap
          </button>
        )}
        <button type="button" onClick={onAdd} className={cn(BLUE, 'h-10 px-4 max-md:flex-1')}>
          <PlusIcon width={16} height={16} />
          Add liquidity
        </button>
      </div>
    </div>
  );
}

/** The pool page's content (no shell, no box), for the prototype's panel: `mine` your positions in it, `activity` its
 *  transactions (newest first). The handlers: Back, Swap (null: no Swap button), Add liquidity, a position row. */
export function PoolBody({ pool, mine, activity, still, onBack, onSwap, onAdd, onPosition }: {
  pool: DexPool;
  mine: DexPosition[];
  activity: PoolActivity[];
  /** Transactions that go nowhere (no pointer, no hover). */
  still?: boolean;
  onBack?: () => void;
  onSwap?: (() => void) | null;
  onAdd?: () => void;
  onPosition?: (p: DexPosition) => void;
}) {
  const [flipped, setFlipped] = React.useState(false);
  return (
    <>
      <Header pool={pool} flipped={flipped} onFlip={() => setFlipped((f) => !f)} onBack={onBack} onSwap={onSwap} onAdd={onAdd} />
      <div className="flex w-full flex-col gap-4 lg:grid lg:grid-cols-[minmax(0,1fr)_400px] lg:grid-rows-[auto_1fr]">
        <PoolChartC pool={pool} flipped={flipped} className="lg:col-start-1 lg:row-start-1" />
        <div className="flex min-w-0 flex-col gap-4 lg:col-start-2 lg:row-span-2 lg:row-start-1">
          <Stats pool={pool} />
          <Balances pool={pool} />
          <Tokens pool={pool} />
          <YourPositions mine={mine} flipped={flipped} className="lg:flex-1" onPosition={onPosition} />
        </div>
        <section className="flex min-w-0 flex-col overflow-hidden rounded-3xl border border-line bg-input-fields lg:col-start-1 lg:row-start-2">
          <CardTitle title="Transactions" className="px-5 pb-3 pt-5 md:px-6 md:pt-6" />
          {activity.length ? (
            <div className="max-lg:px-5 max-lg:pb-5 lg:border-t lg:border-line">
              <TxRows rows={activity} phone="rows" still={still} />
            </div>
          ) : (
            <p className="px-5 pb-5 text-sm text-secondary md:px-6 md:pb-6">No transactions yet</p>
          )}
        </section>
      </div>
    </>
  );
}
