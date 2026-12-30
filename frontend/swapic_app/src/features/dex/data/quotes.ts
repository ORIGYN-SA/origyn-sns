// The shapes the route box and the review draw (api/quoter.ts DexQuote is mapped into them by ../live.ts): what the quoter answers for an ICP to ICP swap on Swapic DEX (no split at launch, Jeff 2026-12-16:
// one route of 1 to 4 pools, the best one first, then the next best). Amounts in the token's smallest unit as strings, as
// the quoter's /v2/quote writes them. Minimums count what lands in the wallet after the ledger fee.
import { feeLabel, type DexPool, type FeePips } from './pools';
import type { DexToken } from './tokens';

export interface QuoteHop {
  pool: DexPool;
  tokenIn: DexToken;
  tokenOut: DexToken;
  fee: FeePips;
  amountIn: string;
  amountOut: string;
}

export interface DexRoute {
  hops: QuoteHop[];
  amountIn: string;
  /** Before slippage, what lands after the output's ledger fee. */
  amountOut: string;
  /** `amount_out_minimum`: what must land, after the ledger fee. */
  minOut: string;
  /** The price move this trade makes, basis points. */
  priceImpactBps: number;
  /** LP fees of every hop, in USD. */
  lpFeesUsd: number;
  /** Wallet side ledger fees: approve and deposit on the input, the withdrawal on the output. */
  ledgerFees: { token: DexToken; amount: string; why: 'approve' | 'deposit' | 'withdrawal' }[];
  /** The pool loop passes the swap takes against the DEX's max_swap_steps (shown nowhere, used for the check). */
  steps: number;
}

export interface DexQuote {
  tokenIn: DexToken;
  tokenOut: DexToken;
  mode: 'exactIn' | 'exactOut';
  routes: DexRoute[];
  slippageBps: number;
  autoSlippage: boolean;
  /** The DEX event the quote was priced at, and how long the app keeps it. */
  eventId: number;
  refreshSeconds: number;
}

export const SLIPPAGE_PRESETS = [10, 50, 100] as const;
export const routeLabel = (r: DexRoute) => r.hops.map((h) => `${h.tokenIn.symbol} ${feeLabel(h.fee)}`).join(' → ') + ` → ${r.hops[r.hops.length - 1]!.tokenOut.symbol}`;
