'use client';
// DEX samples, explore area: the small parts its boards share, in the live app's own markup: the Pool page's tiles, chart
// pills, section titles and buttons (pool/components), the Scanner's table and search field (scanner/).
import * as React from 'react';
import { motion } from 'motion/react';
import { Search } from 'lucide-react';
import { ArrowDownIcon, BackIcon, SwapIcon } from '@/components/icons';
import { FIELD, QUIET } from '@/components/ui/styles';
import { cn } from '@/lib/cn';
import { T, tw } from '@/lib/motion';
import { fmt, type DexPool } from '../data';
import { FeeChip, PairLogos } from '../shell';
import { priceText } from './fixtures';

// ---------------------------------------------------------------- buttons

/** The Pool page's blue main button (pool/components/Actions.tsx), without its height and width. */
export const BLUE = cn('flex cursor-pointer items-center justify-center gap-x-2 whitespace-nowrap rounded-xl bg-primary-buttons text-sm font-medium text-white hover:opacity-85', tw.quick, tw.press);
/** The quiet button beside it. */
export const QUIET_BUTTON = cn(QUIET, 'cursor-pointer whitespace-nowrap text-sm');

/** Back, in the live BoxHeader's look. */
export function Back({ onClick }: { onClick?: () => void }) {
  return (
    <button type="button" onClick={onClick} className={cn('flex w-fit items-center gap-x-1 text-sm font-medium text-secondary hover:text-white', tw.quick, tw.press)}>
      <BackIcon width={20} height={20} />
      Back
    </button>
  );
}

// ---------------------------------------------------------------- titles

/** The Pool page's section title (Your stake, How it works, Activity). */
export const SECTION_TITLE = 'text-xl font-semibold text-white md:text-2xl';
/** The Pool page's stats card (design stat-card). */
export { statCard as STAT_CARD } from '@/components/design/stat-card';

/** A pool's title, in the Pool page's title look: both logos, the pair, its fee tier. */
export function PoolTitle({ pool }: { pool: DexPool }) {
  return (
    <div className="flex items-center gap-x-3 whitespace-nowrap text-2xl font-semibold text-white md:text-3xl">
      <PairLogos a={pool.base} b={pool.quote} size="h-8 w-8 md:h-12 md:w-12" />
      {pool.base.symbol} / {pool.quote.symbol}
      <FeeChip fee={pool.fee} />
    </div>
  );
}

/** "1 ICP = 5.20 ckUSDC": a quiet pill; a click turns the price around. */
export function PricePill({ pool, flipped, onFlip }: { pool: DexPool; flipped: boolean; onFlip: () => void }) {
  const [a, b, p] = flipped ? [pool.quote, pool.base, 1 / pool.price] : [pool.base, pool.quote, pool.price];
  return (
    <button
      type="button"
      onClick={onFlip}
      aria-label="Flip the price"
      className={cn('flex h-8 w-fit items-center gap-x-2 whitespace-nowrap rounded-full bg-white/[0.06] pl-3 pr-2 text-sm font-medium text-white hover:bg-white/10', tw.quick, tw.press)}
    >
      1 {a.symbol} = {priceText(p)} {b.symbol}
      <SwapIcon width={16} height={16} className="text-secondary" />
    </button>
  );
}

/** A change in percent: green up, red down, grey flat. */
export function Change({ v, className }: { v: number; className?: string }) {
  return <span className={cn(v > 0.005 ? 'text-success' : v < -0.005 ? 'text-fail' : 'text-secondary', className)}>{fmt.pct(v, true)}</span>;
}

// ---------------------------------------------------------------- tiles

// pool/components/Tiles.tsx, class for class
const TILE = 'flex min-w-0 flex-1 flex-col justify-between gap-y-1 rounded-3xl border border-line bg-input-fields p-4 text-white md:min-h-24 md:p-5 md:short:min-h-0 md:short:py-4 md:tiny:py-3';
const TILE_LABEL = 'text-xs font-medium text-secondary md:text-sm';
const TILE_SUB = 'text-xs text-secondary md:tiny:hidden';

export interface TileData { label: string; value: string; sub?: React.ReactNode }

/** The Pool page's tiles: two by two on phones (an odd last one spans both), one row from md. */
export function Tiles({ tiles }: { tiles: TileData[] }) {
  return (
    <div className="grid w-full grid-cols-2 gap-3 [&>*:last-child:nth-child(odd)]:col-span-2 md:flex">
      {tiles.map((t) => (
        <div key={t.label} className={TILE}>
          <p className={TILE_LABEL}>{t.label}</p>
          <p className="font-semibold md:text-xl">{t.value}</p>
          {t.sub && <p className={TILE_SUB}>{t.sub}</p>}
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- chart pills

/** The live chart's active pill (pool/components/parts.tsx SlidingPill, copied: that file imports the swap quote modules). */
function SlidingPill({ id }: { id: string }) {
  return <motion.span layoutId={id} className="absolute inset-0 rounded-full bg-white/[0.14]" style={{ borderRadius: 9999 }} transition={T.big} />;
}

/** The live chart's timeframe pills (PoolChart): round, the one picked white on a pill that slides; words get side room. */
export function Pills<V extends string>({ id, items, value, onChange, className }: { id: string; items: { value: V; label: string }[]; value: V; onChange: (v: V) => void; className?: string }) {
  return (
    <div className={cn('flex items-center gap-2 md:gap-2.5', className)}>
      {items.map((it) => (
        <button
          key={it.value}
          type="button"
          onClick={() => onChange(it.value)}
          className={cn(
            'relative flex h-8 min-w-8 cursor-pointer items-center justify-center rounded-full text-center text-xs',
            it.label.length > 2 ? cn('px-2.5 md:px-3', tw.press) : tw.pressIcon,
            tw.quick,
            it.value === value ? 'font-medium text-white' : 'bg-white/[0.06] text-secondary hover:bg-white/10',
          )}
        >
          {it.value === value && <SlidingPill id={id} />}
          <span className="relative">{it.label}</span>
        </button>
      ))}
    </div>
  );
}

/** The chart headline (PoolChart): the big number, its words, an optional change. */
export function Headline({ value, words, change, className }: { value: string; words: string; change?: React.ReactNode; className?: string }) {
  return (
    <p className={cn('text-2xl font-semibold text-white md:text-3xl', className)}>
      {value}
      <span className="ml-2 text-sm font-medium text-secondary">{words}</span>
      {change && <span className="ml-2 text-sm font-medium">{change}</span>}
    </p>
  );
}

// ---------------------------------------------------------------- lists

/** The Scanner's search field (scanner/SearchBox.tsx look). */
export function SearchField({ value, onChange, placeholder, className }: { value: string; onChange: (v: string) => void; placeholder: string; className?: string }) {
  return (
    <div className={cn('flex min-h-10 w-full items-center gap-1.5 px-3 py-1', FIELD, className)}>
      <Search size={16} strokeWidth={1.75} aria-hidden className="shrink-0 text-secondary" />
      <input
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="h-7 min-w-0 flex-1 border-none bg-transparent text-sm text-white outline-none ring-0 placeholder:text-faint"
      />
    </div>
  );
}

/** The Scanner's table (scanner/Results.tsx): its box, header cells and rows. */
export const TABLE_BOX = 'w-full overflow-hidden rounded-3xl border border-line bg-input-fields';
export const TH = 'h-11 border-b border-b-line text-xs font-medium text-secondary';
export const TR = 'h-14 cursor-pointer border-b border-b-line text-center text-sm text-white transition-colors duration-100 last:border-b-0 hover:bg-white/[0.03]';
/** The Scanner's phone card (scanner/Results.tsx). */
export const LIST_CARD = 'flex cursor-pointer items-center justify-between gap-3 rounded-3xl border border-line bg-input-fields p-4 text-sm text-white transition-colors hover:border-line-strong';

export type SortDir = 'asc' | 'desc';
export interface Sort<K extends string> { key: K; dir: SortDir }

/** A header cell that sorts: a click sorts by it (high to low first), a second click turns the order around. */
export function SortTh<K extends string>({ k, sort, onSort, children, className }: { k: K; sort: Sort<K>; onSort: (s: Sort<K>) => void; children: React.ReactNode; className?: string }) {
  const on = sort.key === k;
  return (
    <th className={cn(TH, className)}>
      <button
        type="button"
        onClick={() => onSort({ key: k, dir: on && sort.dir === 'desc' ? 'asc' : 'desc' })}
        className={cn('inline-flex items-center gap-x-1 whitespace-nowrap', tw.quick, on ? 'text-white' : 'hover:text-white')}
      >
        {children}
        {on && <ArrowDownIcon width={16} height={16} className={cn(tw.quick, sort.dir === 'asc' && 'rotate-180')} />}
      </button>
    </th>
  );
}

/** Rows sorted by a number the key picks. */
export function sortBy<R, K extends string>(rows: R[], sort: Sort<K>, value: (r: R, k: K) => number): R[] {
  const sign = sort.dir === 'desc' ? -1 : 1;
  return [...rows].sort((a, b) => sign * (value(a, sort.key) - value(b, sort.key)));
}

/** Pools that match a search: either symbol, or the pair as written ("icp/ckusdc", "icp ckusdc"). */
export function matchPool(p: DexPool, q: string): boolean {
  const s = q.trim().toLowerCase();
  if (!s) return true;
  const words = s.split(/[\s/]+/).filter(Boolean);
  const names = [p.base.symbol, p.quote.symbol, p.base.name, p.quote.name].map((n) => n.toLowerCase());
  return words.every((w) => names.some((n) => n.includes(w)));
}

/** The pool cell: both logos, the pair, its fee tier. */
export function PoolCell({ pool, size = 'h-7 w-7', fee = true }: { pool: DexPool; size?: string; fee?: boolean }) {
  return (
    <div className="flex min-w-0 items-center gap-x-2.5">
      <PairLogos a={pool.base} b={pool.quote} size={size} />
      <p className="ml-1 truncate font-semibold">{pool.base.symbol} / {pool.quote.symbol}</p>
      {fee && <FeeChip fee={pool.fee} className="shrink-0" />}
    </div>
  );
}
