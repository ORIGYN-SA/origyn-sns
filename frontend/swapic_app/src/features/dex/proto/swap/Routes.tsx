'use client';
// DEX prototype, swap part: the route card and the route column, the live RouteOption.tsx and RouteOptionsList.tsx class
// for class and motion for motion (the picked card glides to Review swap by its layoutId and shrinks into Your swap's
// circle from there; the others fade; new numbers arrive in place; cards that come after loading fade up one after
// another; phones show the picked route alone, open), with direction A's DEX content: where the live card has its gas box,
// the route through the pools with each one's fee tier and "via Swapic"; the details say minimum received, price impact
// and LP fees; a high price impact adds A's yellow box.
import * as React from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { ChevronDownIcon, ClockIcon } from '@/components/icons';
import { MotionCard, routeLayoutId } from '@/components/motion/parts';
import { Card } from '@/components/ui/card';
import { heroSize } from '@/components/ui/amount-size';
import RouteOptionSkeleton from '@/components/ui/route-option-skeleton';
import { useScrollFade } from '@/components/ui/use-scroll-fade';
import { cn } from '@/lib/cn';
import { DUR, T, fade, listItem, pressCard, rise, tw, useMounted, usePhone, useReducedMotion } from '@/lib/motion';
import { feeLabel, type DexRoute } from '../../data';
import { FeeChip, TokenLogo } from '../../shell';
import { Row, ViaSwapic, type RowData } from '../../trade/parts';
import type { RouteCard } from './route';

/** The glide id of a DEX route card (never the same as a cross-chain route's). */
export const dexRouteLayoutId = (key: string) => routeLayoutId(`dex-${key}`);

/** A's route box (RouteBox and RoutePath in ../../trade/parts.tsx, class for class), made to hold any route: the pools
 *  wrap onto a second line when the path is too long for one (four pools), a pool never split, and "via Swapic" stays at
 *  the right end of the last line. One or two pools read exactly as A's. */
export function DexRouteBox({ route }: { route: DexRoute }) {
  const first = route.hops[0]!.tokenIn;
  const line = <span aria-hidden className="h-px w-1.5 shrink-0 bg-white/20 max-md:hidden" />;
  return (
    <div
      className="flex w-full flex-wrap items-center gap-x-1 gap-y-2 whitespace-nowrap rounded-2xl bg-inset px-3 py-2.5 text-xs md:gap-x-1.5 md:px-4 md:text-sm"
      aria-label={[first.symbol, ...route.hops.map((h) => `${feeLabel(h.fee)} ${h.tokenOut.symbol}`)].join(' ')}
    >
      <TokenLogo t={first} size="h-5 w-5" />
      {route.hops.map((h, i) => (
        <span key={i} className="flex shrink-0 items-center gap-x-1 md:gap-x-1.5">
          {line}
          <FeeChip fee={h.fee} className="h-5 shrink-0 px-1.5" />
          {line}
          <TokenLogo t={h.tokenOut} size="h-5 w-5" />
        </span>
      ))}
      {/* A's gap-3 before it */}
      <span className="ml-auto shrink-0 pl-2 md:pl-1.5"><ViaSwapic /></span>
    </div>
  );
}

const Time = ({ text, className }: { text: string; className?: string }) => (
  <span className={cn('items-center gap-x-1 whitespace-nowrap font-normal text-secondary', className)}>
    <ClockIcon width={16} height={16} />
    {text}
  </span>
);

export interface DexRouteOptionProps {
  card: RouteCard;
  /** The token received: its logo and symbol. */
  token: { symbol: string; logo: string };
  isSelected: boolean;
  isExpanded: boolean;
  onSelect?: (key: string) => void;
  onExpand?: (key: string) => void;
  /** Review page look: always open, no chevron, not clickable. */
  review?: boolean;
  layoutId?: string;
  cardRef?: React.Ref<HTMLDivElement>;
  timer?: React.ReactNode;
  arrive?: 'fade' | 'rise';
  /** "6 sec" */
  timeText: string;
  rows: RowData[];
  /** Under the route box: the yellow box of a high price impact. */
  warn?: React.ReactNode;
}

export function DexRouteOption({ card: c, token, isSelected, isExpanded, onSelect, onExpand, review, layoutId, cardRef, timer, arrive, timeText, rows, warn }: DexRouteOptionProps) {
  const open = review || isExpanded;
  const hero = (
    <div className="flex w-full items-center justify-between gap-x-3">
      <div className="flex min-w-0 items-center gap-x-3">
        {/* eslint-disable-next-line @next/next/no-img-element */}
        <img src={token.logo} alt="" className="h-10 w-10 shrink-0 rounded-full object-contain lg:h-12 lg:w-12" />
        <div className="flex min-w-0 flex-col">
          <span className="text-xs font-normal text-secondary">You get about</span>
          <p className="flex min-w-0 items-baseline gap-x-1.5 whitespace-nowrap font-semibold leading-tight">
            <span className={cn('min-w-0 whitespace-normal [overflow-wrap:anywhere]', heroSize(c.amountText))}>{c.amountText}</span>
            <span className="shrink-0 text-sm font-medium text-secondary lg:text-lg">{token.symbol}</span>
          </p>
          <span className="flex items-center gap-x-2 whitespace-nowrap text-xs font-normal text-secondary">
            {c.usdText}
            <Time text={timeText} className="flex md:hidden" />
          </span>
        </div>
      </div>
      <Time text={timeText} className="hidden text-sm md:flex" />
    </div>
  );
  return (
    <MotionCard
      ref={cardRef}
      onClick={review ? undefined : () => onSelect?.(c.key)}
      layoutId={layoutId}
      layoutDependency={layoutId ? (review ? 'review' : 'list') : undefined}
      layoutCrossfade={false}
      whileTap={review ? undefined : pressCard}
      transition={{ default: T.hover, layout: T.big }}
      style={layoutId ? { borderRadius: 24 } : undefined}
      data-route-card={c.key}
      className={cn(
        'w-full flex-col items-start justify-between gap-3 overflow-hidden p-4 md:p-5',
        tw.quick,
        !review && cn('cursor-pointer', isSelected ? 'hover:border-blue-400' : 'hover:border-line-strong'),
        !review && !isSelected ? 'cursor-pointer' : 'bg-highlighted-card',
        isSelected ? 'border-blue-600' : 'border-line',
      )}
    >
      <div className="flex w-full flex-wrap items-center gap-2">
        {c.best && <span className="whitespace-nowrap rounded-full bg-primary-buttons px-2.5 py-1 text-xs font-medium text-white">Best price</span>}
        {c.diffText && <span className="whitespace-nowrap rounded-full bg-white/[0.06] px-2.5 py-1 text-xs font-medium text-secondary">{c.diffText}</span>}
        <div className="ml-auto flex shrink-0 items-center gap-x-2">
          {timer}
          {!review && (
            <button
              type="button"
              aria-label={isExpanded ? 'Hide details' : 'Show details'}
              onClick={(e) => { e.stopPropagation(); onExpand?.(c.key); }}
              className={cn('flex h-8 w-8 items-center justify-center rounded-full bg-white/[0.06] transition hover:bg-white/10', tw.panel, tw.pressIcon, isExpanded && 'rotate-180')}
            >
              <ChevronDownIcon width={16} height={16} />
            </button>
          )}
        </div>
      </div>
      {arrive ? (
        <AnimatePresence mode="wait" initial={false}>
          <motion.div key={c.amountText} className="w-full" variants={arrive === 'rise' ? rise : fade} initial="hidden" animate="shown" exit="gone">
            {hero}
          </motion.div>
        </AnimatePresence>
      ) : (
        hero
      )}
      <DexRouteBox route={c.route} />
      {warn}
      <div className={cn('w-full transform transition-[opacity,transform]', tw.panel, open ? 'translate-y-0 opacity-100' : '-mt-3 h-0 -translate-y-2 overflow-hidden opacity-0')}>
        <div className="space-y-2 border-t border-line pt-3 text-xs md:text-sm">
          {rows.map(([k, val, tone]) => <Row key={k} label={k} tone={tone}>{val}</Row>)}
        </div>
      </div>
    </MotionCard>
  );
}

const EMPTY_IMAGE = '/images/empty.png';

export interface DexRouteListProps {
  cards: RouteCard[];
  token: { symbol: string; logo: string };
  state: 'ready' | 'loading' | 'empty';
  selectedKey: string | null;
  onSelect: (key: string) => void;
  /** The list just appeared in a panel already showing: its first cards fade up too. */
  enter?: boolean;
  /** The quote timer, on the picked card. */
  timer?: React.ReactNode;
  timeText: string;
  rows: (c: RouteCard) => RowData[];
  warn: (c: RouteCard) => React.ReactNode;
}

/** The live route column: desktop, every route in a column as tall as the panel's left side, scrolling inside it; phones,
 *  the picked route alone. Loading shows the skeleton card, no route the empty card. */
export function DexRouteList({ cards, token, state, selectedKey, onSelect, enter, timer, timeText, rows, warn }: DexRouteListProps) {
  const first = cards[0]?.key;
  const phone = usePhone();
  const opened = (): Set<string> => new Set(phone ? cards.map((o) => o.key) : [selectedKey ?? first].filter((k): k is string => !!k));
  const [expanded, setExpanded] = React.useState<Set<string>>(opened);
  React.useLayoutEffect(() => { setExpanded(opened()); }, [first]); // eslint-disable-line react-hooks/exhaustive-deps
  const toggle = (key: string) => {
    setExpanded((cur) => {
      if (!phone) return cur.has(key) ? new Set() : new Set([key]);
      const next = new Set(cur);
      if (next.has(key)) next.delete(key); else next.add(key);
      return next;
    });
    reveal(key);
  };
  const list = React.useRef<HTMLDivElement>(null);
  const edge = useScrollFade(list);
  const reduced = useReducedMotion();
  const reveal = (key: string) => setTimeout(() => {
    const box = list.current;
    const cellEl = box?.querySelector<HTMLElement>(`[data-route="${CSS.escape(key)}"]`);
    if (box && cellEl && box.scrollHeight > box.clientHeight) box.scrollTo({ top: cellEl.offsetTop, behavior: reduced ? 'auto' : 'smooth' });
  }, DUR.panel * 1000);
  const mounted = useMounted() || !!enter;
  const top = cards.find((o) => o.key === selectedKey)?.key ?? first;
  const cell = (key: React.Key, i: number, child: React.ReactNode, picked = false, hidden = false) => (
    <motion.div key={key} data-route={key} variants={picked ? undefined : fade} className={'h-fit w-full shrink-0 ' + (hidden ? 'max-lg:hidden' : '')}>
      <motion.div {...(mounted ? listItem(i) : {})}>{child}</motion.div>
    </motion.div>
  );
  const cellAll = 'col-start-1 row-start-1';
  return (
    <div className="grid w-full lg:flex lg:h-full lg:flex-col lg:items-start">
      <div aria-hidden className={cn(cellAll, 'invisible w-full lg:hidden')}><RouteOptionSkeleton open /></div>
      {state === 'empty' ? (
        <motion.div variants={fade} className={cn(cellAll, 'w-full lg:h-full')} {...(mounted ? listItem(0) : {})}>
          <Card className="h-full cursor-auto flex-col items-center justify-center gap-3 text-center">
            {/* eslint-disable-next-line @next/next/no-img-element */}
            <img src={EMPTY_IMAGE} alt="" width={80} height={80} />
            <p className="text-xl font-semibold">No routes found</p>
            <p className="text-sm font-normal text-secondary">No route can swap this amount right now. Try a smaller amount or another token.</p>
          </Card>
        </motion.div>
      ) : (
        <motion.div ref={edge.ref} layoutScroll className={cn(cellAll, 'no-scrollbar relative flex w-full flex-col gap-4 lg:h-full lg:overflow-y-auto', edge.fade)}>
          {state === 'loading'
            ? [cell('s1', 0, <RouteOptionSkeleton open />), cell('s2', 1, <RouteOptionSkeleton />, false, true)]
            : cards.map((c, i) =>
                cell(
                  c.key,
                  i,
                  <DexRouteOption
                    card={c}
                    token={token}
                    layoutId={selectedKey === c.key ? dexRouteLayoutId(c.key) : undefined}
                    isSelected={selectedKey === c.key}
                    timer={selectedKey === c.key ? timer : undefined}
                    arrive="rise"
                    isExpanded={expanded.has(c.key)}
                    onSelect={(key) => { onSelect(key); reveal(key); }}
                    onExpand={toggle}
                    timeText={timeText}
                    rows={rows(c)}
                    warn={warn(c)}
                  />,
                  selectedKey === c.key,
                  c.key !== top,
                ),
              )}
        </motion.div>
      )}
    </div>
  );
}
