'use client';
// The DEX screens' one store, now live (../live.ts): the screens read wallet, dex, positions, pools and moves from it as
// they read the prototype's store, and their buttons run ../actions.ts steps instead of changing it.
import { TOKENS, type DexToken, type TokenSymbol } from '../data';
import { useDexLive, type Move, type MoveKind, type Place } from '../live';

export type { Move, MoveKind, Place };

export const useDexProto = useDexLive;

/** A token's ledger fee in whole tokens (0 for a token the DEX does not list). */
export const ledgerFee = (symbol: TokenSymbol) => {
  const t = TOKENS[symbol];
  return t ? Number(t.fee) / 10 ** t.decimals : 0;
};

/** The DEX balance as a list of the tokens it holds, largest dollar value first. */
export const dexHoldings = (dex: Record<TokenSymbol, number>) =>
  Object.keys(dex)
    .filter((k) => (dex[k] ?? 0) > 0 && TOKENS[k])
    .map((k) => ({ token: TOKENS[k] as DexToken, amount: dex[k]! }))
    .sort((a, b) => b.amount * b.token.priceUsd - a.amount * a.token.priceUsd);
