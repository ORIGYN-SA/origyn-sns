'use client';
// DEX samples, round two, direction C ("Tidy B"), trade side: the parts its screens share. C keeps every number B shows, at
// B's density and in B's two columns, regrouped: one idea per card, every card with a title row (title left, at most one
// short value or quiet action right), rows and hairlines inside a card instead of more boxes, and "which money" (your
// wallet or the DEX balance) as the Wallet | DEX balance switch in the top row of the card it belongs to.
import * as React from 'react';
import { Card } from '@/components/ui/card';
import { Avatar } from '@/components/ui/avatar';
import { MarkAfterSymbol } from '@/components/ui/token-marks';
import { statCard } from '@/components/design/stat-card';
import { QUIET } from '@/components/ui/styles';
import { TokenAvatar } from '@/components/orders/TokenAvatar';
import { ArrowsUpDownIcon, ChevronDownIcon, ClockIcon } from '@/components/icons';
import { markOf } from '@/lib/token-marks';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { FeeChip, PairLogos, Segmented } from '../shell';
import { fmt, type DexRoute, type DexToken, type QuoteHop } from '../data';
import { hopIn, hopOut, slippageText, type Place, type RouteView } from '../trade/fixtures';
import { CustomField, DeadlineField, ICP_LOGO, SlipPresets, sideOf, uiToken, type Slippage } from '../trade/parts';
import { routeWords } from './fixtures';

// ---------------------------------------------------------------- layout

/** The panel: the Pool page's Box, up to 1204 px wide (B's classes). */
export const FRAME = 'flex h-full flex-col gap-6 overflow-x-hidden md:h-fit md:w-full md:max-w-[1204px]';
/** From lg two columns that end at the same height (B's swap classes). */
export const COLUMNS = 'flex w-full flex-col gap-6 lg:flex-row lg:items-stretch lg:gap-x-12';
export const LEFT = 'flex w-full min-w-0 flex-col gap-y-4 lg:w-[482px] lg:shrink-0';
export const RIGHT = 'flex w-full min-w-0 flex-col gap-y-4';

/** A card: the Pool page's stats card. */
export const CARD = statCard;
/** A card's title. */
export const CARD_TITLE = 'text-base font-medium text-white';
/** A small quiet button in a row (Edit) and the quiet button of a title row (New position, Swap). */
export const QUIET_SM = cn(QUIET, 'h-7 shrink-0 px-2.5 text-xs');
export const QUIET_MD = cn(QUIET, 'h-10 shrink-0 cursor-pointer whitespace-nowrap px-4 text-sm');

/** BoxHeader's Back as the app's panels draw it: fades on hover, sinks a little when pressed. */
export const BACK = '[&_button]:transition [&_button]:duration-100 [&_button:hover]:opacity-70 [&_button:active]:scale-[0.97] motion-reduce:[&_button:active]:scale-100';

/** A card's title row: the title left, one short value or quiet action right. */
export function CardTitle({ title, right, className }: { title: React.ReactNode; right?: React.ReactNode; className?: string }) {
  return (
    <div className={cn('flex min-h-7 items-center justify-between gap-3', className)}>
      <div className={cn(CARD_TITLE, 'flex min-w-0 items-center gap-x-2')}>{title}</div>
      {right !== undefined && <div className="flex shrink-0 items-center gap-x-2 text-sm text-secondary">{right}</div>}
    </div>
  );
}

/** A details row in the live InfoRow look; a row may end with a quiet action (Edit). Every row is 28 px, the live Rows'
 *  pitch, so a row with a button keeps the same gap. */
export function DetailRow({ k, children, tone, action }: { k: string; children: React.ReactNode; tone?: 'warn'; action?: React.ReactNode }) {
  return (
    <div className="flex min-h-7 items-center justify-between gap-3 text-sm">
      <span className="shrink-0 text-secondary">{k}</span>
      <span className="flex min-w-0 items-center justify-end gap-x-2 text-right">
        <span className={cn('flex min-w-0 items-center justify-end gap-x-1 font-semibold [overflow-wrap:anywhere]', tone === 'warn' ? 'text-warn' : 'text-white')}>{children}</span>
        {action}
      </span>
    </div>
  );
}

/** "6 sec", with the live route card's clock. */
export const Time = ({ text }: { text: string }) => (
  <span className="flex items-center gap-x-1 whitespace-nowrap text-sm text-secondary">
    <ClockIcon width={16} height={16} />
    {text}
  </span>
);

// ---------------------------------------------------------------- which money

const PLACES: { value: Place; label: string }[] = [
  { value: 'wallet', label: 'Wallet' },
  { value: 'dex', label: 'DEX balance' },
];

/** Your wallet or the DEX balance: the shell's switch, in the top row of the card it belongs to. */
export const WhichMoney = ({ id, value, onChange }: { id: string; value: Place; onChange: (p: Place) => void }) => (
  <Segmented id={id} items={PLACES} value={value} onChange={onChange} />
);

/** A card's top row with the switch: one line from md; on phones the switch sits under the title (the two do not fit). */
export function MoneyTitle({ title, id, place, onPlace }: { title: string; id: string; place: Place; onPlace: (p: Place) => void }) {
  return (
    <div className="flex w-full flex-col items-start gap-2 md:flex-row md:items-center md:justify-between md:gap-3">
      <p className={cn(CARD_TITLE, 'leading-6')}>{title}</p>
      <WhichMoney id={id} value={place} onChange={onPlace} />
    </div>
  );
}

// ---------------------------------------------------------------- amount cards

/** The token button inside an amount card: the logo with the ICP badge, the symbol (and its tick), a chevron. */
export function TokenButton({ t }: { t: DexToken }) {
  const u = uiToken(t);
  const mark = markOf(u);
  return (
    <button
      type="button"
      className={cn('flex h-10 shrink-0 items-center gap-x-2 rounded-full border border-line bg-white/[0.06] pl-1.5 pr-3 text-base font-semibold leading-6 text-white hover:bg-white/10', tw.quick, tw.press)}
    >
      <span className="relative shrink-0">
        <Avatar src={t.logo} alt="" className="h-7 w-7" />
        <Avatar src={ICP_LOGO} alt="" className="absolute -bottom-0.5 -right-0.5 h-3.5 w-3.5 ring-2 ring-[#18181a]" />
      </span>
      <span className="whitespace-nowrap">{t.symbol}</span>
      {mark === 'verified' && <MarkAfterSymbol mark={mark} symbol={t.symbol} chainName="ICP" size={16} />}
      <ChevronDownIcon width={16} height={16} className="shrink-0 text-secondary" />
    </button>
  );
}

/** You pay or You receive: the live AmountCard's card, laid out as the swap people know: the switch in the top row, the
 *  amount with the token button beside it, then its dollars and the balance (and Max on the side you pay). Typing in it
 *  makes it the exact side (`onType`); the other side's title says "about". A note (not enough) takes the dollars' place. */
export function AmountField({ title, id, place, onPlace, token, amountText, usdText, balanceText, onMax, message, onType }: {
  title: string;
  id: string;
  place: Place;
  onPlace: (p: Place) => void;
  token: DexToken;
  amountText: string;
  usdText: string;
  balanceText: string;
  onMax?: () => void;
  message?: string;
  onType?: () => void;
}) {
  return (
    <Card className="cursor-auto flex-col items-stretch gap-3 p-4 md:p-5">
      <MoneyTitle title={title} id={id} place={place} onPlace={onPlace} />
      <div className="flex w-full items-center gap-3">
        <input
          type="text"
          inputMode="decimal"
          autoComplete="off"
          readOnly
          value={amountText}
          onFocus={onType}
          aria-label={title}
          className="h-10 w-full min-w-0 flex-1 bg-transparent text-primary outline-none"
        />
        <TokenButton t={token} />
      </div>
      <div className="flex w-full items-center justify-between gap-3 text-xs font-normal leading-4 md:text-sm md:leading-5">
        {message ? <span key={message} className="min-w-0 animate-slide-in-from-top text-warn">{message}</span> : <span className="text-secondary">{usdText}</span>}
        <span className="flex min-w-0 shrink-0 items-center gap-2 text-secondary">
          <span className="truncate">Balance <span className="text-white">{balanceText}</span></span>
          {onMax && (
            <button type="button" onClick={onMax} className={cn('shrink-0 rounded-full bg-white/[0.08] px-2.5 py-0.5 text-xs font-medium text-white hover:bg-white/[0.14]', tw.quick, tw.press)}>
              Max
            </button>
          )}
        </span>
      </div>
    </Card>
  );
}

/** The flip between You pay and You receive: the live switch button, as the live panel draws it with the cards stacked. */
export const FlipButton = () => (
  <div
    aria-label="Flip"
    className={cn(
      'group absolute inset-0 z-20 m-auto flex h-9 w-9 cursor-pointer items-center justify-center rounded-full border border-line bg-[#101012] text-white hover:border-line-strong md:h-10 md:w-10',
      'transition-[transform,border-color] active:scale-90 motion-reduce:transition-none',
      tw.panel,
      'hover:rotate-180',
    )}
  >
    <ArrowsUpDownIcon width={20} height={20} />
  </div>
);

/** A side of the review: the token, the amount and its dollars (the live SideBlock's look, its label in the title row). */
export function SideAmount({ t, amount, amountText }: { t: DexToken; amount: number; amountText: string }) {
  const side = sideOf(t, amount);
  return (
    <div className="flex w-full items-center gap-4">
      <TokenAvatar side={side} />
      <div className="min-w-0 flex-1">
        <p className="text-xl font-semibold leading-7 text-white [overflow-wrap:anywhere] md:text-2xl md:leading-8">{amountText} {t.symbol}</p>
        <p className="text-sm text-secondary">{side.usdText} · ICP</p>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- slippage and deadline

/** Slippage and Deadline as two details rows, each with Edit: it opens B's presets and Custom, or the minutes, in place. */
export function SettingsRows({ slip, id }: { slip: Slippage; id: string }) {
  const [open, setOpen] = React.useState<'slippage' | 'deadline' | null>(null);
  const edit = (which: 'slippage' | 'deadline') => (
    <button type="button" aria-expanded={open === which} onClick={() => setOpen((o) => (o === which ? null : which))} className={cn(QUIET_SM, tw.quick)}>
      {open === which ? 'Done' : 'Edit'}
    </button>
  );
  return (
    <div className="flex flex-col">
      <DetailRow k="Slippage" action={edit('slippage')}>{slippageText(slip.bps, slip.auto)}</DetailRow>
      {open === 'slippage' && (
        <div className="flex flex-wrap items-center justify-end gap-2 pb-2 pt-1">
          <SlipPresets id={`${id}-slip`} slip={slip} />
          <CustomField slip={slip} className="w-[104px]" />
        </div>
      )}
      <DetailRow k="Deadline" action={edit('deadline')}>{slip.deadline || '0'} min</DetailRow>
      {open === 'deadline' && (
        <div className="flex justify-end pb-1 pt-1">
          <DeadlineField slip={slip} className="w-[128px]" />
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- the route

/** A token on the route: its logo on the line, the symbol and dollars, the amount at that point. */
function TokenStop({ t, amount }: { t: DexToken; amount: number }) {
  return (
    <div className="relative flex items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-x-3">
        <TokenAvatar side={sideOf(t, amount)} size="h-9 w-9" badge="h-4 w-4" />
        <div className="min-w-0">
          <p className="text-sm font-semibold text-white">{t.symbol}</p>
          {t.priced && <p className="text-xs text-secondary">{fmt.usd(amount * t.priceUsd)}</p>}
        </div>
      </div>
      <p className="whitespace-nowrap text-sm font-semibold text-white md:text-base">{fmt.tokenAmount(amount, t)}</p>
    </div>
  );
}

/** A minus sign, not a hyphen, before a number (as the other routes write their difference). */
const minus = (text: string) => text.replace(/^-/, '\u2212');

/** A pool on the route, between the token it takes and the token it gives: its two logos on the line, the pair, the fee
 *  tier and the TVL (and, when the trade moves the price a lot, how much this pool moves it). No box: a row on the line. */
function PoolStop({ hop, impactBps }: { hop: QuoteHop; impactBps?: number }) {
  const p = hop.pool;
  return (
    <div className="relative flex items-center gap-x-3 py-4">
      <div className="flex w-9 shrink-0 justify-center"><PairLogos a={p.base} b={p.quote} size="h-5 w-5" /></div>
      <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs md:text-sm">
        <span className="flex min-w-0 items-center gap-x-2">
          <span className="truncate font-medium text-white">{p.base.symbol} / {p.quote.symbol}</span>
          <FeeChip fee={p.fee} className="h-5 shrink-0 px-1.5" />
        </span>
        <span className="flex items-center gap-x-3 whitespace-nowrap text-secondary">
          {impactBps !== undefined && <span className="font-medium text-warn">{minus(fmt.pct(-impactBps / 100))}</span>}
          <span>TVL <span className="font-medium text-white">{fmt.usd(p.tvlUsd)}</span></span>
        </span>
      </div>
    </div>
  );
}

/** The route as one line: token, pool, token, pool, token (1 to 4 pools). */
export function RouteLine({ route, warn }: { route: DexRoute; warn?: boolean }) {
  const perHop = warn ? route.priceImpactBps / route.hops.length : undefined;
  const last = route.hops[route.hops.length - 1]!;
  return (
    <div className="relative flex flex-col">
      <span aria-hidden className="absolute bottom-[18px] left-[17px] top-[18px] w-[2px] bg-white/10" />
      {route.hops.map((h, i) => (
        <React.Fragment key={i}>
          <TokenStop t={h.tokenIn} amount={hopIn(h)} />
          <PoolStop hop={h} impactBps={perHop} />
        </React.Fragment>
      ))}
      <TokenStop t={last.tokenOut} amount={hopOut(last)} />
    </div>
  );
}

/** The routes not drawn, as plain rows: the path in words, what it gives (or costs) and its difference to the best. A click
 *  draws it instead. */
export function OtherRoutes({ views, picked, onPick, token }: { views: RouteView[]; picked: string; onPick: (k: string) => void; token: DexToken }) {
  const others = views.filter((v) => v.key !== picked);
  if (!others.length) return null;
  return (
    <div className="flex flex-col border-t border-line pt-3">
      <p className="pb-1 text-sm font-medium text-secondary">Other routes</p>
      {others.map((v) => (
        <button
          key={v.key}
          type="button"
          onClick={() => onPick(v.key)}
          className={cn('-mx-3 flex flex-wrap items-center justify-between gap-x-4 gap-y-0.5 rounded-xl px-3 py-1.5 text-left text-sm hover:bg-white/[0.05]', tw.quick, tw.pressRow)}
        >
          <span className="min-w-0 text-white">{routeWords(v.route)}</span>
          <span className="ml-auto flex shrink-0 items-center gap-x-3 whitespace-nowrap">
            <span className="font-semibold text-white">{v.amountText} <span className="font-normal text-secondary">{token.symbol}</span></span>
            {v.diffText ? (
              <span className="min-w-12 text-right text-secondary">{v.diffText}</span>
            ) : (
              <span className="rounded-full bg-primary-buttons px-2 py-0.5 text-xs font-medium text-white">Best price</span>
            )}
          </span>
        </button>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- the price chart

