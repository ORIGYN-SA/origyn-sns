// What the DEX screens' buttons do, as ordered wallet steps. Each action returns one async job per step its review lists
// (the screens' step lists keep their labels): an approval per token a wallet source pays, then the DEX call. Amounts
// come in raw units; the screens turn what the user typed into raw units with api/units rawOf, and clamp to what the
// place holds. Every job resolves when the step is done and throws a DexError (or the wallet's refusal) when not.
import { Principal } from '@icp-sdk/core/principal';
import type { IcpCaller } from '@/lib/icp';
import * as dex from './api/canister';
import { DexError } from './api/errors';
import { approveDex } from './api/ledger';
import type { SwapRouteJson } from './api/quoter';
import { deadlineNs, lessBps } from './api/units';
import { tokenOfLedger } from './data/tokens';
import type { Place } from './live';

/** One wallet step. A run's `answer` is the DEX call's answer once its step is done (its event id, and for a new
 *  position its number); the screens wait for the quoter to apply the event. */
export type Job = () => Promise<void>;
/** A DEX call's reply, the parts the screens read: open and add pay `amount0` and `amount1` into the pool (what the
 *  pool took of what was asked) and give back the rest in `refunds`; remove and collect hand tokens over in
 *  `deliveries` (a remove of everything says `closed`); a swap's `amount_out` is what landed. */
export interface Answer {
  event_id: bigint;
  position_id?: bigint;
  amount_out?: bigint;
  amount0?: bigint;
  amount1?: bigint;
  refunds?: dex.Delivery[];
  deliveries?: dex.Delivery[];
  closed?: boolean;
}
export interface Run { jobs: Job[]; answer: () => Answer | null }
export const eventOf = (r: Run) => r.answer()?.event_id ?? null;

/** Liquidity calls accept this much less than the amounts asked (the price may move while the wallet signs). */
export const LIQUIDITY_SLIPPAGE_BPS = 50;
/** Every call must land within this many minutes of signing. */
const DEADLINE_MIN = 10;

const symbolOf = (ledger: string) => tokenOfLedger(ledger)?.symbol ?? 'this token';
const P = (text: string) => Principal.fromText(text);
const source = (p: Place): dex.Source => (p === 'wallet' ? { Wallet: { subaccount: [] } } : { DexBalance: { subaccount: [] } });
const dest = (p: Place): dex.Destination => (p === 'wallet' ? { Wallet: { account: [] } } : { DexBalance: { account: [] } });
const fee = (ledger: string) => tokenOfLedger(ledger)?.fee ?? 0n;
/** The allowance a wallet source needs: the amount and the ledger fee of the DEX's transfer_from. */
const allowanceFor = (ledger: string, amount: bigint) => amount + fee(ledger);

function runOf(c: IcpCaller, approvals: { ledger: string; amount: bigint }[], call: () => Promise<Answer>): Run {
  let answer: Answer | null = null;
  return {
    jobs: [
      ...approvals.map((a) => async () => {
        await approveDex(c, a.ledger, allowanceFor(a.ledger, a.amount));
      }),
      async () => {
        answer = await call();
      },
    ],
    answer: () => answer,
  };
}

/** The SwapRoute JSON the quoter wrote, as the canister takes it. */
export function routeOf(r: SwapRouteJson): dex.SwapRoute {
  const path = (p: { intermediary_token: string; fee: number }[]) => p.map((h) => ({ intermediary_token: P(h.intermediary_token), fee: h.fee }));
  if ('ExactInput' in r) {
    const e = r.ExactInput;
    return { ExactInput: { token_in: P(e.token_in), path: path(e.path), amount_in: BigInt(e.amount_in), amount_out_minimum: BigInt(e.amount_out_minimum) } };
  }
  const e = r.ExactOutput;
  return { ExactOutput: { token_out: P(e.token_out), path: path(e.path), amount_out: BigInt(e.amount_out), amount_in_maximum: BigInt(e.amount_in_maximum) } };
}

/** The most a swap can take from its source: amount_in, or amount_in_maximum for an exact output. */
export const swapSpend = (r: SwapRouteJson): { ledger: string; amount: bigint } =>
  'ExactInput' in r
    ? { ledger: r.ExactInput.token_in, amount: BigInt(r.ExactInput.amount_in) }
    : { ledger: tokenInOfExactOutput(r), amount: BigInt(r.ExactOutput.amount_in_maximum) };

/** An exact output path lists the tokens going in, in swap order (then token_out): its first is the input. */
const tokenInOfExactOutput = (r: Extract<SwapRouteJson, { ExactOutput: unknown }>): string => r.ExactOutput.path[0]!.intermediary_token;

export function swapRun(c: IcpCaller, a: { route: SwapRouteJson; from: Place; to: Place; deadlineMin?: number }): Run {
  const spend = swapSpend(a.route);
  return runOf(c, a.from === 'wallet' ? [spend] : [], () =>
    dex.swap(c, { route: routeOf(a.route), from: source(a.from), to: dest(a.to), deadline: [deadlineNs(a.deadlineMin ?? DEADLINE_MIN)] }, symbolOf),
  );
}

export function depositRun(c: IcpCaller, a: { ledger: string; amount: bigint }): Run {
  return runOf(c, [{ ledger: a.ledger, amount: a.amount }], () => dex.deposit(c, { token: P(a.ledger), subaccount: [], amount: a.amount }, symbolOf));
}

export function withdrawRun(c: IcpCaller, a: { ledger: string; amount: bigint }): Run {
  return runOf(c, [], () => dex.withdraw(c, { token: P(a.ledger), subaccount: [], amount: a.amount, to: [] }, symbolOf));
}

/** The pool as the DEX names it. */
export interface PoolKeyText { token0: string; token1: string; fee: number }
const poolKey = (k: PoolKeyText): dex.PoolKey => ({ token0: P(k.token0), token1: P(k.token1), fee: k.fee });

const amountsOf = (a0: bigint, a1: bigint): dex.LiquidityAmounts => ({
  amount0_desired: a0, amount1_desired: a1, amount0_min: lessBps(a0, LIQUIDITY_SLIPPAGE_BPS), amount1_min: lessBps(a1, LIQUIDITY_SLIPPAGE_BPS),
});

/** What a wallet source approves, in the order the review lists the steps. */
export type Approval = { ledger: string; amount: bigint };

export interface OpenAsk { pool: PoolKeyText; tickLower: number; tickUpper: number; amount0: bigint; amount1: bigint; from: Place; approvals: Approval[] }

export function openRun(c: IcpCaller, a: OpenAsk): Run {
  return runOf(c, a.from === 'wallet' ? a.approvals : [], () =>
    dex.openPosition(
      c,
      { pool: poolKey(a.pool), tick_lower: a.tickLower, tick_upper: a.tickUpper, amounts: amountsOf(a.amount0, a.amount1), from: source(a.from), deadline: [deadlineNs(DEADLINE_MIN)] },
      symbolOf,
    ),
  );
}

/** A new pool and its first position: create_pool at the starting price, then open_position. */
export function createAndOpenRun(c: IcpCaller, a: OpenAsk & { sqrtPriceX96: bigint }): Run {
  const open = openRun(c, a);
  const jobs = [...open.jobs];
  const call = jobs.pop()!;
  return {
    jobs: [
      async () => {
        try {
          await dex.createPool(c, { pool: poolKey(a.pool), sqrt_price_x96: a.sqrtPriceX96 }, symbolOf);
        } catch (e) {
          // a try again after a later step failed: the pool is there already, so go on and open the position. A pool
          // someone else created at another price fails the open's amount minimums, and the tokens come back
          if (!(e instanceof DexError && e.kind === 'PoolAlreadyInitialized')) throw e;
        }
      },
      ...jobs,
      call,
    ],
    answer: open.answer,
  };
}

export function addRun(c: IcpCaller, a: { positionId: number; amount0: bigint; amount1: bigint; from: Place; approvals: Approval[] }): Run {
  return runOf(c, a.from === 'wallet' ? a.approvals : [], () =>
    dex.addLiquidity(c, { position_id: BigInt(a.positionId), amounts: amountsOf(a.amount0, a.amount1), from: source(a.from), deadline: [deadlineNs(DEADLINE_MIN)] }, symbolOf),
  );
}

/** Removes `liquidity` (null: all of it, which closes the position) with every unclaimed fee. The minimums are what
 *  lands: after the ledger fee in a wallet. */
export function removeRun(c: IcpCaller, a: { positionId: number; liquidity: bigint | null; min0: bigint; min1: bigint; to: Place }): Run {
  return runOf(c, [], () =>
    dex.removeLiquidity(
      c,
      { position_id: BigInt(a.positionId), liquidity: a.liquidity === null ? [] : [a.liquidity], amount0_min: a.min0, amount1_min: a.min1, to: dest(a.to), deadline: [deadlineNs(DEADLINE_MIN)] },
      symbolOf,
    ),
  );
}

export function collectRun(c: IcpCaller, a: { positionId: number; to: Place }): Run {
  return runOf(c, [], () => dex.collectFees(c, { position_id: BigInt(a.positionId), to: dest(a.to) }, symbolOf));
}

/** Several runs one after another (Collect all), each with its own steps; the last event id wins, the deliveries add up. */
export function chain(runs: Run[]): Run {
  return {
    jobs: runs.flatMap((r) => r.jobs),
    answer: () => {
      const all = runs.flatMap((r) => r.answer() ?? []);
      const last = all[all.length - 1];
      return last ? { ...last, deliveries: all.flatMap((a) => a.deliveries ?? []) } : null;
    },
  };
}
