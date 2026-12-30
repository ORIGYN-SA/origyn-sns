'use client';
// DEX prototype, swap part: Your swap once the DEX swap went through, the live SwapStatus end state (the route card shrinks
// into the circle, which closes green with its check; the steps as they happened; what was paid and what arrived) with
// the DEX's rows: where the money came from and went back to, the price, the fees. An ICP swap on the DEX ends in the
// wallet's own call, so the page opens Delivered.
import * as React from 'react';
import { Note } from '@/components/design/Note';
import ActionButton from '@/components/ui/action-button';
import { QUIET } from '@/components/ui/styles';
import type { StepView } from '@/components/orders/types';
import { CheckIcon, HistoryIcon } from '@/components/icons';
import { clockText, short, tookText } from '@/lib/copy/format';
import { cn } from '@/lib/cn';
import { SwapStatus } from '@/features/swap/components/SwapStatus';
import { whenText, type StatusData } from '@/features/swap/status-view';
import { ledgerFees, ledgerFeesText } from '../../trade/fixtures';
import { ICP_LOGO } from '../../trade/parts';
import { PlaceValue, priceLine, sideOf, type ReviewSnap } from './Review';
import { swapAmount } from './route';

/** When each wallet step ended, and what the swap moved. */
export interface DoneSwap {
  startedAt: number;
  /** One time per wallet step (approve, swap), ms. */
  stepTimes: number[];
  /** What landed, whole tokens. */
  got: number;
}

const tookOf = (ms: number) => (ms >= 100 ? tookText(ms) : undefined);

export function DexDone({ snap: s, done, routeRef, onNew, onHistory }: {
  snap: ReviewSnap;
  done: DoneSwap;
  /** The review's route card: a copy of it shrinks into the circle. */
  routeRef?: React.RefObject<HTMLDivElement | null>;
  onNew: () => void;
  onHistory: () => void;
}) {
  const ended = done.stepTimes[done.stepTimes.length - 1] ?? done.startedAt;
  const total = tookText(Math.max(100, ended - done.startedAt));
  const got = `${swapAmount(done.got, s.tout)} ${s.toUi.symbol}`;
  const times = done.stepTimes;
  const steps: StepView[] = [
    ...(s.place === 'wallet' ? [{ key: 'approve', label: `Approved ${s.fromUi.symbol}`, state: 'done' as const, at: clockText(times[0]!) }] : []),
    {
      key: 'swap',
      label: `Swapped ${swapAmount(s.amountIn, s.tin)} ${s.fromUi.symbol}`,
      state: 'done',
      at: clockText(ended),
      took: times.length > 1 ? tookOf(times[1]! - times[0]!) : undefined,
    },
    { key: 'delivered', label: `Delivered ${got}`, state: 'done', at: clockText(ended) },
  ];
  const data: StatusData = {
    phase: 'delivered',
    ending: 'delivered',
    pay: sideOf(s.fromUi, s.tin, s.amountIn),
    get: sideOf(s.toUi, s.tout, done.got),
    refundText: null,
    reason: null,
    refund: null,
    steps,
    when: whenText(done.startedAt, Date.now()),
    title: 'Delivered',
    text: `Arrived in ${total}`,
    ringLogo: ICP_LOGO,
    to: s.principal,
    fee: s.card.lpText,
    gas: 'None',
    orderId: '',
    totalText: `${total} total`,
  };
  return (
    <SwapStatus
      data={data}
      ring={{ progress: 1, fillFor: 0.25, from: routeRef }}
      text={{
        title: 'Your swap',
        paid: 'You paid',
        get: 'You got',
        rows: [
          ['From and to', <PlaceValue key="place" place={s.place} principal={s.principal} />],
          ['Price', priceLine(s.tin, s.tout, s.route.out / s.amountIn)],
          ['LP fees', s.card.lpText],
          ['Ledger fees', ledgerFeesText(ledgerFees(s.tin, s.tout, s.place, s.place))],
        ],
        note: (
          <Note icon={<CheckIcon />}>
            {s.place === 'wallet' ? `All ${got} arrived in your ICP wallet ${short(s.principal)}.` : `All ${got} arrived in your DEX balance.`}
          </Note>
        ),
        action: (
          <div className="flex w-full items-center gap-x-2">
            <button onClick={onHistory} className={cn(QUIET, 'h-12 shrink-0 px-4')}>
              <HistoryIcon width={20} height={20} />History
            </button>
            <ActionButton isDisabled={false} onClick={onNew}>Make another swap</ActionButton>
          </div>
        ),
      }}
    />
  );
}
