'use client';
// DEX samples, round two, direction C ("Tidy B"), earn side: the parts its screens share. The classes are the C trade side's
// (../c-trade/parts.tsx, copied here so each half stands alone and both read as one app): the panel and its two columns,
// the card (the Pool page's stats card) with its title row (title left, at most one short value or quiet action right), the
// section number of a flow, the details rows at the live Rows' 28 px pitch, "which money" as the Wallet | DEX balance
// switch in the top row of the card it belongs to, the tiles (Tiles.tsx, class for class), an amount field inside a card
// (the swap's amount layout: the amount with the token beside it, its dollars and the balance under it) and the wallet's
// steps (the live Steps).
import * as React from 'react';
import { Avatar } from '@/components/ui/avatar';
import { statCard } from '@/components/design/stat-card';
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { CopyButton, useCopied } from '@/components/orders/CopyButton';
import { Steps } from '@/components/orders/Steps';
import type { StepView } from '@/components/orders/types';
import { MarkAfterSymbol } from '@/components/ui/token-marks';
import { QUIET } from '@/components/ui/styles';
import { ChevronDownIcon } from '@/components/icons';
import { short } from '@/lib/copy/format';
import { cn } from '@/lib/cn';
import { tw } from '@/lib/motion';
import { isAmountText, NOT_AMOUNT_KEYS } from '@/lib/money';
import { markOf } from '@/lib/token-marks';
import { Segmented } from '../shell';
import { fmt, type DexToken } from '../data';
import { useWallets } from '@/lib/wallets';
import { uiToken } from '../trade/parts';

// ---------------------------------------------------------------- layout

/** The panel: the Pool page's Box, up to 1204 px wide (B's classes). */
export const FRAME = 'flex h-full flex-col gap-6 overflow-x-hidden md:h-fit md:w-full md:max-w-[1204px]';
/** From lg two columns that end at the same height (B's swap classes, as the C trade side). */
export const COLUMNS = 'flex w-full flex-col gap-6 lg:flex-row lg:items-stretch lg:gap-x-12';
/** BoxHeader's Back as the app's panels draw it: fades on hover, sinks a little when pressed. */
export const BACK = '[&_button]:transition [&_button]:duration-100 [&_button:hover]:opacity-70 [&_button:active]:scale-[0.97] motion-reduce:[&_button:active]:scale-100';

/** A card: the Pool page's stats card. */
export const CARD = statCard;
/** A card's title. */
export const CARD_TITLE = 'text-base font-medium text-white';
/** A small quiet button inside a row or a tile (Collect all), and the quiet button of a title row (New position, Deposit). */
export const QUIET_SM = cn(QUIET, 'h-7 shrink-0 px-2.5 text-xs');
export const QUIET_MD = cn(QUIET, 'h-10 shrink-0 cursor-pointer whitespace-nowrap px-4 text-sm');
/** A hairline between the groups of one card. */
export const HAIRLINE = 'border-t border-line pt-3';

/** Dollars with cents: $1,045.97 */
export const usd = (v: number) => fmt.usd(v, { compact: false });
/** A token amount's dollars, or nothing for a token with no USD price yet (never $0.00). */
export const usdFor = (amount: number, t: DexToken) => (t.priced ? usd(amount * t.priceUsd) : '');
/** A signed percent with a real minus: +17.3%, −11.5% */
export const signed = (v: number, digits = 1) => `${v > 0 ? '+' : v < 0 ? '−' : ''}${Math.abs(v).toFixed(digits)}%`;
/** "1 step", "3 steps" */
export const stepsText = (n: number) => `${n} ${n === 1 ? 'step' : 'steps'}`;

// ---------------------------------------------------------------- card title

/** A flow's section number before its title: 1 Pair, 2 Fee tier, 3 Price range, 4 Amounts. */
export const Num = ({ n }: { n: number }) => (
  <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-white/[0.08] text-xs font-medium text-white">{n}</span>
);

/** A card's title row: the title left (after its number in a flow), one short value or quiet action right. */
export function CardTitle({ n, title, right, className }: { n?: number; title: React.ReactNode; right?: React.ReactNode; className?: string }) {
  return (
    <div className={cn('flex min-h-7 items-center justify-between gap-3', className)}>
      <div className={cn(CARD_TITLE, 'flex min-w-0 items-center gap-x-2')}>
        {n !== undefined && <Num n={n} />}
        {title}
      </div>
      {right !== undefined && <div className="flex shrink-0 items-center gap-x-2 text-sm text-secondary">{right}</div>}
    </div>
  );
}

/** A details row in the live InfoRow look, every row 28 px (the live Rows' pitch). */
export function DetailRow({ k, children, tone }: { k: string; children: React.ReactNode; tone?: 'warn' | 'green' }) {
  return (
    <div className="flex min-h-7 items-center justify-between gap-3 text-sm">
      <span className="shrink-0 text-secondary">{k}</span>
      <span
        className={cn(
          'flex min-w-0 items-center justify-end gap-x-1 text-right font-semibold [overflow-wrap:anywhere]',
          tone === 'warn' ? 'text-warn' : tone === 'green' ? 'text-success' : 'text-white',
        )}
      >
        {children}
      </span>
    </div>
  );
}

// ---------------------------------------------------------------- which money

/** Your wallet or the DEX balance. */
export type Money = 'wallet' | 'dex';
const MONEY: { value: Money; label: string }[] = [
  { value: 'wallet', label: 'Wallet' },
  { value: 'dex', label: 'DEX balance' },
];

/** The shell's switch, Wallet | DEX balance. */
export const MoneySwitch = ({ id, value, onChange }: { id: string; value: Money; onChange: (m: Money) => void }) => (
  <Segmented id={id} items={MONEY} value={value} onChange={onChange} />
);

/** A card's top row with the switch: one line from md; on phones the switch sits under the title (the two do not fit). */
export function MoneyTitle({ n, title, id, value, onChange }: { n?: number; title: React.ReactNode; id: string; value: Money; onChange: (m: Money) => void }) {
  return (
    <div className="flex w-full flex-col items-start gap-2 md:flex-row md:items-center md:justify-between md:gap-3">
      <div className={cn(CARD_TITLE, 'flex min-w-0 items-center gap-x-2 leading-6')}>
        {n !== undefined && <Num n={n} />}
        {title}
      </div>
      <MoneySwitch id={id} value={value} onChange={onChange} />
    </div>
  );
}

/** The ICP chain's mark (a token in a wallet on ICP). */
export const ICP_MARK = '/images/logo/chains-logos/icp.svg';

/** Which account, as a details row's value: your ICP wallet (shortened, with copy) or your DEX balance. */
export function MoneyLine({ where }: { where: Money }) {
  const [copied, copy] = useCopied();
  const principal = useWallets((s) => s.icp?.principal ?? '');
  return where === 'wallet' ? (
    <>
      <Avatar src={ICP_MARK} className="h-5 w-5" />
      <span className="max-sm:hidden">Your ICP wallet</span>
      <span className="font-mono font-normal text-white">{short(principal)}</span>
      <CopyButton id="wallet" copied={copied} onCopy={copy} text={principal} />
    </>
  ) : (
    <>
      <Avatar src={SWAPIC_LOGO} className="h-5 w-5 bg-black p-0.5" />
      <span>Your DEX balance</span>
    </>
  );
}

// ---------------------------------------------------------------- tiles

// Tiles.tsx, class for class (a tile may carry one small quiet action beside its label)
const TILE = 'flex min-w-0 flex-1 flex-col justify-between gap-y-1 rounded-3xl border border-line bg-input-fields p-4 text-white md:min-h-24 md:p-5';
const TILE_LABEL = 'text-xs font-medium text-secondary md:text-sm';

export interface TileRow { label: string; value: string; sub?: string; tone?: string; action?: React.ReactNode }

/** The Pool page's tiles: label, number, a small line under it; four in a row from md, two by two on phones. A tile's
 *  action sits beside its label from md, and under its small line on a phone (a half width tile has no room beside it). */
export function Tiles({ rows }: { rows: TileRow[] }) {
  return (
    <div className="grid w-full grid-cols-2 gap-3 [&>*:last-child:nth-child(odd)]:col-span-2 md:flex">
      {rows.map((r) => (
        <div key={r.label} className={TILE}>
          <div className="flex min-h-4 items-center justify-between gap-2 md:min-h-5">
            <p className={TILE_LABEL}>{r.label}</p>
            {r.action && <div className="-my-1.5 shrink-0 max-md:hidden">{r.action}</div>}
          </div>
          <p className={cn('font-semibold md:text-xl', r.tone)}>{r.value}</p>
          {r.sub && <p className="text-xs text-secondary">{r.sub}</p>}
          {r.action && <div className="mt-2 flex md:hidden [&>*]:flex-1">{r.action}</div>}
        </div>
      ))}
    </div>
  );
}

// ---------------------------------------------------------------- amounts

/** A token beside its amount: the C trade side's token button (logo with the ICP mark, the symbol and its tick); a button
 *  with its chevron where the token can be changed, a plain pill where the flow fixed it. `dim`: the range takes none. */
export function TokenPill({ t, pick, dim, onPick }: { t: DexToken; pick?: boolean; dim?: boolean; onPick?: () => void }) {
  const mark = markOf(uiToken(t));
  const body = (
    <>
      <span className="relative shrink-0">
        <Avatar src={t.logo} alt="" className={cn('h-7 w-7', dim && 'opacity-40 grayscale')} />
        <Avatar src={ICP_MARK} alt="" className="absolute -bottom-0.5 -right-0.5 h-3.5 w-3.5 ring-2 ring-[#18181a]" />
      </span>
      <span className={cn('whitespace-nowrap', dim && 'text-secondary')}>{t.symbol}</span>
      {mark === 'verified' && !dim && <MarkAfterSymbol mark={mark} symbol={t.symbol} chainName="ICP" size={16} />}
      {pick && <ChevronDownIcon width={16} height={16} className="shrink-0 text-secondary" />}
    </>
  );
  const look = 'flex h-10 shrink-0 items-center gap-x-2 rounded-full border border-line bg-white/[0.06] pl-1.5 pr-3 text-base font-semibold leading-6 text-white';
  return pick ? <button type="button" onClick={onPick} className={cn(look, 'hover:bg-white/10', tw.quick, tw.press)}>{body}</button> : <span className={look}>{body}</span>;
}

/** One amount inside a card (an inner box, the only box a C card holds): the amount with its token beside it, then its
 *  dollars (or the yellow note in their place) and the balance it comes from with Max. `notNeeded`: the range takes none of
 *  this token, and the field says so. */
export function AmountBox({ t, text, onText, usdText, balanceText, onMax, message, notNeeded, pick, onPick }: {
  t: DexToken;
  text: string;
  onText?: (text: string) => void;
  usdText: string;
  balanceText?: string;
  onMax?: () => void;
  message?: string;
  notNeeded?: boolean;
  pick?: boolean;
  /** The token button opens the token picker. */
  onPick?: () => void;
}) {
  return (
    <div className="flex flex-col gap-y-2 rounded-2xl border border-line bg-inset p-4 transition-colors duration-100 focus-within:border-line-strong">
      <div className="flex w-full items-center gap-3">
        {notNeeded ? (
          <p className="flex h-10 min-w-0 flex-1 items-center text-lg font-normal text-secondary md:text-xl">Not needed</p>
        ) : (
          <input
            type="text"
            inputMode="decimal"
            autoComplete="off"
            aria-label={`${t.symbol} amount`}
            placeholder="Enter amount"
            value={text}
            onKeyDown={(e) => { if (NOT_AMOUNT_KEYS.has(e.key)) e.preventDefault(); }}
            onChange={(e) => { const x = e.target.value.replace(',', '.'); if (x.length <= 15 && isAmountText(x)) onText?.(x); }}
            className="h-10 w-full min-w-0 flex-1 bg-transparent text-xl font-semibold leading-7 text-white outline-none placeholder:text-lg placeholder:font-normal placeholder:text-faint md:text-2xl md:leading-8 md:placeholder:text-xl"
          />
        )}
        <TokenPill t={t} pick={pick} dim={notNeeded} onPick={onPick} />
      </div>
      <div className="flex w-full items-center justify-between gap-3 text-xs font-normal leading-4 md:text-sm md:leading-5">
        {message ? (
          <span key={message} className="min-w-0 animate-slide-in-from-top text-warn">{message}</span>
        ) : (
          <span className="text-secondary">{notNeeded ? `0 ${t.symbol}` : usdText}</span>
        )}
        {!notNeeded && balanceText !== undefined && (
          <span className="flex min-w-0 shrink-0 items-center gap-2 text-secondary">
            <span className="truncate">Balance <span className="text-white">{balanceText}</span></span>
            {onMax && (
              <button type="button" onClick={onMax} className={cn('shrink-0 rounded-full bg-white/[0.08] px-2.5 py-0.5 text-xs font-medium text-white hover:bg-white/[0.14]', tw.quick, tw.press)}>
                Max
              </button>
            )}
          </span>
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- the wallet's steps

/** What the wallet will sign, in order. */
export interface WalletStep { label: string; sub: string }

/** "In your wallet": the steps ahead, numbered (the live Steps), in a card of their own as the C review draws them. */
export function StepsCard({ steps, className }: { steps: WalletStep[]; className?: string }) {
  const views: StepView[] = steps.map((s, i) => ({ key: `w${i}`, label: s.label, sub: s.sub, state: 'todo' }));
  return (
    <div className={cn(CARD, className)}>
      <CardTitle title="In your wallet" right={stepsText(steps.length)} />
      <Steps steps={views} numbered animated />
    </div>
  );
}

/** "Lets Swapic take 100 ICP from your wallet": an approval's line. */
export const approveStep = (t: DexToken, amountText: string): WalletStep => ({ label: `Approve ${t.symbol}`, sub: `Lets Swapic take ${amountText} ${t.symbol} from your wallet` });
