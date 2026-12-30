// The swap screens' small helpers: where a swap pays from and lands, the wallet-side ledger fees, route texts, words.
import { fmt, type DexRoute, type DexToken, type QuoteHop } from '../data';

// ---------------------------------------------------------------- places

/** Where a swap takes its input from, and where its output lands. */
export type Place = 'wallet' | 'dex';

/** The ledger fees the swap costs on the wallet side: approve and deposit when it pays from the wallet, the withdrawal when
 *  it lands there. Paying from and landing in the DEX balance costs none. */
export function ledgerFees(tokenIn: DexToken, tokenOut: DexToken, from: Place, to: Place): { token: DexToken; amount: bigint }[] {
  const fees: { token: DexToken; amount: bigint }[] = [];
  if (from === 'wallet') fees.push({ token: tokenIn, amount: 2n * tokenIn.fee });
  if (to === 'wallet') fees.push({ token: tokenOut, amount: tokenOut.fee });
  return fees;
}
export const ledgerFeesText = (fees: { token: DexToken; amount: bigint }[]) =>
  fees.length ? fees.map((f) => `${fmt.amount(fmt.whole(f.amount, f.token))} ${f.token.symbol}`).join(' + ') : 'None';

// ---------------------------------------------------------------- route texts

/** Price impact from this many basis points on shows as a warning. */
export const IMPACT_WARN_BPS = 300;

export interface RouteView {
  key: string;
  route: DexRoute;
  /** Exact input: what lands (whole tokens) and its texts; exact output: what is paid. */
  amount: number;
  amountText: string;
  usd: number;
  usdText: string;
  /** Exact input: the minimum received; exact output: the maximum sold. Amount and symbol. */
  limitText: string;
  impactText: string;
  impactWarn: boolean;
  lpText: string;
  /** Against the best route, in dollars ("−$0.12" gets less, "+$0.12" pays more); null on the best. */
  diffText: string | null;
}

/** "Auto 0.5%" or "1%" */
export const slippageText = (bps: number, auto: boolean) => `${auto ? 'Auto ' : ''}${+(bps / 100).toFixed(2)}%`;

/** What a hop's pool moves, in whole tokens. */
export const hopIn = (h: QuoteHop) => fmt.whole(h.amountIn, h.tokenIn);
export const hopOut = (h: QuoteHop) => fmt.whole(h.amountOut, h.tokenOut);

/** How long the swap takes once signed: the deposit and the withdrawal are a ledger call each. */
export const swapSeconds = (from: Place, to: Place) => 2 + (from === 'wallet' ? 2 : 0) + (to === 'wallet' ? 2 : 0);

// ---------------------------------------------------------------- price chart

export type Timeframe = '1D' | '1W' | '1M';
export interface ChartPoint { date: string; value: number }
