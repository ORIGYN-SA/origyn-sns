// Direction C ("Tidy B"), trade side: a route in words, the DEX's fees as a share of its volume.
import { feeLabel, type DexRoute, type DexStats } from '../data';

const COUNT = ['', 'one', 'two', 'three', 'four'];

/** The route in words: "ICP → ckBTC in the 0.3% pool", "ICP → ckUSDC → ckBTC in two 0.05% pools",
 *  "ICP → ckUSDC → ckBTC in the 0.3% and 0.05% pools". */
export function routeWords(r: DexRoute): string {
  const path = [r.hops[0]!.tokenIn, ...r.hops.map((h) => h.tokenOut)].map((t) => t.symbol).join(' → ');
  const fees = r.hops.map((h) => feeLabel(h.fee));
  if (fees.length === 1) return `${path} in the ${fees[0]} pool`;
  if (fees.every((f) => f === fees[0])) return `${path} in ${COUNT[fees.length]} ${fees[0]} pools`;
  return `${path} in the ${fees.slice(0, -1).join(', ')} and ${fees[fees.length - 1]} pools`;
}

/** The DEX's fees of the last 24 hours as a share of its volume, percent: 0.13 */
export const feeShare = (s: DexStats) => (s.volume24hUsd > 0 ? (s.fees24hUsd / s.volume24hUsd) * 100 : 0);
