'use client';
// DEX samples, liquidity area: the price range chart. The pool's liquidity as bars over price (blue inside the range), a
// dashed line at the price now, the range shaded between two handles that drag (each snaps to the tier). The charts' blue
// (#2160D5, SharePriceChart and VolumeChart) and their 12 px axis; no liquidity numbers, only its shape.
import * as React from 'react';
import { cn } from '@/lib/cn';
import { fmt, type LiquidityBar } from '../data';

/** Round prices for the axis, about `count` of them, inside the chart's edges. */
function axisTicks(d0: number, d1: number, count: number): number[] {
  const rough = (d1 - d0) / count;
  const mag = 10 ** Math.floor(Math.log10(rough));
  const n = rough / mag;
  const step = (n < 1.5 ? 1 : n < 3 ? 2 : n < 4 ? 2.5 : n < 7 ? 5 : 10) * mag;
  const out: number[] = [];
  for (let v = Math.ceil(d0 / step) * step; v <= d1; v += step) {
    const f = (v - d0) / (d1 - d0);
    if (f > 0.05 && f < 0.95) out.push(Number(v.toPrecision(12)));
  }
  return out;
}

function Handle({ at, label, onPointerDown }: { at: number; label: string; onPointerDown?: (e: React.PointerEvent<HTMLDivElement>) => void }) {
  return (
    <div
      role="slider"
      aria-label={label}
      aria-valuenow={at}
      onPointerDown={onPointerDown}
      className={cn('absolute inset-y-0 z-10 flex w-5 -translate-x-1/2 touch-none items-center justify-center', onPointerDown && 'cursor-ew-resize')}
      style={{ left: `${at}%` }}
    >
      <span className="absolute inset-y-0 left-1/2 w-0.5 -translate-x-1/2 bg-[#2160D5]" />
      <span className="relative flex h-8 w-3.5 items-center justify-center gap-[3px] rounded-full bg-[#2160D5] ring-2 ring-[#18181a]">
        <span className="h-3 w-px bg-white/80" />
        <span className="h-3 w-px bg-white/80" />
      </span>
    </div>
  );
}

export function RangeChart({ bars, price, lower, upper, domain, className, grow, onBound, empty, priceTag }: {
  bars: LiquidityBar[];
  price: number | null;
  lower: number;
  upper: number;
  /** The price span drawn, left to right. */
  domain: [number, number];
  /** The plot's height (a Tailwind h-* class). */
  className: string;
  /** The chart fills its parent's height (the plot takes what the axis leaves). */
  grow?: boolean;
  /** A handle dragged to a price. */
  onBound?: (which: 'lower' | 'upper', price: number) => void;
  /** Shown in the plot when the pool has no liquidity yet. */
  empty?: React.ReactNode;
  /** The price now, written at the top of its line. */
  priceTag?: boolean;
}) {
  const [d0, d1] = domain;
  const x = (p: number) => Math.min(100, Math.max(0, ((p - d0) / (d1 - d0)) * 100));
  const full = lower === 0 && upper === Infinity;
  const l = x(lower);
  const u = x(upper);
  const area = React.useRef<HTMLDivElement>(null);
  const ticks = React.useMemo(() => axisTicks(d0, d1, 5), [d0, d1]);

  const drag = (which: 'lower' | 'upper') => (e: React.PointerEvent<HTMLDivElement>) => {
    const el = area.current;
    if (!onBound || !el) return;
    e.preventDefault();
    const rect = el.getBoundingClientRect();
    const at = (cx: number) => d0 + Math.min(1, Math.max(0, (cx - rect.left) / rect.width)) * (d1 - d0);
    const move = (ev: PointerEvent) => onBound(which, at(ev.clientX));
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  return (
    <div className={cn('flex w-full flex-col gap-2', grow && 'flex-auto shrink-0')}>
      <div ref={area} className={cn('relative w-full select-none', className)}>
        {price !== null && <div className="absolute inset-y-0 bg-[#2160D5]/[0.12]" style={{ left: `${l}%`, width: `${u - l}%` }} />}
        {bars.map((b) => {
          const left = x(b.priceLow);
          const w = x(b.priceHigh) - left;
          const mid = (b.priceLow + b.priceHigh) / 2;
          const inside = mid >= lower && mid <= upper;
          // a fifth of each bar's slot is the gap, so bars stay bars in a narrow pool too
          return (
            <div
              key={b.priceLow}
              className={cn('absolute bottom-0 rounded-t-[3px]', inside ? 'bg-[#2160D5]' : 'bg-white/[0.14]')}
              style={{ left: `${left + w * 0.1}%`, width: `${w * 0.8}%`, height: `${b.liquidity * 84}%` }}
            />
          );
        })}
        <div className="absolute inset-x-0 bottom-0 h-px bg-white/10" />
        {bars.length === 0 && empty && (
          <div className="absolute inset-0 z-[5] flex items-center justify-center">
            <span className="rounded-full bg-[#1c1c1e] px-3 py-1 text-sm text-secondary ring-1 ring-line">{empty}</span>
          </div>
        )}
        {price !== null && (
          <div className="absolute inset-y-0 border-l border-dashed border-white/60" style={{ left: `${x(price)}%` }}>
            {priceTag && (
              <span className="absolute -top-0.5 left-0 -translate-x-1/2 whitespace-nowrap rounded-full bg-[#2a2a2d] px-2 py-0.5 text-xs font-medium text-white ring-1 ring-line">
                {fmt.price(price)}
              </span>
            )}
          </div>
        )}
        {price !== null && !full && (
          <>
            {lower > 0 && <Handle at={l} label="Min price" onPointerDown={onBound && drag('lower')} />}
            {upper !== Infinity && <Handle at={u} label="Max price" onPointerDown={onBound && drag('upper')} />}
          </>
        )}
      </div>
      <div className="relative h-4 w-full text-xs text-secondary">
        {ticks.map((t) => (
          <span key={t} className="absolute -translate-x-1/2 whitespace-nowrap" style={{ left: `${x(t)}%` }}>{fmt.tick(t)}</span>
        ))}
      </div>
    </div>
  );
}
