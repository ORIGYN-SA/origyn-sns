import { config } from '@/config';
import { getJson, postJson } from './http';
import type * as W from './watcher-types';

const enc = encodeURIComponent;

// With the DEX its swaps are orders too (features/dex/orders.ts, loaded only by a build whose config names a DEX): History
// and the Scanner list them with the rest, one list a page at a time, and a `dex-<event>` id answers its own status, steps
// and Scanner row. Their cursors are then the merged list's own, and only that file reads them.
const dex = () => import('@/features/dex/orders');
const isDexId = (id: string) => config.dex !== null && id.startsWith('dex-');

export const submitGasless = (b: W.GaslessSubmit) => postJson<{ orderId: string; status: 'submitted'; signedTxId?: number }>('/v2/orders', b);
export const getOrder = (id: string): Promise<W.OrderStatusAnswer> =>
  isDexId(id) ? dex().then((d) => d.dexOrder(id)) : getJson<W.OrderStatusAnswer>(`/v2/orders/${enc(id)}`);
export const getOrders = (wallets: string[], cursor?: string) =>
  getJson<W.OrdersPage>('/v2/orders', { wallets: wallets.slice(0, 20).join(','), cursor });
/** History's and the Scanner's wallet lists: the wallets' orders, and their DEX swaps in a build with the DEX. */
export async function getWalletOrders(wallets: string[], cursor?: string): Promise<W.OrdersPage> {
  return config.dex === null ? getOrders(wallets, cursor) : (await dex()).walletOrders(wallets, cursor, (c) => getOrders(wallets, c));
}
export const postWithdraw = (b: W.WithdrawSubmit) => postJson<{ id: number; burned: string }>('/v2/withdraw', b);
export const getPayout = (id: number) => getJson<W.PayoutAnswer>(`/v2/payouts/${id}`);
export async function getScannerLatest(cursor?: string, kind?: 'swap' | 'stake' | 'withdraw'): Promise<W.ScannerPage> {
  const ask = (c: string | undefined) => getJson<W.ScannerPage>('/v2/scanner/latest', { cursor: c, kind });
  return config.dex === null ? ask(cursor) : (await dex()).scannerFeed(cursor, kind, ask);
}
export const getScannerStats = () => getJson<W.ScannerStats>('/v2/scanner/stats');
export const searchScanner = (q: string, cursor?: string): Promise<W.SearchAnswer> => {
  const ask = (c: string | undefined) => getJson<W.SearchAnswer>('/v2/scanner/search', { q, cursor: c });
  return config.dex === null ? ask(cursor) : dex().then((d) => d.dexSearch(q, cursor, ask));
};
export const getSteps = (id: string): Promise<W.StepsAnswer> =>
  isDexId(id) ? dex().then((d) => d.dexSteps(id)) : getJson<W.StepsAnswer>(`/v2/orders/${enc(id)}/steps`);
export const findDeposit = (b: { chain: string; tx: string }) => postJson<W.FindAnswer>('/v2/deposits/find', b);
