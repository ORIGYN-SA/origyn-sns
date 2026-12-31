'use client';
// DEX samples, round two, direction C, trade side: the pool page's chart, Price, Volume or Liquidity over 1D, 1W or 1M, B's
// card (../explore/PoolChart.tsx) copied: the headline is the hovered point (else the price now, or the timeframe's volume);
// Liquidity is the depth around the price (no timeframe); the price follows the page's flip. Changed from B: a hovered
// liquidity band reads "5.10 to 5.15", not with a dash.
import * as React from 'react';
import { cn } from '@/lib/cn';
import { CARD_SURFACE } from '@/components/ui/styles';
import { fmt, type DexPool, type LiquidityBar } from '../data';
import { BarsChart, DepthChart, TimeChart } from '../explore/charts';
import { axisLabel, axisPrice, axisUsd, pointLabel, priceSeries, priceText, timeTicks, volumeSeries, type Timeframe } from '../explore/fixtures';
import { Change, Headline, Pills } from '../explore/parts';

export type Metric = 'price' | 'volume' | 'liquidity';
const METRICS: { value: Metric; label: string }[] = [
  { value: 'price', label: 'Price' },
  { value: 'volume', label: 'Volume' },
  { value: 'liquidity', label: 'Liquidity' },
];
const TFS: { value: Timeframe; label: string }[] = [
  { value: '1D', label: '1D' },
  { value: '1W', label: '1W' },
  { value: '1M', label: '1M' },
];
const SPAN: Record<Timeframe, string> = { '1D': '24H', '1W': '7 days', '1M': '30 days' };

/** The bars seen from the other token: the order turns around and each band's prices invert. */
const flipBars = (bars: LiquidityBar[]): LiquidityBar[] =>
  [...bars].reverse().map((b) => ({ priceLow: 1 / b.priceHigh, priceHigh: 1 / b.priceLow, liquidity: b.liquidity }));

function usePoolChart(tag: string, pool: DexPool, flipped: boolean, start: { metric?: Metric; tf?: Timeframe }, height: number) {
  const [metric, setMetric] = React.useState<Metric>(start.metric ?? 'price');
  const [tf, setTf] = React.useState<Timeframe>(start.tf ?? '1W');
  const [hover, setHover] = React.useState<number | null>(null);
  React.useEffect(() => setHover(null), [metric, tf, flipped]);
  const [a, b] = flipped ? [pool.quote, pool.base] : [pool.base, pool.quote];
  const per = `${b.symbol} per ${a.symbol}`;

  let headline: React.ReactNode;
  let chart: React.ReactNode;
  if (metric === 'price') {
    const data = priceSeries(pool, tf, flipped);
    // no closes yet (a new pool): the price now, with no change
    const first = data[0]?.value;
    const last = data.at(-1)?.value ?? (flipped ? 1 / pool.price : pool.price);
    const h = hover !== null ? data[hover] : undefined;
    headline = h
      ? <Headline value={priceText(h.value)} words={`${per}, ${pointLabel(h.t, tf !== '1M')}`} />
      : <Headline value={priceText(last)} words={per} change={first ? <Change v={(last / first - 1) * 100} /> : undefined} />;
    chart = <TimeChart data={data} height={height} ticks={timeTicks(data, tf)} xLabel={(t) => axisLabel(t, tf)} yLabel={priceText} onHover={setHover} />;
  } else if (metric === 'volume') {
    const data = volumeSeries(pool, tf);
    const h = hover !== null ? data[hover] : undefined;
    const total = data.reduce((s, d) => s + d.value, 0);
    headline = h
      ? <Headline value={fmt.usd(h.value)} words={`volume, ${pointLabel(h.t, tf === '1D')}`} />
      : <Headline value={fmt.usd(total)} words={`volume, ${SPAN[tf]}`} />;
    chart = <BarsChart data={data} height={height} xLabel={(t) => axisLabel(t, tf)} yLabel={axisUsd} every={tf === '1D' ? 4 : tf === '1W' ? 1 : 5} onHover={setHover} />;
  } else {
    const bars = flipped ? flipBars(pool.liquidity) : pool.liquidity;
    const price = flipped ? 1 / pool.price : pool.price;
    const h = hover !== null ? bars[hover] : undefined;
    headline = h
      ? <Headline value={`${priceText(h.priceLow)} to ${priceText(h.priceHigh)}`} words={per} />
      : <Headline value={priceText(price)} words={`${per}, price now`} />;
    chart = <DepthChart bars={bars} price={price} height={height} xLabel={axisPrice} onHover={setHover} />;
  }

  const metrics = <Pills id={`${tag}-pool-metric`} items={METRICS} value={metric} onChange={setMetric} />;
  // Liquidity has no timeframe: the pills keep their place, unseen
  const timeframes = <Pills id={`${tag}-pool-tf`} items={TFS} value={tf} onChange={setTf} className={cn('ml-auto', metric === 'liquidity' && 'invisible')} />;
  return { headline, chart, metrics, timeframes };
}

interface PoolChartProps {
  pool: DexPool;
  flipped: boolean;
  metric?: Metric;
  tf?: Timeframe;
}

/** The chart card: the pills on top (its title row), the headline, the chart. */
export function PoolChartC({ pool, flipped, metric, tf, height = 300, className }: PoolChartProps & { height?: number; className?: string }) {
  const c = usePoolChart('c-pool', pool, flipped, { metric, tf }, height);
  return (
    <div className={cn(CARD_SURFACE, 'flex w-full min-w-0 flex-col gap-y-4 p-5 md:p-6', className)}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        {c.metrics}
        {c.timeframes}
      </div>
      {c.headline}
      <div className="w-full" style={{ height }}>{c.chart}</div>
    </div>
  );
}
