'use client';
// DEX prototype, swap part: the live amount card (src/components/design/AmountCard.tsx, class for class) with one change in
// its top row. While the DEX balance holds none of the From token the row reads as the live one: Balance and Max (the
// wallet). Once it holds some, the balance becomes one choice of the two places with what each holds, "Wallet 1,204.6" and
// "DEX balance 25.41": the picked one is what Max fills and the checks read, and the swap pays back to it.
import * as React from 'react';
import { motion } from 'motion/react';
import { Card } from '@/components/ui/card';
import { Avatar } from '@/components/ui/avatar';
import { SWAPIC_LOGO } from '@/components/design/swapic-logo';
import { cn } from '@/lib/cn';
import { T, tw } from '@/lib/motion';
import { isAmountText, NOT_AMOUNT_KEYS } from '@/lib/money';
import type { Place } from '../store';

export interface PlaceChoice {
  value: Place;
  onChange: (p: Place) => void;
  /** What each place holds of the From token, formatted. */
  wallet: string;
  dex: string;
}

/** The wallet or the DEX balance, each with what it holds; the picked one carries the pill (it slides between them). */
function PlaceSwitch({ value, onChange, wallet, dex }: PlaceChoice) {
  const item = (p: Place, label: React.ReactNode, amount: string) => {
    const on = value === p;
    return (
      <button
        key={p}
        type="button"
        role="radio"
        aria-checked={on}
        data-place={p}
        onClick={() => onChange(p)}
        className={cn('relative flex h-5 shrink-0 items-center gap-x-1 whitespace-nowrap rounded-full px-2', tw.quick, tw.press, on ? 'text-secondary' : 'text-secondary hover:text-white')}
      >
        {on && <motion.span layoutId="dex-place-pill" className="absolute inset-0 rounded-full bg-white/[0.08] ring-1 ring-inset ring-white/[0.12]" style={{ borderRadius: 9999 }} transition={T.big} />}
        <span className="relative">{label}</span>
        <span className={cn('relative', on && 'text-white')}>{amount}</span>
      </button>
    );
  };
  return (
    <div role="radiogroup" aria-label="Pay from" className="flex min-w-0 items-center gap-x-0.5">
      {item('wallet', 'Wallet', wallet)}
      {item('dex', <>DEX<span className="max-md:hidden"> balance</span></>, dex)}
    </div>
  );
}

export interface DexAmountCardProps {
  token: { logo: string; chainLogo: string };
  amountText: string;
  onAmountText: (text: string) => void;
  usdText: string | null;
  /** The wallet's balance alone (the live row); with `choice` the two places instead. Neither: no wallet connected. */
  balanceText?: string;
  choice?: PlaceChoice;
  onMax?: () => void;
  /** The yellow note in the dollar line's place. */
  message?: string;
}

export function DexAmountCard({ token, amountText, onAmountText, usdText, balanceText, choice, onMax, message }: DexAmountCardProps) {
  const max = (
    <button
      type="button"
      onClick={() => onMax?.()}
      className={'shrink-0 rounded-full bg-white/[0.08] px-2.5 py-0.5 text-xs font-medium text-white hover:bg-white/[0.14] disabled:opacity-40 ' + tw.quick + ' ' + tw.press}
    >
      Max
    </button>
  );
  return (
    <Card className="mt-3 cursor-auto flex-col items-stretch gap-3 p-4 first:mt-0 md:mt-4 md:p-5 md:first:mt-0 md:short:mt-3 md:short:gap-2 md:short:py-4 md:tiny:gap-1.5 md:tiny:py-3 md:short:first:mt-0">
      <div className="flex w-full items-center justify-between gap-3 text-xs font-medium md:text-sm">
        <p className="text-secondary">Send</p>
        {choice ? (
          <div className="flex min-w-0 items-center gap-2 font-normal text-secondary">
            <PlaceSwitch {...choice} />
            {max}
          </div>
        ) : (
          balanceText !== undefined && (
            <div className="flex min-w-0 items-center gap-2 font-normal text-secondary">
              <span className="truncate">Balance <span className="text-white">{balanceText}</span></span>
              {max}
            </div>
          )
        )}
      </div>
      <div className="flex w-full items-center gap-3 md:gap-4">
        <div className="relative shrink-0">
          <Avatar src={token.logo} className="h-9 w-9 md:h-12 md:w-12" />
          <Avatar src={token.chainLogo} className={'absolute -bottom-1 -right-1 h-4 w-4 ring-2 ring-[#18181a] md:h-5 md:w-5' + (token.chainLogo === SWAPIC_LOGO ? ' bg-black p-0.5' : '')} />
        </div>
        <div className="flex min-w-0 flex-1 flex-col">
          <input
            type="text"
            inputMode="decimal"
            autoComplete="off"
            placeholder="Enter amount"
            value={amountText}
            onKeyDown={(e) => { if (NOT_AMOUNT_KEYS.has(e.key)) e.preventDefault(); }}
            onChange={(e) => { const t = e.target.value.replace(',', '.'); if (t.length <= 15 && isAmountText(t)) onAmountText(t); }}
            className="h-8 w-full bg-transparent text-primary outline-none placeholder:text-lg placeholder:font-normal placeholder:text-faint md:placeholder:text-xl"
          />
          <p className="min-h-4 text-xs font-normal leading-4 md:min-h-5 md:text-sm md:leading-5">
            {message ? (
              <span key={message} className="block animate-slide-in-from-top text-warn">{message}</span>
            ) : (
              <span className="text-secondary">{usdText ?? (amountText ? '' : '$0.00')}</span>
            )}
          </p>
        </div>
      </div>
    </Card>
  );
}
