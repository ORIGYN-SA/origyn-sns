'use client';
// DEX samples, explore area: what happened in a pool. Direction A: the Pool page's Activity card (pool/components/
// Activity.tsx): a row per swap, add, remove or collect, its amounts, value, account and time. Direction B: the Scanner's
// table (scanner/Results.tsx) on desktop, its cards on phones.
import { Minus } from 'lucide-react';
import { Avatar } from '@/components/ui/avatar';
import { EarnIcon, PlusIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { fmt, type PoolActivity } from '../data';
import { PairLogos } from '../shell';
import { activityAmounts, activityTitle, amountText } from './fixtures';
import { LIST_CARD, SECTION_TITLE, STAT_CARD, TABLE_BOX, TH, TR } from './parts';

/** The row's mark: a swap shows the token sold with the token bought on its edge (the live logo and chain badge); adding
 *  and removing a plus or a minus; collecting the live earnings mark. */
export function KindMark({ a, size = 'h-9 w-9', badge = 'h-4 w-4' }: { a: PoolActivity; size?: string; badge?: string }) {
  if (a.kind === 'swap') {
    const [sold, got] = a.baseIn ? [a.pool.base, a.pool.quote] : [a.pool.quote, a.pool.base];
    return (
      <div className="relative shrink-0">
        <Avatar src={sold.logo} alt={sold.symbol} className={size} />
        <Avatar src={got.logo} alt={got.symbol} className={cn('absolute -bottom-1 -right-1 ring-2 ring-[#18181a]', badge)} />
      </div>
    );
  }
  return (
    <div className={cn('flex shrink-0 items-center justify-center rounded-full', size, a.kind === 'collect' ? 'bg-success/15 text-success' : 'bg-white/[0.08] text-white')}>
      {a.kind === 'add' ? <PlusIcon width={16} height={16} /> : a.kind === 'remove' ? <Minus size={16} strokeWidth={1.75} aria-hidden /> : <EarnIcon width={16} height={16} />}
    </div>
  );
}

/** Direction A: the Pool page's Activity section. */
export function ActivityA({ rows }: { rows: PoolActivity[] }) {
  return (
    <div className="flex flex-col gap-y-2">
      <p className={SECTION_TITLE}>Activity</p>
      <div className={STAT_CARD}>
        {rows.map((a, i) => (
          // the title and the value share the first line; the amounts, the account and the time take the whole width under it
          <div key={i} className={cn('-mx-3 -my-1.5 flex cursor-pointer items-center gap-x-3 rounded-xl px-3 py-1.5 hover:bg-white/5', tw.quick)}>
            <KindMark a={a} />
            <div className="min-w-0 flex-1">
              <div className="flex items-baseline justify-between gap-3">
                <p className="min-w-0 truncate text-sm font-semibold text-white">{activityTitle(a)}</p>
                <p className="shrink-0 text-sm font-semibold text-white">{a.valueUsd === null ? '' : fmt.usd(a.valueUsd)}</p>
              </div>
              <p className="text-xs text-secondary [overflow-wrap:anywhere]">{activityAmounts(a)}</p>
              <p className="text-xs text-secondary [overflow-wrap:anywhere]"><span className="font-mono">{a.account}</span> · {fmt.ago(a.time, Date.now())}</p>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

/** Direction B: transactions as the Scanner's table; `pools` also names each row's pool (the list of every pool). */
export function TxTable({ rows, pools, dense }: { rows: PoolActivity[]; pools?: boolean; dense?: boolean }) {
  const one = rows[0]?.pool;
  const row = cn(TR, dense && 'h-12');
  return (
    <>
      <div className={cn(TABLE_BOX, 'max-lg:hidden')}>
        <table className="w-full table-fixed">
          <colgroup>
            <col className="w-24" />
            <col className={pools ? 'w-[30%]' : 'w-[27%]'} />
            <col />
            <col />
            <col />
            <col className="w-32" />
          </colgroup>
          <thead>
            <tr>
              <th className={TH}>Age</th>
              <th className={cn(TH, 'text-left')}>Type</th>
              <th className={TH}>Value</th>
              <th className={TH}>{pools || !one ? 'Token amount' : one.base.symbol}</th>
              <th className={TH}>{pools || !one ? 'Token amount' : one.quote.symbol}</th>
              <th className={TH}>Account</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((a, i) => (
              <tr key={i} className={row}>
                <td className="text-secondary">{fmt.ago(a.time, Date.now())}</td>
                <td>
                  <div className="flex min-w-0 items-center gap-x-2.5 text-left">
                    {pools ? <PairLogos a={a.pool.base} b={a.pool.quote} size="h-6 w-6" /> : <KindMark a={a} size="h-7 w-7" badge="h-3.5 w-3.5" />}
                    <p className={cn('truncate font-semibold', !pools && 'ml-1')}>{activityTitle(a)}</p>
                  </div>
                </td>
                <td className="font-semibold">{a.valueUsd === null ? '' : fmt.usd(a.valueUsd)}</td>
                <td className="whitespace-nowrap">{amountText(a.amountBase, a.pool.base)} {a.pool.base.symbol}</td>
                <td className="whitespace-nowrap">{amountText(a.amountQuote, a.pool.quote)} {a.pool.quote.symbol}</td>
                <td className="font-mono text-xs text-secondary">{a.account}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="flex w-full flex-col gap-y-2.5 lg:hidden">
        {rows.map((a, i) => (
          <div key={i} className={LIST_CARD}>
            <div className="flex min-w-0 items-center gap-x-3">
              <KindMark a={a} size="h-8 w-8" />
              <div className="min-w-0">
                <p className="font-semibold [overflow-wrap:anywhere]">{activityTitle(a)}</p>
                <p className="text-xs text-secondary [overflow-wrap:anywhere]">{activityAmounts(a)}</p>
              </div>
            </div>
            <div className="flex shrink-0 flex-col items-end gap-y-1">
              <p className="font-semibold">{a.valueUsd === null ? '' : fmt.usd(a.valueUsd)}</p>
              <p className="text-xs text-secondary">{fmt.ago(a.time, Date.now())}</p>
            </div>
          </div>
        ))}
      </div>
    </>
  );
}
