'use client';
// DEX samples, round two, direction C ("Tidy B"), earn side: Your positions, the third item of the Pool tab's switch. B's page
// regrouped, everything visible at once: the tiles on top (Total value, Unclaimed fees with Collect all, In range, the DEX
// balance's total); one card with every position (the open ones in B's table: the pair with its number and tier, the range
// on its bar, in range or not, the value and the unclaimed fees with their tokens, the fee APR; the closed ones under them,
// as B draws them); then the DEX balance card, a row per token, with Deposit and Withdraw in its title row. Phones: the
// tiles two by two, B's stacked rows inside the same cards.
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { ArrowDownIcon, PlusIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { PairLogos, RangeBadge } from '../shell';
import { feeLabel, fmt, inRange, type DexPool, type DexPosition, type DexToken } from '../data';
import { amt, dayText, feeApr, feesWorth, pairName, positionWorth, rangeView, rate, unitOf, type ClosedPosition } from '../positions/fixtures';
import { Badged, RangeBar, RangeLine } from '../positions/parts';
import { CARD_TITLE, CardTitle, QUIET_MD, usd } from './parts';

/** A card that holds a list: the title row in the card's padding, then rows edge to edge with hairlines between them. */
export const LIST = 'flex w-full min-w-0 flex-col overflow-hidden rounded-3xl border border-line bg-input-fields';
export const LIST_TITLE = 'px-5 pb-3 pt-5 md:px-6 md:pt-6';
// Results.tsx (the Scanner's table), class for class
const th = 'h-11 border-b border-b-line text-xs font-medium text-secondary';
const tr = 'h-16 cursor-pointer border-b border-b-line text-center text-sm text-white transition-colors duration-100 last:border-b-0 hover:bg-white/[0.03]';
/** A row of the phone list. */
const ITEM = 'flex cursor-pointer flex-col gap-y-3 border-t border-line px-5 py-4 text-sm text-white transition-colors duration-100 hover:bg-white/[0.03]';

const rangeText = (lower: number, upper: number, full: boolean) => (full ? 'Full range' : `${fmt.price(lower)} to ${fmt.price(upper)}`);
const both = (p: DexPosition, a: number, b: number) => [a > 0 ? amt(a, p.pool.base) : null, b > 0 ? amt(b, p.pool.quote) : null].filter(Boolean).join(' · ');

const ClosedChip = () => <span className="inline-flex h-6 items-center rounded-full bg-white/[0.08] px-2.5 text-xs font-medium text-secondary">Closed</span>;

/** The pair, its number and fee tier: the first cell of a row. */
export function PairCell({ pool, id }: { pool: DexPool; id: number }) {
  return (
    <div className="flex min-w-0 items-center gap-x-3 text-left">
      <PairLogos a={pool.base} b={pool.quote} size="h-8 w-8" />
      <div className="min-w-0">
        <p className="truncate font-semibold text-white">{pairName(pool)}</p>
        <p className="text-xs text-secondary">#{id} · {feeLabel(pool.fee)}</p>
      </div>
    </div>
  );
}

function OpenRow({ p, onClick }: { p: DexPosition; onClick?: () => void }) {
  return (
    <tr className={tr} onClick={onClick}>
      <td className="pl-6"><PairCell pool={p.pool} id={p.id} /></td>
      <td>
        <p className="font-semibold">{rangeText(p.lower, p.upper, p.fullRange)}</p>
        <RangeBar r={rangeView(p)} className="mx-auto mt-1.5 w-28" />
      </td>
      <td><RangeBadge inRange={inRange(p)} /></td>
      <td>
        <p className="font-semibold">{positionWorth(p)}</p>
        <p className="text-xs text-secondary">{both(p, p.amountBase, p.amountQuote)}</p>
      </td>
      <td>
        <p className="font-semibold text-success">{feesWorth(p)}</p>
        <p className="text-xs text-secondary">{both(p, p.feesBase, p.feesQuote)}</p>
      </td>
      <td className="pr-6 font-semibold">{rate(feeApr(p))}</td>
    </tr>
  );
}

function ClosedRow({ c }: { c: ClosedPosition }) {
  return (
    <tr className={tr}>
      <td className="pl-6"><PairCell pool={c.pool} id={c.id} /></td>
      <td><p className="font-semibold text-secondary">{rangeText(c.lower, c.upper, c.fullRange)}</p></td>
      <td><ClosedChip /></td>
      <td>
        <p className="font-semibold text-secondary">$0.00</p>
        <p className="text-xs text-secondary">{usd(c.removedUsd)} removed {dayText(c.closedAt)}</p>
      </td>
      <td>
        <p className="font-semibold text-secondary">$0.00</p>
        <p className="text-xs text-secondary">{usd(c.earnedUsd)} earned</p>
      </td>
      <td className="pr-6" />
    </tr>
  );
}

const MiniStat = ({ label, value, tone, align }: { label: string; value: string; tone?: string; align?: string }) => (
  <div className={align}>
    <p className="text-xs text-secondary">{label}</p>
    <p className={cn('font-semibold', tone ?? 'text-white')}>{value}</p>
  </div>
);

/** Every position: the open ones, then the closed ones under a label of their own (none: no label). `onOpen` opens a
 *  position, `onNew` New position. */
export function PositionsCard({ open, closed, onOpen, onNew, empty = 'No positions yet' }: { open: DexPosition[]; closed: ClosedPosition[]; onOpen?: (p: DexPosition) => void; onNew?: () => void; empty?: string }) {
  return (
    <div className={LIST}>
      <CardTitle
        className={LIST_TITLE}
        title="Your positions"
        right={(
          <button type="button" onClick={onNew} className={QUIET_MD}>
            <PlusIcon width={16} height={16} />
            New position
          </button>
        )}
      />
      <table className="w-full table-fixed max-lg:hidden">
        <colgroup>
          <col className="w-[25%]" />
          <col className="w-[15%]" />
          <col className="w-[12%]" />
          <col className="w-[19%]" />
          <col className="w-[19%]" />
          <col className="w-[10%]" />
        </colgroup>
        <thead className={th}>
          <tr className="border-t border-t-line">
            <th className="pl-6 text-left">Position</th>
            <th>Range</th>
            <th>Status</th>
            <th>Value</th>
            <th>Unclaimed fees</th>
            <th className="pr-6">Fee APR</th>
          </tr>
        </thead>
        <tbody>
          {open.map((p) => <OpenRow key={p.id} p={p} onClick={onOpen ? () => onOpen(p) : undefined} />)}
          {closed.length > 0 && (
            <tr className="h-11 border-b border-b-line">
              <td colSpan={6} className="pl-6 text-left text-xs font-medium text-secondary">
                Closed
                <span className="ml-1.5 text-faint">{closed.length}</span>
              </td>
            </tr>
          )}
          {closed.map((c) => <ClosedRow key={c.id} c={c} />)}
        </tbody>
      </table>
      {!open.length && !closed.length && <p className="border-t border-line px-5 py-4 text-sm text-secondary md:px-6 lg:border-t-0">{empty}</p>}
      <div className="flex flex-col lg:hidden">
        {open.map((p) => (
          <div key={p.id} className={ITEM} onClick={onOpen ? () => onOpen(p) : undefined}>
            <div className="flex items-center justify-between gap-3">
              <PairCell pool={p.pool} id={p.id} />
              <RangeBadge inRange={inRange(p)} />
            </div>
            <RangeLine r={rangeView(p)} unit={unitOf(p.pool)} />
            <div className="grid grid-cols-3 gap-2">
              <MiniStat label="Value" value={positionWorth(p)} />
              <MiniStat label="Unclaimed" value={feesWorth(p)} tone="text-success" align="text-center" />
              <MiniStat label="Fee APR" value={rate(feeApr(p))} align="text-right" />
            </div>
          </div>
        ))}
        {closed.length > 0 && (
          <p className="border-t border-line px-5 py-3 text-xs font-medium text-secondary">
            Closed
            <span className="ml-1.5 text-faint">{closed.length}</span>
          </p>
        )}
        {closed.map((c) => (
          <div key={c.id} className={cn(ITEM, 'flex-row items-center justify-between')}>
            <PairCell pool={c.pool} id={c.id} />
            <div className="flex shrink-0 flex-col items-end gap-y-1">
              <ClosedChip />
              <p className="text-xs text-secondary">{usd(c.earnedUsd)} earned</p>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

/** The DEX balance, a row per token: the token (with the DEX balance's mark), its amount, its part of the balance, its value.
 *  Rows edge to edge in a list card, hairlines between them; an empty one says so. */
export function BalanceRows({ rows, total, empty = 'Your DEX balance is empty' }: { rows: { token: DexToken; amount: number }[]; total: number; empty?: string }) {
  if (!rows.length) return <p className="border-t border-line px-5 py-4 text-sm text-secondary md:px-6">{empty}</p>;
  return (
    <div className="flex flex-col">
      {rows.map((b) => {
        // a token with no USD price yet: no dollars and no share of the balance (never $0.00 and 0%)
        const v = b.amount * b.token.priceUsd;
        const part = b.token.priced && total > 0 ? (v * 100) / total : null;
        return (
          <div key={b.token.symbol} className="flex items-center justify-between gap-3 border-t border-line px-5 py-3 md:px-6">
            <div className="flex min-w-0 items-center gap-x-3">
              <Badged t={b.token} badge={SWAPIC_LOGO} size="h-9 w-9" badgeSize="h-4 w-4" />
              <div className="min-w-0">
                <p className="truncate text-sm font-semibold text-white">{amt(b.amount, b.token)}</p>
                <p className="text-xs text-secondary">{b.token.name}</p>
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-x-6">
              <div className="hidden w-40 items-center gap-x-3 sm:flex">
                <div className="h-1.5 flex-1 rounded-full bg-white/10">
                  <div className="h-full rounded-full bg-[#2160D5]" style={{ width: `${part ?? 0}%` }} />
                </div>
                <span className="w-9 text-right text-xs text-secondary">{part === null ? '' : `${Math.round(part)}%`}</span>
              </div>
              <div className="w-20 text-right">
                <p className="text-sm font-semibold text-white">{b.token.priced ? usd(v) : ''}</p>
                <p className="text-xs text-secondary sm:hidden">{part === null ? '' : `${Math.round(part)}%`}</p>
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** The DEX balance: a row per token (the token, its amount, its part of the balance, its value); Deposit and Withdraw
 *  (off while the balance is empty). */
export function BalanceCard({ rows, total, onDeposit, onWithdraw, emptyText }: { rows: { token: DexToken; amount: number }[]; total: number; onDeposit?: () => void; onWithdraw?: () => void; emptyText?: string }) {
  const empty = rows.length === 0;
  return (
    <div className={LIST}>
      {/* CardTitle's row; on a phone the two buttons take a row of their own under the title */}
      <div className={cn(LIST_TITLE, 'flex flex-col gap-3 md:flex-row md:items-center md:justify-between')}>
        <p className={cn(CARD_TITLE, 'flex min-h-7 items-center')}>DEX balance</p>
        <div className="grid grid-cols-2 gap-3 md:flex md:gap-2">
          <button type="button" onClick={onDeposit} className={QUIET_MD}>
            <PlusIcon width={16} height={16} />
            Deposit
          </button>
          <button type="button" onClick={onWithdraw} disabled={empty} className={cn(QUIET_MD, 'disabled:pointer-events-none disabled:opacity-40')}>
            <ArrowDownIcon width={16} height={16} />
            Withdraw
          </button>
        </div>
      </div>
      <BalanceRows rows={rows} total={total} empty={emptyText} />
    </div>
  );
}
