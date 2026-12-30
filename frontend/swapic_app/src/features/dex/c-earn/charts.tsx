'use client';
// DEX samples, round two, direction C, earn side: a position's range chart, copied from ../positions/charts.tsx (B's) so it
// can also fill its box ("100%"): the pool's liquidity by price as bars (their heights against each other only, never a
// liquidity number), the position's range shaded and its bars blue, the price now as a dashed line; the axis names the
// range's ends and the price now. volume-chart.tsx's look: the grid's light lines, 12 px labels, #2160D5 round topped bars.
import { Bar, BarChart, CartesianGrid, Cell, ReferenceArea, ReferenceLine, ResponsiveContainer, XAxis, YAxis } from 'recharts';
import { fmt, type DexPosition } from '../data';

const BLUE = '#2160D5';
const OUTSIDE = 'rgba(255, 255, 255, 0.16)';

export function RangeChart({ p, height = 200 }: { p: DexPosition; height?: number | `${number}%` }) {
  const bars = p.pool.liquidity;
  const data = bars.map((b, i) => ({ i, liquidity: b.liquidity, inside: p.fullRange || (b.priceHigh > p.lower && b.priceLow < p.upper) }));
  const first = data.find((d) => d.inside)?.i ?? 0;
  const last = [...data].reverse().find((d) => d.inside)?.i ?? data.length - 1;
  const now = Math.max(0, bars.findIndex((b) => p.pool.price >= b.priceLow && p.pool.price < b.priceHigh));
  const label = new Map<number, number>(p.fullRange ? [[now, p.pool.price]] : [[first, p.lower], [now, p.pool.price], [last, p.upper]]);
  return (
    <ResponsiveContainer width="100%" height={height}>
      <BarChart data={data} barCategoryGap={1} margin={{ top: 6, right: 8, bottom: 0, left: 8 }}>
        <CartesianGrid vertical={false} className="stroke-white/10" />
        <XAxis dataKey="i" tickLine={false} axisLine={false} fontSize={12} ticks={[...label.keys()]} interval={0} tickFormatter={(i: number) => fmt.price(label.get(i) ?? 0)} />
        <YAxis hide domain={[0, 1.08]} />
        <ReferenceArea x1={first} x2={last} fill={BLUE} fillOpacity={0.1} strokeOpacity={0} />
        <Bar dataKey="liquidity" radius={[3, 3, 0, 0]} isAnimationActive={false}>
          {data.map((d) => <Cell key={d.i} fill={d.inside ? BLUE : OUTSIDE} />)}
        </Bar>
        <ReferenceLine x={now} stroke="#fff" strokeWidth={1.5} strokeDasharray="4 3" />
      </BarChart>
    </ResponsiveContainer>
  );
}
