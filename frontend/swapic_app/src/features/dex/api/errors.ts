import { AgentError, ErrorKindEnum, HttpErrorCode, TimeoutWaitingForResponseErrorCode } from '@icp-sdk/core/agent';
import { isLostSignerAnswer, isUserRejection } from '@/lib/wallets/rejection';

// The DEX's refusals in plain words. A ledger's own refusal is named as the ledger names it (DEX naming rules:
// ledger errors verbatim), and anything this file does not know is named by its variant, never hidden.

/** A refused DEX call: `kind` is the error's variant (Rejected, Refunded, DepositFailed, ...), `cause` the inner one. */
export class DexError extends Error {
  constructor(readonly kind: string, readonly cause: string | null, message: string, readonly raw: unknown) {
    super(message);
    this.name = 'DexError';
  }
}

type Variant = Record<string, unknown>;

const nameOf = (v: unknown): string | null => (v && typeof v === 'object' ? Object.keys(v as Variant)[0] ?? null : null);
const bodyOf = (v: unknown): unknown => (v && typeof v === 'object' ? (v as Variant)[Object.keys(v as Variant)[0] ?? ''] : undefined);

/** What a token is called on screen; the DEX names tokens by ledger. */
export type SymbolOf = (ledger: string) => string;

const ledgerText = (o: unknown): string => {
  if (o && typeof o === 'object' && 'toText' in o && typeof (o as { toText: unknown }).toText === 'function') {
    return (o as { toText(): string }).toText();
  }
  return String(o);
};

/** The DEX's reason, as one short line. */
function failureText(f: unknown, symbolOf: SymbolOf): string {
  const name = nameOf(f);
  const b = bodyOf(f) as Record<string, unknown> | undefined;
  const sym = (k = 'token') => (b && b[k] !== undefined ? symbolOf(ledgerText(b[k])) : 'this token');
  switch (name) {
    case 'InsufficientDexBalance': return `Not enough ${sym()} in your DEX balance`;
    case 'TooLittleReceived': return 'The price moved past your slippage, so nothing was swapped';
    case 'TooMuchRequested': return 'The price moved past your slippage, so nothing was swapped';
    case 'NotEnoughLiquidity': return 'The pools cannot fill this amount';
    case 'ZeroOutput':
    case 'AmountOutBelowFee': return 'Nothing would arrive after the ledger fee';
    case 'Paused': return 'This is paused on the DEX right now';
    case 'TokenPaused': return `${sym()} is paused on the DEX right now`;
    case 'TokenBusy': return `${sym()} is busy on the DEX; try again in a minute`;
    case 'TokenNotApproved': return 'The DEX does not list this token';
    case 'PoolNotInitialized': return 'This pool has no price yet';
    case 'DeadlinePassed': return 'It took too long, so nothing was done';
    case 'TooManySteps':
    case 'QuoteStepsUsedUp': return 'This trade is too big for one swap; try a smaller amount';
    case 'TooManyInFlight': return 'The DEX is busy; try again in a minute';
    case 'EventLogNearlyFull': return 'The DEX only takes withdrawals right now';
    case 'NothingToCollect': return 'This position has no fees to collect yet';
    case 'PriceSlippageCheck': return 'The price moved while you signed, so nothing changed; try again';
    case 'NotOwner': return 'This position belongs to another account';
    case 'LiquidityAboveOwned': return 'This is more than the position holds';
    case 'TickMisaligned':
    case 'TicksMisordered':
    case 'TickLowerOutOfBounds':
    case 'TickUpperOutOfBounds': return 'The DEX refused this price range';
    case 'TokensOutOfOrderOrEqual': return 'The DEX refused this pair';
    case 'PositionNotFound': return 'This position is closed';
    case 'ZeroLiquidity': return 'These amounts add nothing at this price and range';
    case 'AmountZero': return 'Enter an amount above zero';
    case 'AmountTooLarge': return 'This amount is too large';
    case 'LedgerDown': return `The ${sym()} ledger is not answering right now`;
    case 'PoolAlreadyExists': return 'This pool already exists';
    default: return name ? `The DEX refused: ${name}` : 'The DEX refused';
  }
}

/** A ledger refusal (ICRC-1 TransferError, ICRC-2 TransferFromError), named as the ledger names it. */
function ledgerRefusal(e: unknown): string {
  const name = nameOf(e) ?? 'error';
  if (name === 'InsufficientFunds') return 'The ledger refused: InsufficientFunds (not enough in your wallet)';
  if (name === 'InsufficientAllowance') return 'The ledger refused: InsufficientAllowance';
  return `The ledger refused: ${name}`;
}

/** Turns a DEX `Err` into a DexError with one line the screens show. */
export function dexError(err: unknown, symbolOf: SymbolOf): DexError {
  const kind = nameOf(err) ?? 'Unknown';
  const b = bodyOf(err) as Record<string, unknown> | undefined;
  switch (kind) {
    case 'Rejected':
      return new DexError(kind, nameOf(b), failureText(b, symbolOf), err);
    case 'Refunded':
      return new DexError(kind, nameOf(b?.error), `${failureText(b?.error, symbolOf)}. Your tokens were sent back`, err);
    case 'DepositFailed':
    case 'WithdrawFailed': {
      const inner = b && 'error' in b ? b.error : b;
      return new DexError(kind, nameOf(inner), ledgerRefusal(inner), err);
    }
    case 'LedgerCallFailed':
      return new DexError(kind, null, 'The ledger could not be reached; nothing moved', err);
    case 'DepositPending':
    case 'DepositNotSaved':
      return new DexError(kind, null, 'The ledger did not answer in time. If your tokens left, the DEX sends them back on its own', err);
    case 'FeeChanged':
      return new DexError(kind, null, 'The ledger fee changed; try again', err);
    case 'InsufficientDexBalance':
      return new DexError(kind, kind, failureText(err, symbolOf), err);
    default:
      return new DexError(kind, nameOf(b), failureText(err, symbolOf), err);
  }
}

/** No answer came back (the network, a timeout, a 5xx, a signer's closed channel): the call may have gone through. The
 *  swap flow's rule (features/swap/execute.ts lostAnswer): a lost answer is never read as a "no". */
export function isLostAnswer(e: unknown): boolean {
  if (e instanceof TypeError || isLostSignerAnswer(e)) return true;
  return e instanceof AgentError
    && (e.kind === ErrorKindEnum.Transport || e.hasCode(TimeoutWaitingForResponseErrorCode) || (e.code instanceof HttpErrorCode && e.code.status >= 500));
}

export const LOST_LINE = 'No answer came back, so it may have gone through. Check your balances before you try again';

/** The line a step shows when it fails: the DEX's own words, a wallet's "no" (lib/wallets/rejection.ts reads it by its
 *  code, never by its text), a lost answer, or the error's own words. */
export function failureLine(e: unknown): string {
  if (e instanceof DexError) return e.message;
  if (isUserRejection(e)) return 'You declined in your wallet';
  if (isLostAnswer(e)) return LOST_LINE;
  if (e instanceof AgentError && e.kind === ErrorKindEnum.Reject) return 'The DEX could not run this call';
  const msg = e instanceof Error ? e.message : String(e);
  return msg.length > 140 ? `${msg.slice(0, 140)}...` : msg;
}
