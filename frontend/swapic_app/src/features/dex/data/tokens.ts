// The DEX's tokens as the screens draw them. TOKENS is a live table keyed by symbol (the DEX approves each symbol once),
// filled from the quoter's /dex/tokens by ../live.ts; it is empty until the first answer, so every reader allows a
// missing symbol.
import { ICP_CHAIN } from '@/config';
import { fallbackLogo, ownLogo } from '@/lib/token-logos';

export interface DexToken {
  ledger: string;
  symbol: string;
  name: string;
  decimals: number;
  /** The ledger fee in the token's smallest unit, as the DEX last read it. */
  fee: bigint;
  /** Dollars per whole token; 0 when the quoter knows no price (`priced` false). */
  priceUsd: number;
  priced: boolean;
  /** 24 h price change, percent (0 when unknown). */
  change24h: number;
  logo: string;
  paused: boolean;
}

/** A token's dollar price as decimal text, as the money parsers take it (never exponent text: 1.2e-7 is 0.00000012);
 *  null when the quoter knows no price. */
export const priceText = (t: DexToken): string | null =>
  t.priced ? t.priceUsd.toLocaleString('en-US', { useGrouping: false, maximumFractionDigits: 20 }) : null;

export type TokenSymbol = string;

/** A token across the DEX (the Pools page's Tokens list): its reserves in every pool and their 24 h volume, at its price,
 *  and its hourly USD prices for 7 days. */
export interface TokenStats {
  token: DexToken;
  tvlUsd: number;
  volume24hUsd: number;
  prices: { t: number; value: number }[];
}

export const TOKENS: Record<TokenSymbol, DexToken> = {};

/** Every listed token, in the order the quoter lists them. */
export const tokenList = (): DexToken[] => Object.values(TOKENS);
export const token = (symbol: TokenSymbol): DexToken | undefined => TOKENS[symbol];
/** A listed token, or a stand-in for one the DEX no longer lists (no price, paused), so a screen never breaks on it. */
export const tokenOrStandIn = (symbol: TokenSymbol): DexToken =>
  TOKENS[symbol] ?? { ledger: '', symbol, name: symbol, decimals: 8, fee: 0n, priceUsd: 0, priced: false, change24h: 0, logo: '/images/logo/chains-logos/icp.svg', paused: true };
export const tokenOfLedger = (ledger: string): DexToken | undefined => tokenList().find((t) => t.ledger === ledger);

/** A ledger's logo: the app's own file for it, else the shared one, else the ICP mark. */
export const logoOf = (ledger: string): string =>
  ownLogo(ICP_CHAIN, ledger) ?? fallbackLogo(ICP_CHAIN, ledger) ?? '/images/logo/chains-logos/icp.svg';

/** Replaces the table's contents (live.ts, on every /dex/tokens answer). */
export function setTokens(list: DexToken[]) {
  for (const k of Object.keys(TOKENS)) delete TOKENS[k];
  for (const t of list) TOKENS[t.symbol] = t;
}
