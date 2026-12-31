// The DEX tokens' ledgers, on the DEX's replica. A wallet source pays the DEX through ICRC-2: the user approves the DEX
// canister's main account for exactly what the call pulls plus the pull's ledger fee, expiring in 15 minutes, so an unused
// allowance lapses. The spender is always the DEX (no spender argument), the way the Swapic canister's approve works.
import { IcrcLedgerCanister } from '@icp-sdk/canisters/ledger/icrc';
import { Principal } from '@icp-sdk/core/principal';
import type { IcpCaller } from '@/lib/icp';
import { dexConfig, dexReader } from './agents';

const APPROVAL_TTL_NS = 15n * 60n * 1_000_000_000n;

const ledgerAt = (agent: Parameters<typeof IcrcLedgerCanister.create>[0]['agent'], ledger: string) =>
  IcrcLedgerCanister.create({ agent, canisterId: Principal.fromText(ledger) });

/** What `owner`'s default account holds on `ledger`. */
export async function walletBalance(ledger: string, owner: string): Promise<bigint> {
  return ledgerAt(await dexReader(), ledger).balance({ owner: Principal.fromText(owner), certified: false });
}

/** icrc2_approve of the DEX for `amount` (the pull plus its fee), expiring in 15 minutes. Answers the block. */
export async function approveDex(caller: IcpCaller, ledger: string, amount: bigint): Promise<bigint> {
  const nowNs = BigInt(Date.now()) * 1_000_000n;
  return ledgerAt(caller.agent, ledger).approve({
    spender: { owner: Principal.fromText(dexConfig().canisterId), subaccount: [] },
    amount,
    expires_at: nowNs + APPROVAL_TTL_NS,
  });
}
