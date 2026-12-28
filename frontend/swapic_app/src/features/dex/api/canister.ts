// The Swapic DEX canister (origyn-sns backend/canisters/swapic_dex, candid tools/candid/swapic_dex.did). Reads go through
// the anonymous agent and page until a short page (shorter than the DEX's own most, which the SNS sets); actions go through the caller's agent and turn every `Err` into a
// DexError with the DEX's reason in plain words. Results are typed from the generated _SERVICE, never by a Result_N name.
import { Actor, type ActorSubclass, type Agent } from '@icp-sdk/core/agent';
import { Principal } from '@icp-sdk/core/principal';
import type { IcpCaller } from '@/lib/icp';
import { idlFactory } from './declarations/swapic_dex.did.js';
import type {
  _SERVICE, AddLiquidityArgs, BalanceView, CollectFeesArgs, CreatePoolArgs, DepositArgs, OpenPositionArgs, PoolView, PositionView,
  RemoveLiquidityArgs, SwapArgs, TokenView, WithdrawArgs,
} from './declarations/swapic_dex.did';
import { dexConfig, dexReader } from './agents';
import { dexError, type SymbolOf } from './errors';

export type * from './declarations/swapic_dex.did';

type Method = keyof _SERVICE;
type Answer<K extends Method> = Awaited<ReturnType<_SERVICE[K]>>;
type Ok<K extends Method> = Extract<Answer<K>, { Ok: unknown }>['Ok'];

export type SwapOk = Ok<'swap'>;
export type DepositOk = Ok<'deposit'>;
export type WithdrawOk = Ok<'withdraw'>;
export type OpenOk = Ok<'open_position'>;
export type AddOk = Ok<'add_liquidity'>;
export type RemoveOk = Ok<'remove_liquidity'>;
export type CollectOk = Ok<'collect_fees'>;
export type CreatePoolOk = Ok<'create_pool'>;

const PAGE = 100;

const actor = (agent: Agent): ActorSubclass<_SERVICE> =>
  Actor.createActor<_SERVICE>(idlFactory, { agent, canisterId: dexConfig().canisterId });

const read = async () => actor(await dexReader());

let pageSize: Promise<number> | null = null;
/** The rows each page of a read asks for: PAGE, or the DEX's own most when the SNS set it lower (`known`). The DEX cuts a
 *  page to its most without a word, so only a page shorter than that is the last. Asked once; when get_config fails, the
 *  read asks PAGE and only an empty page is the last, and the next read asks get_config again. */
async function sizeOf(dex: ActorSubclass<_SERVICE>): Promise<{ size: number; known: boolean }> {
  if (!pageSize) {
    const asked = dex.get_config().then((c) => Math.max(1, Math.min(PAGE, c.limits.max_page_size)));
    asked.catch(() => {
      if (pageSize === asked) pageSize = null;
    });
    pageSize = asked;
  }
  return pageSize.then(
    (size) => ({ size, known: true }),
    () => ({ size: PAGE, known: false }),
  );
}

/** Every row of a read that pages by `start_after`, a page of `size` rows after the last one at a time. */
async function every<T>(dex: ActorSubclass<_SERVICE>, page: (last: T | undefined, size: number) => Promise<T[]>): Promise<T[]> {
  const { size, known } = await sizeOf(dex);
  const out: T[] = [];
  for (;;) {
    const rows = await page(out.at(-1), size);
    out.push(...rows);
    if (rows.length === 0 || (known && rows.length < size)) return out;
  }
}

function unwrap<T>(r: { Ok: T } | { Err: unknown }, symbolOf: SymbolOf): T {
  if ('Err' in r) throw dexError(r.Err, symbolOf);
  return r.Ok;
}

/** Every approved token. */
export async function getTokens(): Promise<TokenView[]> {
  const dex = await read();
  return every<TokenView>(dex, (last, size) => dex.get_tokens({ start_after: last ? [last.ledger] : [], limit: [size] }));
}

/** Every pool. */
export async function getPools(): Promise<PoolView[]> {
  const dex = await read();
  return every<PoolView>(dex, (last, size) => dex.get_pools({ start_after: last ? [last.pool_id] : [], limit: [size] }));
}

/** The open positions of `owner`'s default account, with what each is worth now and the fees it owes. */
export async function getPositions(owner: string): Promise<PositionView[]> {
  const dex = await read();
  return every<PositionView>(dex, (last, size) => dex.get_positions({
    owner: { owner: Principal.fromText(owner), subaccount: [] }, start_after: last ? [last.position_id] : [], limit: [size],
  }));
}

/** `owner`'s DEX balance, every token and subaccount it holds (the app uses the default subaccount). */
export async function getBalances(owner: string): Promise<BalanceView[]> {
  const dex = await read();
  return every<BalanceView>(dex, (last, size) => dex.get_balances({
    owner: Principal.fromText(owner), start_after: last ? [{ token: last.token, subaccount: last.account.subaccount }] : [], limit: [size],
  }));
}

export const swap = async (c: IcpCaller, a: SwapArgs, s: SymbolOf): Promise<SwapOk> => unwrap(await actor(c.agent).swap(a), s);
export const deposit = async (c: IcpCaller, a: DepositArgs, s: SymbolOf): Promise<DepositOk> => unwrap(await actor(c.agent).deposit(a), s);
export const withdraw = async (c: IcpCaller, a: WithdrawArgs, s: SymbolOf): Promise<WithdrawOk> => unwrap(await actor(c.agent).withdraw(a), s);
export const openPosition = async (c: IcpCaller, a: OpenPositionArgs, s: SymbolOf): Promise<OpenOk> =>
  unwrap(await actor(c.agent).open_position(a), s);
export const addLiquidity = async (c: IcpCaller, a: AddLiquidityArgs, s: SymbolOf): Promise<AddOk> =>
  unwrap(await actor(c.agent).add_liquidity(a), s);
export const removeLiquidity = async (c: IcpCaller, a: RemoveLiquidityArgs, s: SymbolOf): Promise<RemoveOk> =>
  unwrap(await actor(c.agent).remove_liquidity(a), s);
export const collectFees = async (c: IcpCaller, a: CollectFeesArgs, s: SymbolOf): Promise<CollectOk> =>
  unwrap(await actor(c.agent).collect_fees(a), s);
export const createPool = async (c: IcpCaller, a: CreatePoolArgs, s: SymbolOf): Promise<CreatePoolOk> =>
  unwrap(await actor(c.agent).create_pool(a), s);
