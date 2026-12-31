'use client';
// DEX samples, round two, direction C, trade side: what happened in the pools. B's transactions table (the Scanner's table)
// with its box being the C card it sits in, so no box sits inside a box. On phones each transaction is a card of its own in
// the list of every pool (as B), or a row of the pool page's Transactions card.
import { cn } from '@/lib/cn';
import { fmt, type PoolActivity } from '../data';
import { PairLogos } from '../shell';
import { KindMark } from '../explore/Activity';
import { activityAmounts, activityTitle, amountText } from '../explore/fixtures';
import { LIST_CARD, TH, TR } from '../explore/parts';

// the B tables are a little tighter than the Scanner's
const ROW = cn(TR, 'h-12');

/** Transactions: the table from lg; below lg cards (`phone="cards"`) or rows of the card they sit in (`"rows"`). `pools`
 *  names each row's pool (the list of every pool); one pool's list names its two tokens over the amount columns. `onRow`:
 *  a click on a row (the prototype opens its pool); `still`: rows that go nowhere, drawn without the pointer and hover. */
export function TxRows({ rows, pools, phone, onRow, still }: { rows: PoolActivity[]; pools?: boolean; phone: 'cards' | 'rows'; onRow?: (a: PoolActivity) => void; still?: boolean }) {
  const one = rows[0]?.pool;
  const calm = 'cursor-default hover:bg-transparent';
  return (
    <>
      <table className="w-full table-fixed max-lg:hidden">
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
            <tr key={i} className={cn(ROW, still && calm)} onClick={onRow ? () => onRow(a) : undefined}>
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
      <div className={cn('flex w-full flex-col lg:hidden', phone === 'cards' ? 'gap-y-2.5' : 'divide-y divide-line')}>
        {rows.map((a, i) => (
          <div
            key={i}
            onClick={onRow ? () => onRow(a) : undefined}
            className={cn(phone === 'cards' ? LIST_CARD : 'flex cursor-pointer items-center justify-between gap-3 py-3 text-sm text-white first:pt-0 last:pb-0', still && 'cursor-default hover:border-line')}
          >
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
