'use client';
// DEX prototype, swap part: the Swap view of an ICP to ICP pair, the live SwapPanel class for class and motion for motion
// (inside the in place frame its parts fade; the route column comes in when an amount is typed and the panel widens; the
// picked route glides on to Review swap), with direction A's additions: the slippage chip in the header, the DEX routes
// in the column and the price line under the amount. The token cards open the live token page (SwapHome's), the flip
// turns the pair round, and the amount card is the live one with the wallet or DEX balance choice (AmountCard.tsx).
import * as React from 'react';
import Link from 'next/link';
import { motion } from 'motion/react';
import { TokenCard } from '@/components/ui/token-card';
import ActionButton from '@/components/ui/action-button';
import { useScrollFade } from '@/components/ui/use-scroll-fade';
import type { UiToken } from '@/components/ui/token-types';
import { ArrowsUpDownIcon, HistoryIcon } from '@/components/icons';
import { cn } from '@/lib/cn';
import { fade, tw, useMounted } from '@/lib/motion';
import type { Slippage, RowData } from '../../trade/parts';
import { DexAmountCard, type PlaceChoice } from './AmountCard';
import { DexRouteList } from './Routes';
import { SlippageMenu } from './Slippage';
import type { RouteCard } from './route';

export interface SwapViewProps {
  from: UiToken;
  to: UiToken;
  onPick: (side: 'from' | 'to') => void;
  onFlip: () => void;
  amountText: string;
  onAmountText: (t: string) => void;
  usdText: string | null;
  balanceText?: string;
  choice?: PlaceChoice;
  onMax: () => void;
  message?: string;
  priceText: string | null;
  slip: Slippage;
  /** An amount is typed: the route column shows. */
  column: boolean;
  listState: 'ready' | 'loading' | 'empty';
  cards: RouteCard[];
  pickedKey: string | null;
  onPickRoute: (key: string) => void;
  timer?: React.ReactNode;
  timeText: string;
  rows: (c: RouteCard) => RowData[];
  warn: (c: RouteCard) => React.ReactNode;
  button: { text: string | undefined; enabled: boolean };
  onButton: () => void;
}

export function SwapView(p: SwapViewProps) {
  const card = cn(tw.quick, tw.edge, tw.pressRow);
  const pickedCard = 'max-h-min md:max-h-min';
  const compactCard = 'md:short:py-4 md:tiny:py-3';
  const mounted = useMounted();
  const cards = useScrollFade<HTMLDivElement>();
  const actions = (cls: string, fades: boolean) => (
    <motion.div variants={fades ? fade : undefined} className={'flex w-full items-center gap-x-2 ' + cls}>
      <div className={cn('w-full', tw.quick, p.button.enabled && tw.press)}>
        <ActionButton isDisabled={!p.button.enabled} onClick={p.button.enabled ? p.onButton : undefined}>
          {p.button.text}
        </ActionButton>
      </div>
    </motion.div>
  );
  return (
    <>
      <motion.div variants={fade} className="flex w-full items-center justify-between gap-3 text-white">
        <h1 className="text-2xl font-semibold md:text-3xl md:short:text-2xl md:tiny:text-xl">Swap</h1>
        <div className="flex items-center gap-x-4">
          <Link href="/history" className="flex cursor-pointer items-center gap-x-2 text-sm text-secondary transition-colors hover:text-white">
            <HistoryIcon width={16} height={16} />
            History
          </Link>
          <SlippageMenu slip={p.slip} />
        </div>
      </motion.div>
      <div className="flex w-full flex-1 flex-col justify-between gap-x-4 gap-y-6 lg:flex-row">
        <motion.div variants={fade} data-testid="swap-left" className="flex w-full flex-col lg:max-w-[482px] lg:shrink-0">
          <div
            ref={cards.ref}
            className={cn(
              'no-scrollbar contents lg:short:block lg:short:overflow-y-auto',
              'lg:short:max-h-[calc(100dvh-var(--frame-top)-var(--frame-bottom)-var(--page-reserve,0px)-156px)] lg:tiny:max-h-[calc(100dvh-var(--frame-top)-var(--frame-bottom)-var(--page-reserve,0px)-140px)]',
              cards.fade,
            )}
          >
            <div className="relative flex w-full flex-row gap-x-3 md:gap-x-4">
              <div className="relative w-full min-w-0 flex-1 basis-0">
                <TokenCard token={p.from} customOnClick={() => p.onPick('from')} label="From" className={cn(pickedCard, compactCard, card)} />
              </div>
              <div
                onClick={p.onFlip}
                data-testid="flip"
                className={cn(
                  'group absolute inset-0 z-20 m-auto flex h-9 w-9 cursor-pointer items-center justify-center rounded-full border border-line bg-[#101012] text-white hover:border-line-strong md:h-10 md:w-10',
                  'transition-[transform,border-color] active:scale-90 motion-reduce:transition-none',
                  tw.panel,
                  'rotate-90 hover:-rotate-90',
                )}
              >
                <ArrowsUpDownIcon width={20} height={20} />
              </div>
              <div className="relative w-full min-w-0 flex-1 basis-0">
                <TokenCard token={p.to} customOnClick={() => p.onPick('to')} label="To" className={cn(pickedCard, compactCard, card)} />
              </div>
            </div>
            <DexAmountCard
              token={{ logo: p.from.logo, chainLogo: p.from.chainLogo }}
              amountText={p.amountText}
              onAmountText={p.onAmountText}
              usdText={p.usdText}
              balanceText={p.balanceText}
              choice={p.choice}
              onMax={p.onMax}
              message={p.message}
            />
            {/* the price the picked route gets (before an amount, a small trade's) */}
            {p.priceText && (
              <div data-testid="price-line" className="mt-3 flex items-center justify-between gap-3 px-4 text-xs md:mt-4 md:px-5 md:text-sm md:short:mt-3">
                <span className="text-secondary">Price</span>
                <span className="min-w-0 truncate font-medium text-white">{p.priceText}</span>
              </div>
            )}
          </div>
          {actions('mt-3 max-lg:hidden md:mt-4 md:short:mt-3', false)}
        </motion.div>
        {p.column && (
          <div data-testid="swap-routes" className="relative w-full lg:min-h-[300px] lg:flex-1 lg:short:min-h-[240px]">
            <div className="lg:absolute lg:inset-0">
              <DexRouteList
                enter={mounted}
                state={p.listState}
                cards={p.cards}
                token={{ symbol: p.to.symbol, logo: p.to.logo }}
                selectedKey={p.pickedKey}
                onSelect={p.onPickRoute}
                timer={p.timer}
                timeText={p.timeText}
                rows={p.rows}
                warn={p.warn}
              />
            </div>
          </div>
        )}
      </div>
      {actions('lg:hidden', true)}
    </>
  );
}
