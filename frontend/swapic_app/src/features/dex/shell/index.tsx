'use client';
// The DEX screens' small shared parts: the pill switch, pair and token logos, the fee tier chip, the range badge.
import * as React from 'react';
import { motion } from 'motion/react';
import { Avatar } from '@/components/ui/avatar';
import { cn } from '@/lib/cn';
import { T, tw } from '@/lib/motion';
import { feeLabel } from '../data/pools';
import type { DexToken } from '../data/tokens';

/** A segmented control in the app's own pill look (History's Filters). `id` keeps each control's sliding pill apart. */
export function Segmented<V extends string>({ id, items, value, onChange, className, itemClassName }: {
  id: string;
  items: { value: V; label: React.ReactNode }[];
  value: V;
  onChange?: (v: V) => void;
  className?: string;
  /** Extra classes for each item (e.g. tighter padding on phones). */
  itemClassName?: string;
}) {
  return (
    <div className={cn('flex w-full max-w-fit items-center gap-1 rounded-full border border-line bg-[#141416] p-1', className)}>
      {items.map((it) => (
        <button
          key={it.value}
          type="button"
          onClick={() => onChange?.(it.value)}
          className={cn('relative flex h-8 items-center gap-x-1.5 rounded-full px-4 text-sm font-medium', tw.quick, tw.press, it.value === value ? 'text-white' : 'text-secondary hover:text-white', itemClassName)}
        >
          {it.value === value && <motion.span layoutId={`seg-${id}`} className="absolute inset-0 rounded-full bg-white/10" style={{ borderRadius: 9999 }} transition={T.big} />}
          <span className="relative whitespace-nowrap">{it.label}</span>
        </button>
      ))}
    </div>
  );
}

/** Two token logos, the second over the first's edge. */
export function PairLogos({ a, b, size = 'h-8 w-8' }: { a: DexToken; b: DexToken; size?: string }) {
  return (
    <div className="flex shrink-0 items-center">
      <Avatar src={a.logo} alt={a.symbol} className={cn(size, 'ring-2 ring-[#141416]')} />
      <Avatar src={b.logo} alt={b.symbol} className={cn(size, '-ml-2.5 ring-2 ring-[#141416]')} />
    </div>
  );
}

/** One token logo. */
export function TokenLogo({ t, size = 'h-8 w-8' }: { t: DexToken; size?: string }) {
  return <Avatar src={t.logo} alt={t.symbol} className={size} />;
}

/** The fee tier as a small chip: 0.3% */
export function FeeChip({ fee, className }: { fee: number; className?: string }) {
  return <span className={cn('inline-flex h-6 items-center rounded-full bg-white/[0.08] px-2 text-xs font-medium text-secondary', className)}>{feeLabel(fee)}</span>;
}

/** In range (green) or out of range (yellow), for a position. */
export function RangeBadge({ inRange, className }: { inRange: boolean; className?: string }) {
  return (
    <span className={cn('inline-flex h-6 items-center gap-x-1.5 rounded-full px-2.5 text-xs font-medium', inRange ? 'bg-success/10 text-success' : 'bg-warn/10 text-warn', className)}>
      <span className={cn('h-1.5 w-1.5 rounded-full', inRange ? 'bg-success' : 'bg-warn')} />
      {inRange ? 'In range' : 'Out of range'}
    </span>
  );
}
