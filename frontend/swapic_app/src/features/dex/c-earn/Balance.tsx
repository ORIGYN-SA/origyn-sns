'use client';
// Direction C, earn side: the DEX balance page's parts (the page itself is proto/pool/views BalanceView): Deposit |
// Withdraw, and the balance's total with a row per token.
import { cn } from '@/lib/cn';
import type { DexToken } from '../data';
import { BalanceRows, LIST, LIST_TITLE } from './Positions';
import { CardTitle, usd } from './parts';

/** Into the DEX balance from the wallet, or out of it to the wallet. */
export type MoveKind = 'deposit' | 'withdraw';
export const KINDS: { value: MoveKind; label: string }[] = [
  { value: 'deposit', label: 'Deposit' },
  { value: 'withdraw', label: 'Withdraw' },
];

/** The balance: its total, then a row per token (the list of Your positions' DEX balance card). */
export function TotalCard({ className, rows, total }: { className?: string; rows: { token: DexToken; amount: number }[]; total: number }) {
  return (
    <div className={cn(LIST, className)}>
      <div className={cn(LIST_TITLE, 'flex flex-col gap-y-2 pb-4')}>
        <CardTitle title="Total" right={`${rows.length} ${rows.length === 1 ? 'token' : 'tokens'}`} />
        <p className="text-2xl font-semibold text-white md:text-3xl">{usd(total)}</p>
      </div>
      <BalanceRows rows={rows} total={total} />
    </div>
  );
}
