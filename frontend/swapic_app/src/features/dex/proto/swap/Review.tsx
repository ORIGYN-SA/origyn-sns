'use client';
// DEX prototype, swap part: Review swap, the live ReviewPanel's layout and motion (TwoColumn in place: the parts fade in,
// the picked route card glides in from the Swap list and later shrinks into Your swap's circle; the wallet's steps tick
// with the live step look; the button breathes while the wallet asks) with direction A's content: what is paid and what
// comes, the price, the minimum, slippage and deadline, and one plain row for where the money comes from and goes back to.
import * as React from 'react';
import { motion } from 'motion/react';
import { Avatar } from '@/components/ui/avatar';
import { InfoRow } from '@/components/design/InfoRow';
import { SideBlock } from '@/components/design/SideBlock';
import { TwoColumn } from '@/components/design/TwoColumn';
import { statCard } from '@/components/design/stat-card';
import { CopyButton, useCopied } from '@/components/orders/CopyButton';
import { Steps } from '@/components/orders/Steps';
import type { SideView, StepView } from '@/components/orders/types';
import { ArrowDownIcon, DexIcon } from '@/components/icons';
import { ConfirmButton, MotionCard } from '@/components/motion/parts';
import { short } from '@/lib/copy/format';
import { cn } from '@/lib/cn';
import { fade, rise } from '@/lib/motion';
import type { UiToken } from '@/components/ui/token-types';
import { fmt, type DexToken } from '../../data';
import type { DexQuote as QuoterQuote } from '../../api/quoter';
import { ledgerFees, ledgerFeesText, slippageText, swapSeconds } from '../../trade/fixtures';
import { ICP_LOGO, WarnBox, type RowData } from '../../trade/parts';
import { deadlineText } from './prefs';
import { DexRouteOption, dexRouteLayoutId } from './Routes';
import { swapAmount, type Place, type ProtoRoute, type RouteCard } from './route';

/** What Review swap shows, fixed when it opens (a swap that empties a balance never changes the page under it). */
export interface ReviewSnap {
  fromUi: UiToken;
  toUi: UiToken;
  tin: DexToken;
  tout: DexToken;
  amountIn: number;
  place: Place;
  route: ProtoRoute;
  card: RouteCard;
  bps: number;
  auto: boolean;
  deadline: string;
  principal: string;
  /** The quoter's answer the swap call is built from (its route and minimum). */
  quote: QuoterQuote;
}

/** One side of a swap (You pay, You get) with the ICP badge; the amount without its symbol, as the live sides take it. */
export const sideOf = (t: UiToken, d: DexToken, amount: number): SideView => ({
  symbol: t.symbol,
  logo: t.logo,
  chain: 'ICP',
  chainLogo: ICP_LOGO,
  amountText: swapAmount(amount, d),
  usdText: fmt.usd(amount * d.priceUsd, { compact: false }),
});

/** The wallet's calls for the swap: approve the input, then the swap (from the wallet); the swap alone (DEX balance). */
export function dexWalletSteps(s: Pick<ReviewSnap, 'tin' | 'amountIn' | 'place'>): StepView[] {
  const swap: StepView = { key: 'swap', label: 'Confirm swap', sub: s.place === 'wallet' ? 'No gas, only small ledger fees' : 'No gas, no ledger fees', state: 'todo' };
  if (s.place === 'dex') return [swap];
  return [{ key: 'approve', label: `Approve ${s.tin.symbol}`, sub: `Lets Swapic take ${swapAmount(s.amountIn, s.tin)} ${s.tin.symbol} from your wallet`, state: 'todo' }, swap];
}

/** The live review button's words (review.ts): two wallet steps "Approve and swap", one "Confirm swap". */
export const dexReviewButton = (steps: StepView[]) => (steps.length > 1 ? 'Approve and swap' : 'Confirm swap');

/** "1 ICP = 0.000052762 ckBTC", the price the route gets. */
export const priceLine = (tin: DexToken, tout: DexToken, perOne: number) => `1 ${tin.symbol} = ${fmt.price(perOne)} ${tout.symbol}`;

/** Where the swap pays from and back to: the wallet with its principal, or the DEX balance. */
export function PlaceValue({ place, principal }: { place: Place; principal: string }) {
  const [copied, copy] = useCopied();
  if (place === 'dex') {
    return (
      <>
        <DexIcon width={18} height={18} className="shrink-0 text-secondary" />
        <span>Your DEX balance</span>
      </>
    );
  }
  return (
    <>
      <Avatar src={ICP_LOGO} className="h-5 w-5" />
      <span className="max-sm:hidden">Your ICP wallet</span>
      <span className="font-mono font-normal text-white">{short(principal)}</span>
      <CopyButton id="place" copied={copied} onCopy={copy} text={principal} />
    </>
  );
}

/** The route card's rows on Review swap: what the route costs (the left card says what the swap promises). When the yellow
 *  box says the price impact, its row goes, as on the Swap list. */
export const reviewRows = (s: ReviewSnap): RowData[] => [
  ...(s.card.impactWarn ? [] : [['Price impact', s.card.impactText] as RowData]),
  ['LP fees', s.card.lpText],
  ['Ledger fees', ledgerFeesText(ledgerFees(s.tin, s.tout, s.place, s.place))],
];

export interface DexReviewProps {
  snap: ReviewSnap;
  /** State of each wallet step (todo before signing). */
  states?: StepView['state'][];
  /** The wallet asks (or the steps run): the button breathes, the waiting step lights up. */
  waiting: boolean;
  routeRef: React.Ref<HTMLDivElement>;
  timer?: React.ReactNode;
  onBack: () => void;
  onSign: () => void;
  /** Why the last try failed, in one line. */
  error?: string | null;
}

export function DexReview({ snap: s, states, waiting, routeRef, timer, onBack, onSign, error }: DexReviewProps) {
  const base = dexWalletSteps(s);
  const steps: StepView[] = base.map((step, i) => {
    const state = states?.[i] ?? 'todo';
    return { ...step, sub: state === 'wait' ? 'Check your wallet' : step.sub, state };
  });
  return (
    <TwoColumn
      inPlace
      title="Review swap"
      onBack={onBack}
      left={
        <MotionCard variants={fade} className="cursor-auto flex-col items-start justify-between gap-4 lg:flex-1 md:short:gap-3 md:short:p-5">
          <div className="flex w-full flex-1 flex-col justify-center gap-4 md:short:gap-3">
            <SideBlock label="You pay" side={sideOf(s.fromUi, s.tin, s.amountIn)} amount={`${swapAmount(s.amountIn, s.tin)} ${s.fromUi.symbol}`} />
            <div className="ml-2 flex h-8 w-8 items-center justify-center rounded-full bg-white/[0.06] text-secondary"><ArrowDownIcon width={16} height={16} /></div>
            <SideBlock label="You get about" side={sideOf(s.toUi, s.tout, s.card.landed)} amount={`${s.card.amountText} ${s.toUi.symbol}`} />
          </div>
          <div className="w-full space-y-2 border-t border-line pt-3">
            <InfoRow k="Price">{priceLine(s.tin, s.tout, s.route.out / s.amountIn)}</InfoRow>
            <InfoRow k="Minimum received">{s.card.minText}</InfoRow>
            <InfoRow k="Slippage">{slippageText(s.bps, s.auto)}</InfoRow>
            <InfoRow k="Deadline">{deadlineText(s.deadline)}</InfoRow>
            <InfoRow k="From and to"><PlaceValue place={s.place} principal={s.principal} /></InfoRow>
          </div>
        </MotionCard>
      }
      right={
        <>
          <DexRouteOption
            review
            layoutId={dexRouteLayoutId(s.card.key)}
            cardRef={routeRef}
            card={s.card}
            token={{ symbol: s.toUi.symbol, logo: s.toUi.logo }}
            isSelected
            isExpanded
            timer={timer}
            arrive="rise"
            timeText={`${swapSeconds(s.place, s.place)} sec`}
            rows={reviewRows(s)}
            warn={s.card.impactWarn ? <WarnBox label="High price impact" value={s.card.impactText} /> : undefined}
          />
          <motion.div variants={rise} className={cn(statCard, 'gap-y-4 lg:flex-1')}>
            <div className="flex items-center justify-between gap-3">
              <p className="text-xl font-semibold text-white">In your wallet</p>
              <p className="text-sm text-secondary">{steps.length === 1 ? '1 step' : `${steps.length} steps`}</p>
            </div>
            <Steps steps={steps} numbered animated />
            {error && <p className="text-sm font-medium text-fail">{error}</p>}
          </motion.div>
        </>
      }
      action={<ConfirmButton label={dexReviewButton(steps)} waiting={waiting} onClick={onSign} />}
    />
  );
}
