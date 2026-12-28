'use client';
// DEX samples, trade area: the parts both directions' swap screens share. The route card and its list are the live
// RouteOption.tsx and RouteOptionsList.tsx class for class, with the DEX quote in them: the route box (token logos with each
// pool's fee tier, "via Swapic") takes the gas box's place, and the details say minimum received, price impact and LP fees.
// The slippage settings, the Pay from and Receive at chips (the live ReceiveAt chip's look) and the quote timer (the live
// CountdownLabel's look, standing still) are drawn here too. Owned by the trade agent.
import * as React from 'react';
import { motion } from 'motion/react';
import { Settings } from 'lucide-react';
import type { LucideProps } from 'lucide-react';
import { MotionCard } from '@/components/motion/parts';
import { heroSize } from '@/components/ui/amount-size';
import { FIELD, NOTE_YELLOW } from '@/components/ui/styles';
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { useScrollFade } from '@/components/ui/use-scroll-fade';
import type { UiToken } from '@/components/ui/token-types';
import type { SideView, StepView } from '@/components/orders/types';
import { ChevronDownIcon, ClockIcon, WarningIcon } from '@/components/icons';
import { ICP_CHAIN } from '@/config';
import { cn } from '@/lib/cn';
import { T, pressCard, tw, usePhone } from '@/lib/motion';
import { FeeChip, Segmented, TokenLogo } from '../shell';
import { feeLabel, fmt, priceText, type DexQuote, type DexRoute, type DexToken } from '../data';
import { slippageText, type Place, type RouteView } from './fixtures';

/** The ICP chain's logo: the badge on every DEX token (the live cards show each token's chain there). */
export const ICP_LOGO = '/images/logo/chains-logos/icp.svg';

/** A DEX token as the live token card draws it (an ICP ledger token; ICP itself gets the tick, as the app gives it). */
export const uiToken = (t: DexToken): UiToken => ({
  key: `${ICP_CHAIN}|${t.ledger}`,
  chain: ICP_CHAIN,
  chainId: 0,
  chainName: 'ICP',
  chainLogo: ICP_LOGO,
  chain_type: 'ICP',
  address: t.ledger,
  canisterId: t.ledger,
  symbol: t.symbol,
  name: t.name,
  logo: t.logo,
  decimals: t.decimals,
  // no price known: no dollar value shown (never $0.00)
  priceUsd: priceText(t),
  verified: true,
});

/** A side of a review (You pay, You get), with the ICP badge. */
export const sideOf = (t: DexToken, amount: number): SideView => ({
  symbol: t.symbol,
  logo: t.logo,
  chain: 'ICP',
  chainLogo: ICP_LOGO,
  amountText: `${fmt.tokenAmount(amount, t)} ${t.symbol}`,
  usdText: t.priced ? fmt.usd(amount * t.priceUsd) : '',
});

/** The gear, from the one icon set's library at its stroke. */
export const GearIcon = (p: LucideProps) => <Settings size={20} strokeWidth={1.75} aria-hidden {...p} />;

// ---------------------------------------------------------------- small parts

/** The quote timer (the live CountdownLabel, class for class), standing at one number on a sample board. */
export const TimerPill = ({ seconds }: { seconds: number }) => (
  <span data-testid="quote-timer" className="inline-flex h-7 items-center gap-x-1.5 whitespace-nowrap rounded-full bg-white/10 px-3 text-xs font-medium text-secondary">
    Updates in
    <span className="relative inline-flex min-w-[2.2em] justify-end tabular-nums text-white">{seconds}s</span>
  </span>
);

/** "via Swapic" with the mark (the live route card's Route row). */
export const ViaSwapic = () => (
  <span className="inline-flex shrink-0 items-center gap-x-1 font-medium text-white">
    <span className="font-normal text-secondary">via</span> Swapic
    {/* eslint-disable-next-line @next/next/no-img-element */}
    <img src={SWAPIC_LOGO} alt="" width={14} height={14} className="h-3.5 w-3.5" />
  </span>
);

/** The route as token logos with each pool's fee tier between them: ICP 0.05% ckUSDC 0.05% ckBTC. */
export function RoutePath({ route, size = 'h-5 w-5', symbols }: { route: DexRoute; size?: string; symbols?: boolean }) {
  const first = route.hops[0]!.tokenIn;
  const token = (t: DexToken) => (
    <span className="flex shrink-0 items-center gap-x-1.5">
      <TokenLogo t={t} size={size} />
      {symbols && <span className="font-medium text-white">{t.symbol}</span>}
    </span>
  );
  // phones: no lines between the logos and the chips, so four pools still fit beside "via Swapic"
  const line = <span aria-hidden className="h-px w-1.5 shrink-0 bg-white/20 max-md:hidden" />;
  return (
    <span className="flex min-w-0 items-center gap-x-1 md:gap-x-1.5" aria-label={[first.symbol, ...route.hops.map((h) => `${feeLabel(h.fee)} ${h.tokenOut.symbol}`)].join(' ')}>
      {token(first)}
      {route.hops.map((h, i) => (
        <React.Fragment key={i}>
          {line}
          <FeeChip fee={h.fee} className="h-5 shrink-0 px-1.5" />
          {line}
          {token(h.tokenOut)}
        </React.Fragment>
      ))}
    </span>
  );
}

/** The route box: where the live card has its gas box, the path through the pools and Swapic as the provider. */
export const RouteBox = ({ route, className }: { route: DexRoute; className?: string }) => (
  <div className={cn('flex w-full items-center justify-between gap-3 whitespace-nowrap rounded-2xl bg-inset px-3 py-2.5 text-xs md:px-4 md:text-sm', className)}>
    <RoutePath route={route} />
    <ViaSwapic />
  </div>
);

/** The yellow box (the live NoCoinBox look): a warning and its number. */
export const WarnBox = ({ label, value, className }: { label: string; value: string; className?: string }) => (
  <div className={cn('flex w-full items-center justify-between gap-3 rounded-2xl px-3 py-2.5 text-xs font-medium text-warn md:px-4 md:text-sm', NOTE_YELLOW, className)}>
    <span className="flex items-center gap-x-1.5">
      <WarningIcon width={16} height={16} className="shrink-0" />
      {label}
    </span>
    <span className="font-semibold">{value}</span>
  </div>
);

/** The active pill of a row of pills (the pool chart's SlidingPill): one element that slides to the pill picked. */
export function SlidingPill({ id }: { id: string }) {
  return <motion.span layoutId={id} className="absolute inset-0 rounded-full bg-white/[0.14]" style={{ borderRadius: 9999 }} transition={T.big} />;
}

/** The chart's timeframe pills (the pool chart's, class for class). */
export function Pills<V extends string>({ id, items, value, onChange }: { id: string; items: readonly V[]; value: V; onChange: (v: V) => void }) {
  return (
    <div className="flex items-center gap-2.5">
      {items.map((t) => (
        <span
          key={t}
          onClick={() => onChange(t)}
          className={cn(
            'relative flex h-8 w-8 cursor-pointer items-center justify-center rounded-full text-center text-xs',
            tw.quick,
            tw.pressIcon,
            t === value ? 'font-medium text-white' : 'bg-white/[0.06] text-secondary hover:bg-white/10',
          )}
        >
          {t === value && <SlidingPill id={id} />}
          <span className="relative">{t}</span>
        </span>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- route card

/** One details row (the live route card's Row). */
export const Row = ({ label, children, tone }: { label: string; children: React.ReactNode; tone?: 'warn' }) => (
  <div className="flex items-center justify-between gap-3 whitespace-nowrap">
    <span className="shrink-0 font-normal text-secondary">{label}</span>
    <span className={cn('min-w-0 truncate font-medium', tone === 'warn' ? 'text-warn' : 'text-white')}>{children}</span>
  </div>
);
export type RowData = [string, React.ReactNode, 'warn'?];

const Time = ({ text, className }: { text: string; className?: string }) => (
  <span className={cn('items-center gap-x-1 whitespace-nowrap font-normal text-secondary', className)}>
    <ClockIcon width={16} height={16} />
    {text}
  </span>
);

export interface DexRouteCardProps {
  view: RouteView;
  /** The token received (exact input) or paid (exact output): its logo and symbol. */
  token: DexToken;
  /** "You get about" or "You pay about". */
  heroLabel?: string;
  /** Blue pills (Best price); a route that is not the best shows its difference to it instead. */
  tags: string[];
  selected: boolean;
  expanded: boolean;
  /** The review page's look: always open, no chevron, not clickable. */
  review?: boolean;
  onSelect?: () => void;
  onExpand?: () => void;
  timer?: React.ReactNode;
  /** "6 sec" */
  timeText: string;
  rows: RowData[];
  /** Under the route box: the yellow box of a high price impact. */
  warn?: React.ReactNode;
  /** The card fills its column (one route beside a taller left column): the details sit at the bottom. */
  fill?: boolean;
}

/** The live route card (RouteOption.tsx), class for class, with a DEX route. */
export function DexRouteCard({ view: v, token, heroLabel = 'You get about', tags, selected, expanded, review, onSelect, onExpand, timer, timeText, rows, warn, fill }: DexRouteCardProps) {
  const open = review || expanded;
  return (
    <MotionCard
      onClick={review ? undefined : onSelect}
      whileTap={review ? undefined : pressCard}
      transition={{ default: T.hover, layout: T.big }}
      className={cn(
        'w-full flex-col items-start justify-between gap-3 overflow-hidden p-4 md:p-5',
        tw.quick,
        !review && cn('cursor-pointer', selected ? 'hover:border-blue-400' : 'hover:border-line-strong'),
        !review && !selected ? 'cursor-pointer' : 'bg-highlighted-card',
        selected ? 'border-blue-600' : 'border-line',
        fill && 'lg:h-full lg:justify-start',
      )}
    >
      <div className="flex w-full flex-wrap items-center gap-2">
        {tags.map((tag) => (
          <span key={tag} className="whitespace-nowrap rounded-full bg-primary-buttons px-2.5 py-1 text-xs font-medium text-white">
            {tag}
          </span>
        ))}
        {v.diffText && <span className="whitespace-nowrap rounded-full bg-white/[0.06] px-2.5 py-1 text-xs font-medium text-secondary">{v.diffText}</span>}
        <div className="ml-auto flex shrink-0 items-center gap-x-2">
          {timer}
          {!review && (
            <button
              aria-label={expanded ? 'Hide details' : 'Show details'}
              onClick={(e) => { e.stopPropagation(); onExpand?.(); }}
              className={cn('flex h-8 w-8 items-center justify-center rounded-full bg-white/[0.06] transition hover:bg-white/10', tw.panel, tw.pressIcon, expanded && 'rotate-180')}
            >
              <ChevronDownIcon width={16} height={16} />
            </button>
          )}
        </div>
      </div>
      <div className="flex w-full items-center justify-between gap-x-3">
        <div className="flex min-w-0 items-center gap-x-3">
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src={token.logo} alt="" className="h-10 w-10 shrink-0 rounded-full object-contain lg:h-12 lg:w-12" />
          <div className="flex min-w-0 flex-col">
            <span className="text-xs font-normal text-secondary">{heroLabel}</span>
            <p className="flex min-w-0 items-baseline gap-x-1.5 whitespace-nowrap font-semibold leading-tight">
              <span className={cn('min-w-0 whitespace-normal [overflow-wrap:anywhere]', heroSize(v.amountText))}>{v.amountText}</span>
              <span className="shrink-0 text-sm font-medium text-secondary lg:text-lg">{token.symbol}</span>
            </p>
            <span className="flex items-center gap-x-2 whitespace-nowrap text-xs font-normal text-secondary">
              {v.usdText}
              <Time text={timeText} className="flex md:hidden" />
            </span>
          </div>
        </div>
        <Time text={timeText} className="hidden text-sm md:flex" />
      </div>
      <RouteBox route={v.route} />
      {warn}
      <div className={cn('w-full transform transition-[opacity,transform]', tw.panel, open ? 'translate-y-0 opacity-100' : '-mt-3 h-0 -translate-y-2 overflow-hidden opacity-0', fill && open && 'lg:mt-auto')}>
        <div className="space-y-2 border-t border-line pt-3 text-xs md:text-sm">
          {rows.map(([k, val, tone]) => <Row key={k} label={k} tone={tone}>{val}</Row>)}
        </div>
      </div>
    </MotionCard>
  );
}

/**
 * The live route list (RouteOptionsList.tsx): every route in a column on desktop, as tall as the panel's left side and
 * scrolling inside it, fading at an edge with more behind it; the picked card starts open, the chevron opens one at a time.
 * Phones show only the picked route, open; there the chevron opens and closes each card on its own.
 */
export function DexRouteList({ views, token, picked, onPick, rows, timeText, seconds, warn }: {
  views: RouteView[];
  token: DexToken;
  picked: string;
  onPick: (key: string) => void;
  rows: (v: RouteView) => RowData[];
  timeText: string;
  seconds: number;
  warn?: React.ReactNode;
}) {
  const phone = usePhone();
  // the picked card starts open everywhere (phones show only it), so the first render is the same on the server
  const [expanded, setExpanded] = React.useState<Set<string>>(() => new Set([picked]));
  const toggle = (key: string) =>
    setExpanded((cur) => {
      if (!phone) return cur.has(key) ? new Set() : new Set([key]);
      const next = new Set(cur);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  const edge = useScrollFade<HTMLDivElement>();
  const single = views.length === 1;
  return (
    <div ref={edge.ref} className={cn('no-scrollbar relative flex w-full flex-col gap-4 lg:h-full lg:overflow-y-auto', edge.fade)}>
      {views.map((v, i) => (
        <div key={v.key} className={cn('h-fit w-full shrink-0', v.key !== picked && 'max-lg:hidden', single && 'lg:h-full')}>
          <DexRouteCard
            view={v}
            token={token}
            tags={i === 0 ? ['Best price'] : []}
            selected={v.key === picked}
            expanded={expanded.has(v.key)}
            onSelect={() => onPick(v.key)}
            onExpand={() => toggle(v.key)}
            timer={v.key === picked ? <TimerPill seconds={seconds} /> : undefined}
            timeText={timeText}
            rows={rows(v)}
            warn={warn}
            fill={single}
          />
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- slippage

export type SlipPick = 'auto' | '10' | '50' | '100' | 'custom';
export interface Slippage {
  pick: SlipPick;
  custom: string;
  deadline: string;
  /** The slippage in force, basis points. */
  bps: number;
  auto: boolean;
  set: (s: Partial<Pick<Slippage, 'pick' | 'custom' | 'deadline'>>) => void;
}

const DECIMAL = /^\d{0,2}(\.\d{0,2})?$/;

/** The swap's slippage and deadline: Auto (the quote's own, from recent moves and the trade's impact), a preset, or typed. */
export function useSlippage(quote: Pick<DexQuote, 'slippageBps'>, start: SlipPick = 'auto'): Slippage {
  const [s, setS] = React.useState({ pick: start, custom: '', deadline: '20' });
  const typed = Math.round(parseFloat(s.custom) * 100);
  const bps = s.pick === 'auto' ? quote.slippageBps : s.pick === 'custom' ? (Number.isFinite(typed) && typed > 0 ? typed : quote.slippageBps) : Number(s.pick);
  return { ...s, bps, auto: s.pick === 'auto' || (s.pick === 'custom' && !(typed > 0)), set: (p) => setS((cur) => ({ ...cur, ...p })) };
}

const PRESETS: { value: SlipPick; label: string }[] = [
  { value: 'auto', label: 'Auto' },
  { value: '10', label: '0.1%' },
  { value: '50', label: '0.5%' },
  { value: '100', label: '1%' },
];

/** The most slippage the quoter takes: 50% (5000 bps). */
export const MAX_SLIPPAGE_PCT = 50;

/** The custom slippage field: a number and the percent sign (it takes nothing above the quoter's 50%). */
export function CustomField({ slip, className }: { slip: Slippage; className?: string }) {
  return (
    <label className={cn(FIELD, 'flex h-10 items-center gap-x-1.5 px-3 text-sm', slip.pick === 'custom' && 'border-blue-600 focus-within:border-blue-600', className)}>
      <input
        type="text"
        inputMode="decimal"
        autoComplete="off"
        placeholder="Custom"
        value={slip.custom}
        onFocus={() => slip.set({ pick: 'custom' })}
        onChange={(e) => { const t = e.target.value.replace(',', '.'); if (DECIMAL.test(t) && !(parseFloat(t) > MAX_SLIPPAGE_PCT)) slip.set({ custom: t, pick: 'custom' }); }}
        className="w-full min-w-0 bg-transparent text-white outline-none placeholder:text-faint"
      />
      <span className="text-secondary">%</span>
    </label>
  );
}

/** The deadline field: minutes. */
export function DeadlineField({ slip, className }: { slip: Slippage; className?: string }) {
  return (
    <label className={cn(FIELD, 'flex h-10 items-center gap-x-1.5 px-3 text-sm', className)}>
      <input
        type="text"
        inputMode="numeric"
        autoComplete="off"
        value={slip.deadline}
        onChange={(e) => { if (/^\d{0,4}$/.test(e.target.value)) slip.set({ deadline: e.target.value }); }}
        className="w-full min-w-0 bg-transparent text-right text-white outline-none"
      />
      <span className="text-secondary">min</span>
    </label>
  );
}

/** The presets as the app's pill switch. */
export const SlipPresets = ({ id, slip }: { id: string; slip: Slippage }) => (
  <Segmented id={id} items={PRESETS} value={slip.pick} onChange={(v) => slip.set({ pick: v, ...(v !== 'custom' ? { custom: '' } : {}) })} />
);

/** The settings the gear opens (the live popover's surface): slippage, then the deadline. */
export function SlippagePanel({ slip, className }: { slip: Slippage; className?: string }) {
  return (
    <div className={cn('flex w-[320px] max-w-[calc(100vw-48px)] flex-col gap-y-4 rounded-3xl border border-line bg-[#141416] p-4 text-white', className)}>
      <div className="flex flex-col gap-y-3">
        <div className="flex items-center justify-between gap-3 text-sm">
          <span className="font-medium">Slippage</span>
          <span className="text-secondary">{slippageText(slip.bps, slip.auto)}</span>
        </div>
        <SlipPresets id="slip-presets" slip={slip} />
        <CustomField slip={slip} />
      </div>
      <div className="flex items-center justify-between gap-3 border-t border-line pt-4">
        <span className="text-sm font-medium">Deadline</span>
        <DeadlineField slip={slip} className="w-[128px]" />
      </div>
    </div>
  );
}

/** The slippage chip in the panel's header (the Receive at chip's look, a step taller): it opens the settings. */
export function SlippageChip({ slip, open, onClick }: { slip: Slippage; open: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-label={`Slippage: ${slippageText(slip.bps, slip.auto)}`}
      aria-expanded={open}
      onClick={onClick}
      className={cn(
        'flex h-8 select-none items-center gap-1.5 whitespace-nowrap rounded-full pl-3 pr-2 text-xs font-medium text-secondary hover:bg-white/10 hover:text-white',
        open ? 'bg-white/10 text-white' : 'bg-white/[0.06]',
        tw.quick,
        tw.press,
      )}
    >
      <span>Slippage</span>
      <span className="text-white">{slippageText(slip.bps, slip.auto)}</span>
      <GearIcon size={16} className={cn('shrink-0 transition-transform', tw.panel, open && 'rotate-90')} />
    </button>
  );
}

// ---------------------------------------------------------------- pay from, receive at

export const placeName = (p: Place) => (p === 'wallet' ? 'Your wallet' : 'DEX balance');

/** The wallet's calls for a swap paid from `from`: approve the input, then the swap (wallet); the swap alone (DEX balance). */
export function walletSteps(tin: DexToken, amountIn: number, from: Place): StepView[] {
  const swap: StepView = { key: 'swap', label: 'Confirm swap', sub: 'No gas, only small ledger fees', state: 'todo' };
  if (from === 'dex') return [swap];
  return [{ key: 'approve', label: `Approve ${tin.symbol}`, sub: `Lets Swapic take ${fmt.tokenAmount(amountIn, tin)} ${tin.symbol} from your wallet`, state: 'todo' }, swap];
}

/** The live review button's words (src/features/swap/review.ts): two wallet steps "Approve and swap", one "Confirm swap". */
export const reviewButton = (steps: StepView[]) => (steps.length > 1 ? 'Approve and swap' : 'Confirm swap');

/** "2 steps", "1 step". */
export const stepsText = (steps: StepView[]) => `${steps.length} ${steps.length === 1 ? 'step' : 'steps'}`;

