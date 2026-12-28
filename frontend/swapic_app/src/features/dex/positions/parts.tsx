'use client';
// DEX samples, positions area: the small pieces the positions screens share, in the Pool page's own markup and classes
// (Tiles.tsx tiles, WithdrawPanel's percent chips, AmountCard's logo with its corner badge, Actions' buttons).
import * as React from 'react';
import { Minus, type LucideProps } from 'lucide-react';
import { Avatar } from '@/components/ui/avatar';
import { Card } from '@/components/ui/card';
import { QUIET } from '@/components/ui/styles';
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { BackIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { short } from '@/lib/copy/format';
import { tw } from '@/lib/motion';
import { SlidingPill } from '@/features/pool/components/parts';
import { fmt, type DexToken } from '@/features/dex/data';
import { useWallets } from '@/lib/wallets';
import { Segmented } from '@/features/dex/shell';
import { barSpots, ICP_BADGE, STABLE, type RangeView, type SendTo } from './fixtures';

/** lucide's Minus, drawn as the app's icons are (one stroke, sizes 16/20/24). */
export const MinusIcon = (props: LucideProps) => <Minus size={20} strokeWidth={1.75} aria-hidden {...props} />;

/** The Pool page's blue main button and the quiet one beside it (Actions.tsx), in a row of their own. */
export const BLUE = cn('flex h-12 cursor-pointer items-center justify-center gap-x-2 rounded-xl bg-primary-buttons text-sm font-medium text-white hover:opacity-85', tw.quick, tw.press);
export const QUIET_BTN = cn(QUIET, 'h-12 cursor-pointer text-sm');

export const statLabel = 'text-sm font-medium text-secondary';
export const heading = 'text-xl font-semibold text-white md:text-2xl';

/** A token logo with its corner badge (AmountCard's markup): ICP for a wallet on ICP, the Swapic mark for the DEX balance. */
export function Badged({ t, badge = ICP_BADGE, size = 'h-9 w-9 md:h-12 md:w-12', badgeSize = 'h-4 w-4 md:h-5 md:w-5' }: { t: DexToken; badge?: string; size?: string; badgeSize?: string }) {
  return (
    <div className="relative shrink-0">
      <Avatar src={t.logo} alt={t.symbol} className={size} />
      <Avatar src={badge} className={cn('absolute -bottom-1 -right-1 ring-2 ring-[#18181a]', badgeSize, badge === SWAPIC_LOGO && 'bg-black p-0.5')} />
    </div>
  );
}

/** The position's number as a chip beside the fee chip: #12 */
export const NumberChip = ({ id, className }: { id: number; className?: string }) => (
  <span className={cn('inline-flex h-6 items-center rounded-full bg-white/[0.08] px-2 text-xs font-medium text-secondary', className)}>#{id}</span>
);

/** Back, as the panels' header draws it (BoxHeader). */
export const BackLink = ({ onClick }: { onClick?: () => void }) => (
  <button type="button" onClick={onClick} className="flex w-fit items-center gap-x-1 text-sm font-medium text-secondary transition-colors hover:text-white">
    <BackIcon width={20} height={20} />
    Back
  </button>
);

// ---------------------------------------------------------------- tiles

// Tiles.tsx, class for class
const tile = 'flex min-w-0 flex-1 flex-col justify-between gap-y-1 rounded-3xl border border-line bg-input-fields p-4 text-white md:min-h-24 md:p-5';
const tileLabel = 'text-xs font-medium text-secondary md:text-sm';
const tileSub = 'text-xs text-secondary';

/** The pool page's tiles: label, number, a small line under it. `tone` colours the number. */
export function Tiles({ rows }: { rows: { label: string; value: string; sub?: string; tone?: string }[] }) {
  return (
    <div className="grid w-full grid-cols-2 gap-3 [&>*:last-child:nth-child(odd)]:col-span-2 md:flex">
      {rows.map((r) => (
        <div key={r.label} className={tile}>
          <p className={tileLabel}>{r.label}</p>
          <p className={cn('font-semibold md:text-xl', r.tone)}>{r.value}</p>
          {r.sub && <p className={tileSub}>{r.sub}</p>}
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- range

/** The range on a small bar: the range in blue (grey when the price left it), the price now as a white tick (yellow out of
 *  range). `lg`: a thicker bar for a card of its own; `legend`: Min, Current and Max under it, each where it sits. */
export function RangeBar({ r, className, size = 'sm', legend }: { r: RangeView; className?: string; size?: 'sm' | 'lg'; legend?: boolean }) {
  const s = barSpots(r);
  const lg = size === 'lg';
  return (
    <div className={cn('w-full', className)}>
      <div className={cn('relative w-full', lg ? 'h-5' : 'h-3.5')}>
        <div className={cn('absolute inset-x-0 top-1/2 -translate-y-1/2 rounded-full bg-white/10', lg ? 'h-2' : 'h-1.5')} />
        <div className={cn('absolute top-1/2 -translate-y-1/2 rounded-full', lg ? 'h-2' : 'h-1.5', r.inRange ? 'bg-[#2160D5]' : 'bg-white/25')} style={{ left: `${s.left}%`, width: `${s.right - s.left}%` }} />
        <div className={cn('absolute top-0 w-[3px] -translate-x-1/2 rounded-full ring-2 ring-[#18181a]', lg ? 'h-5' : 'h-3.5', r.inRange ? 'bg-white' : 'bg-warn')} style={{ left: `${s.now}%` }} />
      </div>
      {legend && (
        <div className="relative mt-2 h-4 text-xs text-secondary">
          {!r.full && <span className="absolute -translate-x-1/2 whitespace-nowrap" style={{ left: `${s.left}%` }}>Min</span>}
          <span className="absolute -translate-x-1/2 whitespace-nowrap font-medium text-white" style={{ left: `${s.now}%` }}>Current</span>
          {!r.full && <span className="absolute -translate-x-1/2 whitespace-nowrap" style={{ left: `${s.right}%` }}>Max</span>}
        </div>
      )}
    </div>
  );
}

/** Min and max over the bar: Min 4.6 · ckUSDC per ICP · Max 6.1 */
export function RangeLine({ r, unit }: { r: RangeView; unit: string }) {
  return (
    <div className="flex flex-col gap-y-2">
      <div className="flex items-center justify-between gap-3 text-xs text-secondary">
        <span className="whitespace-nowrap">Min <span className="font-medium text-white">{fmt.price(r.lower)}</span></span>
        <span className="truncate text-faint">{unit}</span>
        <span className="whitespace-nowrap">Max <span className="font-medium text-white">{fmt.price(r.upper)}</span></span>
      </div>
      <RangeBar r={r} />
    </div>
  );
}

// ---------------------------------------------------------------- share to remove

const PCTS = [25, 50, 75, 100] as const;

/** WithdrawPanel's percent chips (25%, 50%, 75%, Max), the light pill sliding to the one picked. */
export function PctChips({ id, value, onPick }: { id: string; value: number; onPick: (p: number) => void }) {
  return (
    <div className="mt-3 flex items-center gap-2.5">
      {PCTS.map((p) => {
        const on = value === p;
        return (
          <button
            key={p}
            type="button"
            onClick={() => onPick(p)}
            className={cn(
              'relative flex h-8 flex-1 cursor-pointer items-center justify-center rounded-full text-xs',
              tw.quick,
              tw.press,
              on ? 'font-medium text-white' : 'bg-white/[0.06] text-secondary hover:bg-white/10',
            )}
          >
            {on && <SlidingPill id={`pct-${id}`} />}
            <span className="relative">{p === 100 ? 'Max' : `${p}%`}</span>
          </button>
        );
      })}
    </div>
  );
}

/** The share as a slider: the track, the part taken in blue, a white knob; the native range input on top takes the drag. */
export function ShareSlider({ value, onChange }: { value: number; onChange: (v: number) => void }) {
  return (
    <div className="relative h-5 w-full">
      <div className="absolute inset-x-0 top-1/2 h-1.5 -translate-y-1/2 rounded-full bg-white/10" />
      <div className="absolute left-0 top-1/2 h-1.5 -translate-y-1/2 rounded-full bg-[#2160D5]" style={{ width: `${value}%` }} />
      <div className="absolute top-1/2 h-4 w-4 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white ring-4 ring-[#2160D5]/30" style={{ left: `${value}%` }} />
      <input
        type="range"
        min={1}
        max={100}
        step={1}
        value={value}
        aria-label="Amount to remove"
        onChange={(e) => onChange(Number(e.target.value))}
        className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
      />
    </div>
  );
}

// ---------------------------------------------------------------- where tokens go

const SEND_TO: { value: SendTo; label: string }[] = [
  { value: 'wallet', label: 'Wallet' },
  { value: 'dex', label: 'DEX balance' },
];

/** Where it lands, as a row: the label, the switch, then which account. */
export function SendToSwitch({ id, value, onChange }: { id: string; value: SendTo; onChange: (v: SendTo) => void }) {
  return <Segmented id={`send-${id}`} items={SEND_TO} value={value} onChange={onChange} />;
}

/** The account it lands in: your ICP wallet (shortened) or your DEX balance. */
export function SendToLine({ to }: { to: SendTo }) {
  const principal = useWallets((s) => s.icp?.principal ?? '');
  return to === 'wallet' ? (
    <span className="flex min-w-0 items-center gap-x-2">
      <Avatar src={ICP_BADGE} className="h-5 w-5" />
      <span className="text-white">Your ICP wallet</span>
      <span className="truncate font-mono font-normal text-secondary">{short(principal)}</span>
    </span>
  ) : (
    <span className="flex min-w-0 items-center gap-x-2">
      <Avatar src={SWAPIC_LOGO} className="h-5 w-5 bg-black p-0.5" />
      <span className="text-white">Your DEX balance</span>
    </span>
  );
}

// ---------------------------------------------------------------- token rows

/** One token in a list (Activity's row look): logo, amount with its symbol, a small line; the right side as given. */
export function TokenRow({ t, title, sub, right, rightSub, badge, tone }: { t: DexToken; title: string; sub?: string; right?: React.ReactNode; rightSub?: string; badge?: string; tone?: string }) {
  return (
    <div className="flex items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-x-3">
        {badge ? <Badged t={t} badge={badge} size="h-9 w-9" badgeSize="h-4 w-4" /> : <Avatar src={t.logo} alt={t.symbol} className="h-9 w-9" />}
        <div className="min-w-0">
          <p className="truncate text-sm font-semibold text-white">{title}</p>
          {sub && <p className="truncate text-xs text-secondary">{sub}</p>}
        </div>
      </div>
      {right !== undefined && (
        <div className="shrink-0 text-right">
          <p className={cn('text-sm font-semibold', tone ?? 'text-white')}>{right}</p>
          {rightSub && <p className="text-xs text-secondary">{rightSub}</p>}
        </div>
      )}
    </div>
  );
}

/** Two tokens' parts of a value as one thin bar. */
export function SplitBar({ a, className }: { a: number; className?: string }) {
  return (
    <div className={cn('flex h-1.5 w-full gap-x-1', className)}>
      {a > 0 && <div className="h-full rounded-full bg-[#2160D5]" style={{ width: `${a}%` }} />}
      {a < 100 && <div className="h-full flex-1 rounded-full bg-white/25" />}
    </div>
  );
}

// ---------------------------------------------------------------- token and amount

/** TokenCard's markup for a DEX token: the label, the logo with its badge, the symbol and a small line. */
export function TokenPick({ label, t, badge, sub }: { label: string; t: DexToken; badge: string; sub: string }) {
  return (
    <Card className={cn('max-h-min cursor-pointer flex-col items-start justify-center gap-2 p-4 py-5 hover:border-line-strong md:max-h-min md:p-5 md:py-5', tw.pressRow)}>
      <p className="text-xs font-medium text-secondary md:text-sm">{label}</p>
      <div className="flex min-w-0 items-center gap-3 md:gap-4">
        <Badged t={t} badge={badge} />
        <div className="min-w-0">
          <p className="text-base leading-6 md:text-2xl md:leading-8">{t.symbol}</p>
          <p className="text-xs font-normal leading-4 text-secondary md:text-sm">{sub}</p>
        </div>
      </div>
    </Card>
  );
}

/** The amount typed as a number (0 when empty). */
export const typed = (text: string) => (Number.isFinite(Number(text)) ? Number(text) : 0);
/** An amount as an input's text, no grouping: 25.4099 (stable coins to the cent: 480.10) */
export const inputText = (v: number, t: DexToken) => (STABLE.has(t.symbol) ? v.toFixed(2) : String(Number(v.toFixed(Math.min(t.decimals, 8)))));
