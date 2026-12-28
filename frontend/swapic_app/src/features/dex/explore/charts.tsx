'use client';
// DEX samples, explore area: the charts, in the live charts' look. TimeChart is SharePriceChart (the pool page's line: the
// grid, the right hand axis, the 3 px blue line, the hover dot) on a time axis, or the same as an area; BarsChart is
// volume-chart.tsx (rounded blue bars, the soft blue cursor); DepthChart draws a pool's liquidity around its price;
// Sparkline is a 7 day price line for a table cell. The charts draw numbers; hovering hands the point's index to the
// caller, whose headline shows it (the live pattern), so no tooltip box is drawn.
import * as React from 'react';
import { Area, AreaChart, Bar, BarChart, CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import type { MouseHandlerDataParam } from 'recharts';
import { motion } from 'motion/react';
import { T } from '@/lib/motion';
import type { LiquidityBar } from '../data';
import type { Point } from './fixtures';

const BLUE = '#2160D5';
const AXIS = { tickLine: false, axisLine: false, fontSize: 12 } as const;
const none = () => null;
type Height = number | `${number}%`;

/** The hovered point's index, or null. */
const indexOf = (s: MouseHandlerDataParam): number | null => {
  const i = s.activeTooltipIndex;
  return i === undefined || i === null || i === '' ? null : Number(i);
};

// SharePriceChart's hover dot: the live dot (blue with a white edge) and a soft halo; it fades in, then glides.
function HoverDot({ cx = 0, cy = 0 }: { cx?: number; cy?: number }) {
  return (
    <motion.g initial={{ x: cx, y: cy, opacity: 0, scale: 0.6 }} animate={{ x: cx, y: cy, opacity: 1, scale: 1 }} transition={T.hover}>
      <circle r={9} fill={BLUE} opacity={0.25} />
      <circle r={4.5} fill={BLUE} stroke="#fff" strokeWidth={2} />
    </motion.g>
  );
}
const dot = (props: { cx?: number; cy?: number }) => <HoverDot cx={props.cx} cy={props.cy} />;

/** A chart with nothing to draw yet (a new pool, a quiet day, the quoter not answering): its own box and size, saying so. */
function NoData({ height }: { height: Height }) {
  return <div style={{ height }} className="flex w-full items-center justify-center text-sm text-secondary">No data yet</div>;
}

/** A domain with room above and below (the live pad), never flat: at least 1% of the value. */
function padded(values: number[], room = 0.12): [number, number] {
  const lo = Math.min(...values);
  const hi = Math.max(...values);
  const span = Math.max(hi - lo, ((lo + hi) / 2) * 0.01);
  return [lo - span * room, hi + span * room];
}

/** Round axis steps (1, 2, 2.5, 5 times a power of ten) covering lo..hi in about `count` steps. */
function stepTicks(lo: number, hi: number, count: number): number[] {
  const raw = (hi - lo) / count;
  const p = 10 ** Math.floor(Math.log10(raw));
  const f = raw / p;
  const step = (f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10) * p;
  const out: number[] = [];
  for (let v = Math.floor(lo / step) * step; v < hi + step * 0.999; v += step) out.push(Number(v.toPrecision(12)));
  return out;
}

/** Round axis labels: of the round step sets that cover lo..hi, the tightest one with at most `most` labels. */
function niceTicks(lo: number, hi: number, most: number): number[] {
  // nothing to span (a day with no volume): one step above the floor
  if (!(hi > lo)) hi = lo + (Math.abs(lo) || 1);
  let best: number[] | null = null;
  for (let count = 3; count <= 6; count++) {
    const t = stepTicks(lo, hi, count);
    if (t.length > most) continue;
    const span = t[t.length - 1]! - t[0]!;
    const bestSpan = best ? best[best.length - 1]! - best[0]! : Infinity;
    // the tightest; of two as tight, the one nearer five labels
    if (span < bestSpan || (span === bestSpan && best && Math.abs(t.length - 5) < Math.abs(best.length - 5))) best = t;
  }
  return best ?? stepTicks(lo, hi, 3);
}

/** About how much room an axis word needs at 12 px, with a gap to the next. */
const labelRoom = (words: string[]) => Math.max(0, ...words.map((w) => w.length)) * 6.5 + 12;

/** Every k-th tick counted back from the last (the newest stays named), k the smallest that keeps the words apart:
 * `gap` is the room between two ticks in pixels (0 before the chart is measured: then all stay). */
function thin<V>(ticks: V[], gap: number, room: number): V[] {
  if (!(gap > 0)) return ticks;
  const k = Math.max(1, Math.ceil(room / gap));
  return ticks.filter((_, i) => (ticks.length - 1 - i) % k === 0);
}

// SharePriceChart's soft blue under the line (its ResponsiveContainer's before: layer)
const UNDER_LINE = 'relative isolate before:absolute before:bottom-[36px] before:left-1.5 before:h-1/2 before:w-[calc(100%-72px)] before:bg-gradient-to-t before:from-[#11326f41] before:to-[#205fd500]';

export interface TimeChartProps {
  data: Point[];
  height?: Height;
  /** Where the time axis writes its words. */
  ticks: number[];
  xLabel: (t: number) => string;
  yLabel: (v: number) => string;
  onHover: (i: number | null) => void;
  /** The line (the pool page's look), or an area. */
  area?: boolean;
  /** The y axis from 0 (amounts), or fitted to the line (prices). */
  fromZero?: boolean;
  /** The right hand axis's width. */
  yWidth?: number;
}

/** A line (or area) over time, in SharePriceChart's look. */
export function TimeChart({ data, height = 300, ticks: all, xLabel, yLabel, onHover, area, fromZero, yWidth = 76 }: TimeChartProps) {
  const id = 'area' + React.useId().replace(/[^a-zA-Z0-9]/g, '');
  const [width, setWidth] = React.useState(0);
  if (data.length < 2) return <NoData height={height} />;
  const span = data[data.length - 1]!.t - data[0]!.t;
  const step = all.length > 1 ? all[all.length - 1]! - all[all.length - 2]! : 0;
  const ticks = thin(all, span > 0 ? (step / span) * (width - yWidth) : 0, labelRoom(all.map(xLabel)));
  const values = data.map((d) => d.value);
  const most = typeof height === 'number' && height < 250 ? 6 : 7;
  const [lo, hi] = padded(values, 0.04);
  const yTicks = niceTicks(fromZero ? 0 : lo, fromZero ? Math.max(...values) : hi, most);
  const domain: [number, number] = [yTicks[0]!, yTicks[yTicks.length - 1]!];
  const common = {
    data,
    margin: { top: 6, right: 0, bottom: 0, left: 0 },
    onMouseMove: (s: MouseHandlerDataParam) => onHover(indexOf(s)),
    onMouseLeave: () => onHover(null),
  };
  const axes = (
    <>
      <CartesianGrid vertical={!area} className="stroke-white/10" />
      <XAxis dataKey="t" type="number" scale="time" domain={['dataMin', 'dataMax']} ticks={ticks} tickFormatter={xLabel} {...AXIS} />
      <YAxis ticks={yTicks} orientation="right" strokeWidth={0} fontSize={12} domain={domain} tickFormatter={yLabel} width={yWidth} />
      <Tooltip content={none} cursor={{ stroke: BLUE, strokeWidth: 1 }} isAnimationActive={false} />
    </>
  );
  if (area) {
    return (
      <ResponsiveContainer height={height} width="100%" onResize={setWidth}>
        <AreaChart {...common}>
          <defs>
            <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={BLUE} stopOpacity={0.32} />
              <stop offset="100%" stopColor={BLUE} stopOpacity={0} />
            </linearGradient>
          </defs>
          {axes}
          <Area type="monotone" dataKey="value" stroke={BLUE} strokeWidth={2.5} fill={`url(#${id})`} activeDot={dot} isAnimationActive={false} />
        </AreaChart>
      </ResponsiveContainer>
    );
  }
  return (
    <ResponsiveContainer height={height} width="100%" className={UNDER_LINE} onResize={setWidth}>
      <LineChart {...common}>
        {axes}
        <Line type="monotone" dataKey="value" stroke={BLUE} strokeWidth={3} dot={false} activeDot={dot} isAnimationActive={false} />
      </LineChart>
    </ResponsiveContainer>
  );
}

export interface BarsChartProps {
  data: Point[];
  height?: Height;
  xLabel: (t: number) => string;
  yLabel: (v: number) => string;
  /** Every how many bars the axis writes a word, counted back from the last bar (today is always named). */
  every?: number;
  onHover: (i: number | null) => void;
  yWidth?: number;
}

/** Bars over time, in volume-chart.tsx's look. */
export function BarsChart({ data, height = 300, xLabel, yLabel, every = 1, onHover, yWidth = 64 }: BarsChartProps) {
  const [width, setWidth] = React.useState(0);
  // nothing above zero yet (a new DEX's first day): no bars to draw, and the axis would read $1, $1, $0
  if (!data.some((d) => d.value > 0)) return <NoData height={height} />;
  const all = data.filter((_, i) => (data.length - 1 - i) % every === 0).map((d) => d.t);
  const ticks = thin(all, width > 0 ? (every * (width - yWidth)) / data.length : 0, labelRoom(all.map(xLabel)));
  const yTicks = niceTicks(0, Math.max(...data.map((d) => d.value)), typeof height === 'number' && height < 250 ? 6 : 7);
  return (
    <ResponsiveContainer height={height} width="100%" onResize={setWidth}>
      <BarChart data={data} barGap={4} margin={{ top: 6, right: 0, bottom: 0, left: 0 }} onMouseMove={(s) => onHover(indexOf(s))} onMouseLeave={() => onHover(null)}>
        <CartesianGrid vertical={false} className="stroke-white/10" />
        <XAxis dataKey="t" ticks={ticks} interval={0} tickFormatter={xLabel} {...AXIS} />
        <YAxis orientation="right" strokeWidth={0} fontSize={12} ticks={yTicks} domain={[0, yTicks[yTicks.length - 1]!]} tickFormatter={yLabel} width={yWidth} />
        <Tooltip content={none} cursor={{ fill: 'rgb(33, 96, 213, 0.1)', radius: 16 }} isAnimationActive={false} />
        <Bar dataKey="value" fill={BLUE} radius={[16, 16, 0, 0]} maxBarSize={22} isAnimationActive={false} />
      </BarChart>
    </ResponsiveContainer>
  );
}

export interface DepthChartProps {
  bars: LiquidityBar[];
  /** The price now: the dashed line stands where it falls. */
  price: number;
  height?: Height;
  /** Axis words for a price (the line's own label too). */
  xLabel: (price: number) => string;
  onHover: (i: number | null) => void;
}

/** A pool's liquidity around its price: one bar per price band (heights only, never the raw amount), a line at the price. */
export function DepthChart({ bars, price, height = 300, xLabel, onHover }: DepthChartProps) {
  const [width, setWidth] = React.useState(0);
  if (!bars.length) return <NoData height={height} />;
  const data = bars.map((b, i) => ({ i, liquidity: b.liquidity, mid: (b.priceLow + b.priceHigh) / 2 }));
  // the band the price falls in (a price on an edge opens the next band): the line stands at that edge, or in its middle
  const found = bars.findIndex((b) => price < b.priceHigh - Math.abs(price) * 1e-9);
  const at = found < 0 ? bars.length - 1 : found;
  const band = bars[at]!;
  const frac = (price - band.priceLow) / (band.priceHigh - band.priceLow);
  const position = frac < 0.25 ? 'start' : frac > 0.75 ? 'end' : 'middle';
  // the axis names every 12th band counted out from the price's, but not the price's own (the line names it) nor one at
  // the very edge
  const words = data.map((d) => xLabel(d.mid));
  const k = 12 * Math.max(1, Math.ceil(labelRoom(words) / (width > 0 ? (12 * width) / data.length : Infinity)));
  const ticks = data.filter((d) => d.i !== at && (d.i - at) % k === 0 && d.i > 2 && d.i < data.length - 3).map((d) => d.i);
  return (
    <ResponsiveContainer height={height} width="100%" onResize={setWidth}>
      <BarChart data={data} barCategoryGap={1} margin={{ top: 24, right: 0, bottom: 0, left: 0 }} onMouseMove={(s) => onHover(indexOf(s))} onMouseLeave={() => onHover(null)}>
        <CartesianGrid vertical={false} className="stroke-white/10" />
        <XAxis dataKey="i" ticks={ticks} interval={0} tickFormatter={(i: number) => xLabel(data[i]?.mid ?? 0)} {...AXIS} />
        <YAxis hide domain={[0, 1]} />
        <Tooltip content={none} cursor={{ fill: 'rgb(33, 96, 213, 0.1)', radius: 4 }} isAnimationActive={false} />
        <Bar dataKey="liquidity" fill={BLUE} radius={[3, 3, 0, 0]} isAnimationActive={false} />
        <ReferenceLine x={at} position={position} stroke="#fff" strokeOpacity={0.7} strokeDasharray="4 4" label={{ value: xLabel(price), position: 'top', fill: '#fff', fontSize: 12 }} />
      </BarChart>
    </ResponsiveContainer>
  );
}

/** A small price line for a table cell: green when the week ended higher, red when lower. */
export function Sparkline({ data, width = 112, height = 36 }: { data: Point[]; width?: number; height?: number }) {
  // no week of prices yet: the cell keeps its size, empty
  if (data.length < 2) return <div style={{ width, height }} />;
  const first = data[0]!.value;
  const last = data[data.length - 1]!.value;
  const move = (last - first) / first;
  const color = move > 0.001 ? 'rgb(18, 183, 106)' : move < -0.001 ? 'rgb(255, 107, 107)' : 'rgb(152, 152, 152)';
  return (
    <LineChart width={width} height={height} data={data} margin={{ top: 3, right: 2, bottom: 3, left: 2 }}>
      <XAxis dataKey="t" hide />
      <YAxis hide domain={padded(data.map((d) => d.value), 0.05)} />
      <Line type="monotone" dataKey="value" stroke={color} strokeWidth={1.75} dot={false} isAnimationActive={false} />
    </LineChart>
  );
}
