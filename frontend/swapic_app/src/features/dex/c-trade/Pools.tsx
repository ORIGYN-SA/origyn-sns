'use client';
// Direction C ("Tidy B"): DEX pools, in the Pool tab's switch. Every number of B's Pools page, in one
// reading order: the DEX's four numbers as the Pool page's tiles (TVL and volume with their change, fees with their share of
// volume, swaps), B's two charts smaller under them, then one card: Pools | Tokens | Transactions left, the search and New
// position right, the table under it (its box is the card). The pool's fee tier rides in its pair cell. Phones: the tiles two
// by two, the charts stacked, the lists as B's cards.
import * as React from 'react';
import { PlusIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { feeLabel, fmt, type DexPool, type DexStats, type PoolActivity } from '../data';
import { FeeChip, PairLogos, Segmented, TokenLogo } from '../shell';
import { BarsChart, Sparkline, TimeChart } from '../explore/charts';
import { axisLabel, axisUsd, pointLabel, priceText, timeTicks, turnover, type Point, type TokenStats } from '../explore/fixtures';
import { Change, LIST_CARD, PoolCell, SearchField, SortTh, TH, TR, Tiles, sortBy, type Sort } from '../explore/parts';
import { TxRows } from './Activity';
import { feeShare } from './fixtures';
import { CARD, CardTitle, QUIET_MD } from './parts';

export type ExploreTab = 'pools' | 'tokens' | 'transactions';
const TABS: { value: ExploreTab; label: string }[] = [
  { value: 'pools', label: 'Pools' },
  { value: 'tokens', label: 'Tokens' },
  { value: 'transactions', label: 'Transactions' },
];
const SEARCH: Record<ExploreTab, string> = { pools: 'Search pools or tokens', tokens: 'Search tokens', transactions: 'Search by token' };
// the B tables are a little tighter than the Scanner's
const ROW = cn(TR, 'h-12');

// ---------------------------------------------------------------- numbers and charts

function Numbers({ stats, pools }: { stats: DexStats; pools: number }) {
  return (
    <Tiles
      tiles={[
        { label: 'Total value locked', value: fmt.usd(stats.tvlUsd), sub: <><Change v={stats.tvlChange24h} /> from yesterday</> },
        { label: 'Volume 24H', value: fmt.usd(stats.volume24hUsd), sub: <><Change v={stats.volumeChange24h} /> from yesterday</> },
        { label: 'Fees 24H', value: fmt.usd(stats.fees24hUsd), sub: `${fmt.pct(feeShare(stats))} of volume` },
        { label: 'Swaps 24H', value: stats.swaps24h.toLocaleString('en-US'), sub: `in ${pools} ${pools === 1 ? 'pool' : 'pools'}` },
      ]}
    />
  );
}

/** A chart card: its title, and at right the hovered day ("$10.2M on 15 Dec"), else the span it shows. */
function ChartCard({ title, hover, children }: { title: string; hover: string | null; children: React.ReactNode }) {
  return (
    <div className={cn(CARD, 'min-w-0')}>
      <CardTitle title={title} right={hover ?? 'Last 30 days'} />
      <div className="h-[180px] w-full">{children}</div>
    </div>
  );
}

function Charts({ stats }: { stats: DexStats }) {
  const [tvlHover, setTvlHover] = React.useState<number | null>(null);
  const [volHover, setVolHover] = React.useState<number | null>(null);
  const tvl: Point[] = stats.days.map((d) => ({ t: d.day, value: d.tvlUsd }));
  const volume: Point[] = stats.days.map((d) => ({ t: d.day, value: d.volumeUsd }));
  const at = (pts: Point[], i: number | null) => {
    const p = i !== null ? pts[i] : undefined;
    return p ? `${fmt.usd(p.value)} on ${pointLabel(p.t, false)}` : null;
  };
  return (
    <div className="grid w-full gap-4 md:grid-cols-2">
      <ChartCard title="TVL" hover={at(tvl, tvlHover)}>
        <TimeChart data={tvl} height={180} ticks={timeTicks(tvl, '1M')} xLabel={(t) => axisLabel(t, '1M')} yLabel={axisUsd} onHover={setTvlHover} area fromZero yWidth={64} />
      </ChartCard>
      <ChartCard title="Volume" hover={at(volume, volHover)}>
        <BarsChart data={volume} height={180} xLabel={(t) => axisLabel(t, '1M')} yLabel={axisUsd} every={5} onHover={setVolHover} />
      </ChartCard>
    </div>
  );
}

// ---------------------------------------------------------------- pools

type PoolKey = 'tvl' | 'apr' | 'vol1d' | 'vol7d' | 'turnover';
const poolValue = (p: DexPool, k: PoolKey) =>
  k === 'tvl' ? p.tvlUsd : k === 'apr' ? p.apr : k === 'vol1d' ? p.volume24hUsd : k === 'vol7d' ? p.volume7dUsd : p.tvlUsd > 0 ? p.volume24hUsd / p.tvlUsd : 0;

/** Pools that match a search: either token (symbol or name), the pair as written ("icp/ckusdc"), or the fee tier ("0.3"). */
function matchPool(p: DexPool, q: string): boolean {
  const s = q.trim().toLowerCase();
  if (!s) return true;
  const names = [p.base.symbol, p.quote.symbol, p.base.name, p.quote.name, feeLabel(p.fee)].map((n) => n.toLowerCase());
  return s.split(/[\s/]+/).filter(Boolean).every((w) => names.some((n) => n.includes(w)));
}

/** Where the DEX's lists stand: the first answer still coming, the quoter not answering, or answered. */
export type ListStatus = 'loading' | 'failed' | 'ready';

/** An empty list's words: loading, not answering, nothing yet (the DEX opens with no pools), or no match for the search. */
function emptyText(what: 'pools' | 'tokens' | 'transactions', status: ListStatus, q: string): string {
  if (status === 'loading') return `Loading ${what}`;
  if (status === 'failed') return `The ${what} did not load. Trying again`;
  return q.trim() ? `No ${what} found` : `No ${what} yet`;
}

function PoolsTable({ q, pools, onPool, status }: { q: string; pools: DexPool[]; onPool?: (p: DexPool) => void; status: ListStatus }) {
  const [sort, setSort] = React.useState<Sort<PoolKey>>({ key: 'tvl', dir: 'desc' });
  const rows = sortBy(pools.filter((p) => matchPool(p, q)), sort, poolValue);
  const th = { sort, onSort: setSort };
  return (
    <>
      <table className="w-full table-fixed max-lg:hidden">
        <colgroup>
          <col className="w-14" />
          <col className="w-[28%]" />
          <col />
          <col />
          <col />
          <col />
          <col />
        </colgroup>
        <thead>
          <tr>
            <th className={TH}>#</th>
            <th className={cn(TH, 'text-left')}>Pool</th>
            <SortTh k="tvl" {...th}>TVL</SortTh>
            <SortTh k="apr" {...th}>APR</SortTh>
            <SortTh k="vol1d" {...th}>Volume 1D</SortTh>
            <SortTh k="vol7d" {...th}>Volume 7D</SortTh>
            <SortTh k="turnover" {...th}>1D volume / TVL</SortTh>
          </tr>
        </thead>
        <tbody>
          {rows.map((p, i) => (
            <tr key={p.id} className={ROW} onClick={onPool ? () => onPool(p) : undefined}>
              <td className="text-secondary">{i + 1}</td>
              <td><PoolCell pool={p} size="h-6 w-6" /></td>
              <td className="font-semibold">{fmt.usd(p.tvlUsd)}</td>
              <td>{fmt.pct(p.apr)}</td>
              <td>{fmt.usd(p.volume24hUsd)}</td>
              <td>{fmt.usd(p.volume7dUsd)}</td>
              <td>{turnover(p)}</td>
            </tr>
          ))}
          {!rows.length && (
            <tr>
              <td colSpan={7} className="h-12 text-center text-sm text-secondary">{emptyText('pools', status, q)}</td>
            </tr>
          )}
        </tbody>
      </table>
      <div className="flex w-full flex-col gap-y-2.5 lg:hidden">
        {rows.map((p) => (
          <div key={p.id} className={LIST_CARD} onClick={onPool ? () => onPool(p) : undefined}>
            <div className="flex min-w-0 items-center gap-x-3">
              <PairLogos a={p.base} b={p.quote} size="h-8 w-8" />
              <div className="min-w-0">
                <p className="flex items-center gap-x-1.5 font-semibold">
                  <span className="truncate">{p.base.symbol} / {p.quote.symbol}</span>
                  <FeeChip fee={p.fee} className="shrink-0" />
                </p>
                <p className="truncate text-xs text-secondary">TVL {fmt.usd(p.tvlUsd)} · 1D {fmt.usd(p.volume24hUsd)}</p>
              </div>
            </div>
            <div className="flex shrink-0 flex-col items-end gap-y-1">
              <p className="font-semibold">{fmt.pct(p.apr)}</p>
              <p className="text-xs text-secondary">APR</p>
            </div>
          </div>
        ))}
        {!rows.length && <p className="py-4 text-center text-sm text-secondary">{emptyText('pools', status, q)}</p>}
      </div>
    </>
  );
}

// ---------------------------------------------------------------- tokens

type TokenKey = 'price' | 'change' | 'tvl' | 'volume';
const tokenValue = (s: TokenStats, k: TokenKey) => (k === 'price' ? s.token.priceUsd : k === 'change' ? s.token.change24h : k === 'tvl' ? s.tvlUsd : s.volume24hUsd);
const matchToken = (s: TokenStats, q: string) => {
  const w = q.trim().toLowerCase();
  return !w || s.token.symbol.toLowerCase().includes(w) || s.token.name.toLowerCase().includes(w);
};
const dollars = (v: number) => (v >= 1000 ? `$${v.toLocaleString('en-US', { maximumFractionDigits: 0 })}` : `$${priceText(v)}`);

/** The token's name, and its symbol beside it when the two differ ("Internet Computer ICP"). */
function TokenName({ s }: { s: TokenStats }) {
  const same = s.token.name === s.token.symbol;
  return (
    <p className="min-w-0 truncate font-semibold">
      {s.token.name}
      {!same && <span className="ml-1.5 font-normal text-secondary">{s.token.symbol}</span>}
    </p>
  );
}

function TokensTable({ q, tokens, onToken, status }: { q: string; tokens: TokenStats[]; onToken?: (t: TokenStats['token']) => void; status: ListStatus }) {
  const [sort, setSort] = React.useState<Sort<TokenKey>>({ key: 'tvl', dir: 'desc' });
  const rows = sortBy(tokens.filter((s) => matchToken(s, q)), sort, tokenValue);
  const th = { sort, onSort: setSort };
  return (
    <>
      <table className="w-full table-fixed max-lg:hidden">
        <colgroup>
          <col className="w-14" />
          <col className="w-[26%]" />
          <col />
          <col />
          <col />
          <col />
          <col className="w-40" />
        </colgroup>
        <thead>
          <tr>
            <th className={TH}>#</th>
            <th className={cn(TH, 'text-left')}>Token</th>
            <SortTh k="price" {...th}>Price</SortTh>
            <SortTh k="change" {...th}>24H</SortTh>
            <SortTh k="tvl" {...th}>TVL</SortTh>
            <SortTh k="volume" {...th}>Volume 24H</SortTh>
            <th className={TH}>7D</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((s, i) => (
            <tr key={s.token.ledger} className={ROW} onClick={onToken ? () => onToken(s.token) : undefined}>
              <td className="text-secondary">{i + 1}</td>
              <td>
                <div className="flex min-w-0 items-center gap-x-2.5 text-left">
                  <TokenLogo t={s.token} size="h-6 w-6" />
                  <TokenName s={s} />
                </div>
              </td>
              {/* a token with no USD price yet (on an empty DEX most of them): no $0 price, change, TVL or volume */}
              <td className="font-semibold">{s.token.priced ? dollars(s.token.priceUsd) : ''}</td>
              <td>{s.token.priced && <Change v={s.token.change24h} />}</td>
              <td>{s.token.priced ? fmt.usd(s.tvlUsd) : ''}</td>
              <td>{s.token.priced ? fmt.usd(s.volume24hUsd) : ''}</td>
              <td><div className="flex justify-center"><Sparkline data={s.prices} /></div></td>
            </tr>
          ))}
          {!rows.length && (
            <tr>
              <td colSpan={7} className="h-12 text-center text-sm text-secondary">{emptyText('tokens', status, q)}</td>
            </tr>
          )}
        </tbody>
      </table>
      <div className="flex w-full flex-col gap-y-2.5 lg:hidden">
        {rows.map((s) => (
          <div key={s.token.ledger} className={LIST_CARD} onClick={onToken ? () => onToken(s.token) : undefined}>
            <div className="flex min-w-0 items-center gap-x-3">
              <TokenLogo t={s.token} size="h-8 w-8" />
              <div className="min-w-0">
                <p className="truncate font-semibold">{s.token.symbol}</p>
                {s.token.priced && <p className="truncate text-xs text-secondary">TVL {fmt.usd(s.tvlUsd)}</p>}
              </div>
            </div>
            <Sparkline data={s.prices} width={72} height={28} />
            <div className="flex shrink-0 flex-col items-end gap-y-1">
              <p className="font-semibold">{s.token.priced ? dollars(s.token.priceUsd) : ''}</p>
              {s.token.priced && <p className="text-xs font-medium"><Change v={s.token.change24h} /></p>}
            </div>
          </div>
        ))}
        {!rows.length && <p className="py-4 text-center text-sm text-secondary">{emptyText('tokens', status, q)}</p>}
      </div>
    </>
  );
}

// ---------------------------------------------------------------- transactions

function Transactions({ q, recent, onPool, status }: { q: string; recent: PoolActivity[]; onPool?: (p: DexPool) => void; status: ListStatus }) {
  const w = q.trim().toLowerCase();
  const rows = recent.filter((a) => !w || [a.pool.base.symbol, a.pool.quote.symbol].some((s) => s.toLowerCase().includes(w))).slice(0, 15);
  if (!rows.length) return <p className="py-4 text-center text-sm text-secondary">{emptyText('transactions', status, q)}</p>;
  return <TxRows rows={rows} pools phone="cards" onRow={onPool ? (a) => onPool(a.pool) : undefined} />;
}

// ---------------------------------------------------------------- page

/** The pools page's content (no shell, no box): the prototype draws it in its panel and drives it. `tab` and `q` are
 *  the caller's (so a Back returns to the same list); `pools` the list shown; `onPool` opens a pool (a pool row, or a
 *  transaction's pool), `onToken` a token row, `onNew` New position. */
export function PoolsBody({ tab, onTab, q, onQ, stats, pools, tokens, recent, status, onPool, onToken, onNew, frame }: {
  tab: ExploreTab;
  onTab: (t: ExploreTab) => void;
  q: string;
  onQ: (q: string) => void;
  stats: DexStats;
  pools: DexPool[];
  tokens: TokenStats[];
  recent: PoolActivity[];
  status: ListStatus;
  onPool?: (p: DexPool) => void;
  onToken?: (t: TokenStats['token']) => void;
  onNew?: () => void;
  /** Draws the open list in a frame of the caller's (the prototype fades one list into the next). */
  frame?: (tab: ExploreTab, list: React.ReactNode) => React.ReactNode;
}) {
  const list =
    tab === 'pools' ? <PoolsTable q={q} pools={pools} onPool={onPool} status={status} />
      : tab === 'tokens' ? <TokensTable q={q} tokens={tokens} onToken={onToken} status={status} />
        : <Transactions q={q} recent={recent} onPool={onPool} status={status} />;
  return (
    <>
      <Numbers stats={stats} pools={pools.length} />
      <Charts stats={stats} />
      {/* one card from lg (its box is the table's); on phones the controls and B's cards sit in the page */}
      <section className="flex w-full flex-col gap-3 lg:gap-0 lg:overflow-hidden lg:rounded-3xl lg:border lg:border-line lg:bg-input-fields">
        <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between lg:p-5">
          <Segmented id="c-explore-tabs" items={TABS} value={tab} onChange={(t) => { onTab(t); onQ(''); }} />
          <div className="flex items-center gap-3">
            <SearchField value={q} onChange={onQ} placeholder={SEARCH[tab]} className="min-w-0 flex-1 lg:w-[300px] lg:flex-none" />
            <button type="button" onClick={onNew} className={cn(QUIET_MD, 'max-md:px-3')}>
              <PlusIcon width={16} height={16} />
              New position
            </button>
          </div>
        </div>
        <div className="lg:border-t lg:border-line">
          {frame ? frame(tab, list) : list}
        </div>
      </section>
    </>
  );
}
