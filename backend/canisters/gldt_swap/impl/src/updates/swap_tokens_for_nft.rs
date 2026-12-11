use crate::bridge::inbound::{classify_mint, MintResult};
use crate::bridge::outbound::{classify_burn, send_burn, BurnResult};
use crate::guards::{
    balancer_running, reject_anonymous_caller, FeeCallGuard, GuardNft, SwapFeeHeld,
};
use crate::jobs::settle_swaps::{refund_swaps, IcSettleIo};
use crate::model::nft_batches::{nft_transfer_outcome, GroupedNftsByCanister, NftTransferOutcome};
use crate::model::settlement::{burn_call, fix_refund_timestamp};
use crate::model::swap_transaction::SwapTransaction;
use crate::state::{icrc3_commit_prepared_transaction, mutate_state, read_state};
use crate::utils::prepare_transactions;
use bity_ic_canister_time::SECOND_IN_MS;
use bity_ic_icrc3::types::prepare_transaction::PreparedTransaction;
use candid::{Nat, Principal};
use futures::future::join_all;
pub use gldt_swap_api_canister::swap_tokens_for_nft::{
    Args as SwapTokensForNftArgs, Response as SwapTokensForNftResponse, RetryInMilliseconds,
    SwapTokensForNftErrors,
};
use gldt_swap_common::bridge::Severity;
use gldt_swap_common::general_error::GeneralError;
use gldt_swap_common::gldt::{GLDT_SWAP_FEE_ACCOUNT, GLDT_TX_FEE};
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{SwapIndex, SwapInfo, SwapStatus, SwapType};
use ic_cdk::update;
use icrc_ledger_canister_c2c_client::{icrc1_transfer, icrc2_transfer_from};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{Memo, TransferArg};
use icrc_ledger_types::icrc2::transfer_from::TransferFromArgs;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use tracing::{error, info};
use utils::env::Environment;

/// The memo of a reverse swap's fee: `b"GLDT-FE"` and the fee's id, big endian.
pub const FEE_MEMO_PREFIX: &[u8; 7] = b"GLDT-FE";
/// The memo of a fee's refund: `b"GLDT-FR"` and the fee's id, big endian.
pub const FEE_REFUND_MEMO_PREFIX: &[u8; 7] = b"GLDT-FR";

thread_local! {
    /// The id the next fee takes. It starts again at 0 after an upgrade, when the clock has
    /// moved on: no two fees share a memo and a `created_at_time`, so the ledger never takes one
    /// fee for another.
    static NEXT_FEE_ID: Cell<u64> = const { Cell::new(0) };
}

#[update(guard = "crate::guards::small_arg")]
async fn swap_tokens_for_nft(args: SwapTokensForNftArgs) -> SwapTokensForNftResponse {
    swap_tokens_for_nft_impl(args).await
}

/// The reverse swap. The fee comes first, before any NFT is held or any swap recorded: a
/// caller who cannot pay it holds nothing and leaves nothing behind (audit findings A7 and
/// A17). If the swap then stops before any GLDT is burned (an NFT another swap took meanwhile,
/// or one gldt_swap does not hold), the fee is refunded, less the refund's ledger fee. Once
/// the burns are sent, the fee is kept, as before.
pub async fn swap_tokens_for_nft_impl(args: SwapTokensForNftArgs) -> SwapTokensForNftResponse {
    let _span = tracing::info_span!("SWAP_TOKENS_FOR_NFT").entered();

    let caller = ic_cdk::api::msg_caller();

    reject_anonymous_caller()
        .map_err(|e| SwapTokensForNftErrors::GeneralError(GeneralError::InvalidPrincipal(e)))?;

    if args.is_empty() {
        return Err(SwapTokensForNftErrors::GeneralError(
            GeneralError::EmptyArgs("There were no NFTs provided for swap".to_string()),
        ));
    }

    if args.len() > 100 {
        return Err(SwapTokensForNftErrors::Limit(
            "You may only swap 100 in any given request. Batch your calls in batches of 100"
                .to_string(),
        ));
    }

    if balancer_running() {
        return Err(SwapTokensForNftErrors::Retry(RetryInMilliseconds(
            SECOND_IN_MS * 30,
            "The supply is currently being balanced. Please try again in ~15 seconds.".to_string(),
        )));
    }

    read_state(|s| s.data.swap_configs.validate_nfts(&args))?;

    // an NFT that is busy now is refused before any fee is taken
    nfts_free(&args)?;

    let batched_nfts = GroupedNftsByCanister::from_nfts(args.clone());
    let swap_fees: HashMap<Principal, Nat> = batched_nfts
        .calculate_fees_amount()
        .map_err(SwapTokensForNftErrors::GeneralError)?;

    let fee_call = FeeCallGuard::new().ok_or_else(|| {
        SwapTokensForNftErrors::Retry(RetryInMilliseconds(
            SECOND_IN_MS * 5,
            "Too many swaps are taking their fee right now. Please try again in a few seconds."
                .to_string(),
        ))
    })?;
    let mut fee_held = SwapFeeHeld::new(&swap_fees);
    let fees = take_fees(caller, swap_fees, &mut fee_held).await?;
    drop(fee_call);

    // In the step that reads the fee's answer, with no await: the NFTs are held and the swaps
    // recorded. A trap after the next await then leaves swaps the settlement reports for a
    // person, not a fee nobody knows of.
    let (_nft_guards, swaps) = match hold_and_record(caller, &args) {
        Ok(held) => held,
        Err(e) => {
            refund_fees(caller, &fees).await;
            return Err(e);
        }
    };
    let swap_ids: Vec<SwapIndex> = swaps.keys().cloned().collect();

    let result = check_and_swap(caller, &batched_nfts, &swaps, &swap_ids, &fees).await;
    // however the steps ended, this call's swaps leave the active swaps
    mutate_state(|s| {
        s.data
            .swap_system
            .finalize_call_swaps(&swap_ids, &s.data.nft_guards)
    });
    result.map(|()| swap_ids)
}

/// Refuses `nfts` if one is held by another call, or reserved for an ended swap that is not
/// settled: it may be owed to that swap's user.
fn nfts_free(nfts: &HashSet<Nft>) -> Result<(), SwapTokensForNftErrors> {
    read_state(|s| {
        let in_use = s.data.swap_system.nfts_in_use();
        match nfts
            .iter()
            .find(|nft| in_use.contains(nft) || s.data.nft_guards.contains(nft))
        {
            Some(nft) => Err(SwapTokensForNftErrors::GeneralError(
                GeneralError::AlreadyProcessing(format!(
                    "NFT {} of {} is held for another swap",
                    nft.id, nft.canister_id
                )),
            )),
            None => Ok(()),
        }
    })
}

/// Holds `nfts` and records a swap for each, checking again that they are free: another call
/// may have taken one while the fee was taken. The check, the guards and the records run with
/// no await between them, so no other swap takes one of these NFTs after the check.
fn hold_and_record(
    caller: Principal,
    nfts: &HashSet<Nft>,
) -> Result<(Vec<GuardNft>, HashMap<SwapIndex, SwapInfo>), SwapTokensForNftErrors> {
    nfts_free(nfts)?;
    let guards = nfts
        .iter()
        .map(|nft| {
            GuardNft::new(nft.clone()).map_err(|e| {
                SwapTokensForNftErrors::GeneralError(GeneralError::AlreadyProcessing(e))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let swaps = mutate_state(|s| {
        s.data.swap_system.create_swaps_batch(
            SwapType::Reverse,
            caller,
            nfts.iter().cloned(),
            &s.data.swap_configs,
        )
    })
    .map_err(|e| {
        error!("Failed to create swaps: {:?}", e);
        SwapTokensForNftErrors::GeneralError(e)
    })?;
    Ok((guards, swaps))
}

/// A fee taken from the caller into the swap fee account.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TakenFee {
    ledger: Principal,
    amount: Nat,
    id: u64,
}

fn next_fee_id() -> u64 {
    NEXT_FEE_ID.with(|next| {
        let id = next.get();
        next.set(id.wrapping_add(1));
        id
    })
}

fn fee_memo(prefix: &[u8; 7], id: u64) -> Memo {
    let mut memo = prefix.to_vec();
    memo.extend_from_slice(&id.to_be_bytes());
    Memo::from(memo)
}

/// What a fee's refund sends: the fee less the ledger fee of the refund. `None` when the fee
/// does not cover that ledger fee.
fn refund_amount(fee: &Nat) -> Option<Nat> {
    (*fee > Nat::from(GLDT_TX_FEE)).then(|| fee.clone() - Nat::from(GLDT_TX_FEE))
}

/// Raises a critical alert, for a fee or a refund whose outcome a person has to settle.
fn alert(msg: String) {
    mutate_state(|s| {
        let now = s.env.now_nanos();
        s.data.bridge.push_alert(now, Severity::Critical, msg);
    });
}

/// Takes the fee of every ledger in `fees` from `caller` into the swap fee account, each with
/// its own memo and `created_at_time`. A call with no answer is sent again once with the same
/// arguments: the ledger takes a fee at most once. Returns the fees when every one was taken.
/// Otherwise refunds those that were, raises an alert for a fee whose outcome is not known,
/// and returns why: nothing is held and no swap is recorded.
async fn take_fees(
    caller: Principal,
    fees: HashMap<Principal, Nat>,
    held: &mut SwapFeeHeld,
) -> Result<Vec<TakenFee>, SwapTokensForNftErrors> {
    let (here, now) = read_state(|s| (s.env.canister_id(), s.env.now_nanos()));
    let calls: Vec<(TakenFee, TransferFromArgs)> = fees
        .into_iter()
        .map(|(ledger, amount)| {
            let id = next_fee_id();
            let args = TransferFromArgs {
                spender_subaccount: None,
                from: Account {
                    owner: caller,
                    subaccount: None,
                },
                to: Account {
                    owner: here,
                    subaccount: Some(GLDT_SWAP_FEE_ACCOUNT),
                },
                amount: amount.clone(),
                fee: None,
                memo: Some(fee_memo(FEE_MEMO_PREFIX, id)),
                created_at_time: Some(now),
            };
            (TakenFee { ledger, amount, id }, args)
        })
        .collect();
    let results = join_all(calls.iter().map(|(fee, args)| take_fee(fee.ledger, args))).await;

    let mut taken = Vec::new();
    let mut refused = None;
    let mut unknown = false;
    for ((fee, _), result) in calls.into_iter().zip(results) {
        match result {
            BurnResult::Ok(_) | BurnResult::Duplicate(_) => taken.push(fee),
            BurnResult::Definite(e) => {
                held.refused(fee.ledger);
                refused = Some(e);
            }
            result @ (BurnResult::NoAnswer | BurnResult::TooOld) => {
                unknown = true;
                alert(format!(
                    "whether the swap fee of {} e8s from {caller} on ledger {} was taken is not \
                     known ({result:?}); look for memo {} in the ledger and refund it by hand \
                     if it was taken: no swap was made",
                    fee.amount,
                    fee.ledger,
                    alloy_primitives::hex::encode(fee_memo(FEE_MEMO_PREFIX, fee.id).0.as_slice())
                ));
            }
        }
    }
    if refused.is_none() && !unknown {
        return Ok(taken);
    }
    refund_fees(caller, &taken).await;
    let reason = match refused {
        Some(e) => format!("The swap fee was not taken: {e:?}. Nothing was swapped"),
        None => "Whether the swap fee was taken is not known; it is reported to be refunded if \
                 it was. Nothing was swapped"
            .to_string(),
    };
    Err(SwapTokensForNftErrors::GeneralError(
        GeneralError::CallError(reason),
    ))
}

/// Sends one fee, and once more with the same arguments if the first call got no answer.
async fn take_fee(ledger: Principal, args: &TransferFromArgs) -> BurnResult {
    let first = classify_burn(icrc2_transfer_from(ledger, args).await.ok(), false);
    if first != BurnResult::NoAnswer {
        return first;
    }
    classify_burn(icrc2_transfer_from(ledger, args).await.ok(), true)
}

/// Refunds `fees` to `caller`, each less the refund's ledger fee, with the memo `GLDT-FR` and
/// the fee's id. A refund with no answer is sent again once with the same arguments; one that
/// still fails raises a critical alert naming the caller, the amount and the memo.
async fn refund_fees(caller: Principal, fees: &[TakenFee]) {
    let now = read_state(|s| s.env.now_nanos());
    join_all(fees.iter().map(|fee| refund_fee(caller, fee, now))).await;
}

async fn refund_fee(caller: Principal, fee: &TakenFee, now: u64) {
    let memo = fee_memo(FEE_REFUND_MEMO_PREFIX, fee.id);
    let memo_text = alloy_primitives::hex::encode(memo.0.as_slice());
    let Some(amount) = refund_amount(&fee.amount) else {
        alert(format!(
            "the swap fee of {} e8s from {caller} on ledger {} is too small to refund",
            fee.amount, fee.ledger
        ));
        return;
    };
    let args = TransferArg {
        from_subaccount: Some(GLDT_SWAP_FEE_ACCOUNT),
        to: Account {
            owner: caller,
            subaccount: None,
        },
        fee: None,
        created_at_time: Some(now),
        memo: Some(memo),
        amount: amount.clone(),
    };
    let mut result = classify_mint(icrc1_transfer(fee.ledger, &args).await.ok(), false);
    if result == MintResult::NoAnswer {
        result = classify_mint(icrc1_transfer(fee.ledger, &args).await.ok(), true);
    }
    match result {
        MintResult::Ok(_) | MintResult::Duplicate(_) => {
            info!(%caller, %amount, memo = %memo_text, "swap fee refunded");
        }
        result => alert(format!(
            "the refund of {amount} e8s of swap fee to {caller} on ledger {} (memo {memo_text}) \
             was not confirmed ({result:?}); check the ledger and refund it by hand if it did \
             not arrive",
            fee.ledger
        )),
    }
}

/// Steps 2 to 4 of the reverse swap, for the swaps just recorded, whose fees were taken. An
/// NFT gldt_swap does not hold, or a swap that cannot be logged, stops the swap with nothing
/// burned: the swaps are removed and the fees refunded. The NFTs are held during the owner
/// check: an NFT checked before would be free to another swap during its await.
async fn check_and_swap(
    caller: Principal,
    batched_nfts: &GroupedNftsByCanister,
    swaps: &HashMap<SwapIndex, SwapInfo>,
    swap_ids: &[SwapIndex],
    fees: &[TakenFee],
) -> Result<(), SwapTokensForNftErrors> {
    let not_held = batched_nfts
        .validate_all_owned_by(ic_cdk::api::canister_self())
        .await
        .into_iter()
        .find_map(|res| res.err());
    let stop = match not_held {
        Some(err) => Some(SwapTokensForNftErrors::GeneralError(
            GeneralError::UserIsNotNftOwner(err.to_string()),
        )),
        None => None,
    };
    let prepared = match stop {
        Some(stop) => Err(stop),
        None => prepare_transactions(swaps).map_err(SwapTokensForNftErrors::from),
    };
    let prepared_transactions = match prepared {
        Ok(prepared) => prepared,
        Err(e) => {
            // nothing was burned and no NFT moved: the swaps leave no record (audit finding A17)
            mutate_state(|s| {
                for swap_id in swap_ids {
                    s.data.swap_system.remove_swap(swap_id);
                }
            });
            refund_fees(caller, fees).await;
            return Err(e);
        }
    };
    burn_transfer_and_reimburse(caller, swaps, swap_ids, prepared_transactions).await
}

/// Steps 2 to 4 of the reverse swap, once the NFTs are known to be held: the burns, the NFT
/// transfers and the refunds of NFTs not sent.
async fn burn_transfer_and_reimburse(
    caller: Principal,
    swaps: &HashMap<SwapIndex, SwapInfo>,
    swap_ids: &[SwapIndex],
    prepared_transactions: HashMap<SwapIndex, (SwapTransaction, PreparedTransaction)>,
) -> Result<(), SwapTokensForNftErrors> {
    // 2.1. Burn the GLDT of each swap. One burn per swap, with the
    // memo `GLDT-BN` and the swap index and a `created_at_time` stored in the step that sends it
    // ([`burn_call`]). A burn with no answer that settles it leaves its swap `Init`, with its
    // NFT not sent, and the settlement sends the same burn again: the ledger burns at most once
    // (audit finding A2). Every timestamp is stored, then every call sent, with no return
    // between them.
    let calls = mutate_state(|s| {
        let now = s.env.now_nanos();
        let here = s.env.canister_id();
        swap_ids
            .iter()
            .map(|index| {
                let call = burn_call(&mut s.data.swap_system, index, now, here);
                (index.clone(), call)
            })
            .collect::<Vec<_>>()
    });
    let replies = join_all(calls.iter().map(|(_, call)| async move {
        match call {
            Ok((ledger, args)) => Ok(send_burn(*ledger, args.clone()).await),
            Err(e) => Err(e.clone()),
        }
    }))
    .await;

    let mut burned_success: Vec<SwapIndex> = Vec::new();
    let mut burned_failed: Vec<(SwapIndex, String)> = Vec::new();
    for ((index, _), reply) in calls.into_iter().zip(replies) {
        let reply = match reply {
            Ok(reply) => reply,
            // nothing was sent
            Err(e) => {
                error!(%index, error = %e, "burn not sent");
                burned_failed.push((index, e));
                continue;
            }
        };
        match classify_burn(reply, false) {
            BurnResult::Ok(_) | BurnResult::Duplicate(_) => burned_success.push(index),
            BurnResult::Definite(e) => {
                burned_failed.push((index, format!("Token burn failed: {e:?}")));
            }
            result @ (BurnResult::NoAnswer | BurnResult::TooOld) => {
                error!(%index, ?result, "the burn's outcome is not known; the settlement sends it again");
            }
        }
    }

    mutate_state(|s| {
        let sys = &mut s.data.swap_system;
        sys.update_swaps_statuses(&burned_success, SwapStatus::Burned);
        for (idx, reason) in &burned_failed {
            sys.update_swaps_status(idx, SwapStatus::BurnFailed(reason.clone()));
        }
    });

    if burned_success.is_empty() {
        return Err(SwapTokensForNftErrors::GeneralError(
            GeneralError::CallError(
                "No token burn was confirmed; no NFT was sent. A burn whose answer was lost is \
                 settled later: refunded if it went through"
                    .into(),
            ),
        ));
    }

    // 3. Transfer NFTs
    let successful_swaps_set: HashSet<SwapIndex> = burned_success.iter().cloned().collect();
    let nfts_for_transfer: Vec<_> = swaps
        .values()
        .filter(|s| successful_swaps_set.contains(&s.index))
        .map(|s| s.nft.clone())
        .collect();

    let grouped_to_transfer = GroupedNftsByCanister::from_nfts(nfts_for_transfer.clone());
    let nft_transfer_results = grouped_to_transfer.batch_transfer_all(caller).await;

    let mut nft_transfer_success: Vec<SwapIndex> = Vec::new();
    let mut nft_transfer_failed: HashMap<SwapIndex, String> = HashMap::new();

    // each swap whose NFT was sent, by its own NFT's result; a swap whose burn did not succeed
    // had no NFT sent, so it gets no transfer status and no reimbursement
    for swap in swaps
        .values()
        .filter(|s| successful_swaps_set.contains(&s.index))
    {
        match nft_transfer_outcome(&nft_transfer_results, &swap.nft) {
            NftTransferOutcome::Moved => {
                nft_transfer_success.push(swap.index.clone());
            }
            NftTransferOutcome::Failed(err) => {
                nft_transfer_failed
                    .insert(swap.index.clone(), format!("Transfer error: {:?}", err));
            }
            NftTransferOutcome::NoEntry => {
                nft_transfer_failed.insert(
                    swap.index.clone(),
                    "NFT not found in transfer results".to_string(),
                );
            }
        }
    }

    mutate_state(|s| {
        let now = s.env.now_nanos();
        let sys = &mut s.data.swap_system;
        sys.update_swaps_statuses(&nft_transfer_success, SwapStatus::NftTransferred);
        for (idx, reason) in &nft_transfer_failed {
            sys.update_swaps_status(idx, SwapStatus::NftTransferFailed(reason.clone()));
            // fixed now: a trap before the refund call leaves a refund the settlement sends
            // with this timestamp, not one it reads as sent by 2.1.2
            fix_refund_timestamp(sys, idx, now);
        }
    });

    mutate_state(|s| {
        let sys = &mut s.data.swap_system;
        sys.update_swaps_statuses(&nft_transfer_success, SwapStatus::Minted);
        sys.update_swaps_statuses(&nft_transfer_success, SwapStatus::Complete);
    });

    let complete_swap_indices: Vec<_> = nft_transfer_success
        .iter()
        .filter_map(|idx| {
            let swap = read_state(|s| s.data.swap_system.swaps.get(idx).cloned())?;
            if swap.status == SwapStatus::Complete {
                Some((idx.clone(), swap))
            } else {
                None
            }
        })
        .collect();

    for (swap_index, _) in complete_swap_indices {
        let (transaction, prepared_transaction) = prepared_transactions.get(&swap_index).unwrap();
        if let Err(e) =
            icrc3_commit_prepared_transaction(transaction.clone(), prepared_transaction.timestamp)
        {
            ic_cdk::println!("Commit failed for swap_index {:?}: {:?}", swap_index, e);
            error!(
                "icrc3_commit_prepared_transaction failed for swap_index {:?}: {:?}",
                swap_index, e
            );
        } else {
            ic_cdk::println!(
                "Successfully committed transaction for swap_index {:?}",
                swap_index
            );
            info!(
                "Successfully committed transaction for swap_index {:?}",
                swap_index
            );
        }
    }

    // 4. Refund the swaps whose NFT was reported not sent: each on its own, with a fixed memo
    // and a timestamp stored before the call, so a retry by the settlement is deduplicated. The
    // swap fee is kept. An error reply can hide an NFT that moved, so the owner is asked first:
    // a swap whose NFT reached its user is complete, not refunded.
    let mut to_refund: Vec<SwapIndex> = read_state(|s| {
        s.data.swap_system.filter_swaps_by(swap_ids, |status| {
            matches!(status, SwapStatus::NftTransferFailed(_))
        })
    })
    .into_keys()
    .collect();
    to_refund.sort();
    for swap_index in refund_swaps(&IcSettleIo, &to_refund).await {
        // never trap here: it would undo what the last refund call recorded
        let Some((transaction, prepared_transaction)) = prepared_transactions.get(&swap_index)
        else {
            error!("no prepared transaction for swap_index {:?}", swap_index);
            continue;
        };
        if let Err(e) =
            icrc3_commit_prepared_transaction(transaction.clone(), prepared_transaction.timestamp)
        {
            error!(
                "icrc3_commit_prepared_transaction failed for swap_index {:?}: {:?}",
                swap_index, e
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::settlement::{BURN_MEMO_PREFIX, MINT_MEMO_PREFIX, REFUND_MEMO_PREFIX};

    #[test]
    fn each_fee_has_its_own_memo_and_its_refund_a_matching_one() {
        let first = next_fee_id();
        assert_ne!(first, next_fee_id());

        let fee = fee_memo(FEE_MEMO_PREFIX, 5);
        assert_eq!(fee.0.as_slice(), b"GLDT-FE\0\0\0\0\0\0\0\x05");
        let refund = fee_memo(FEE_REFUND_MEMO_PREFIX, 5);
        assert_eq!(&refund.0[..7], b"GLDT-FR");
        assert_eq!(&refund.0[7..], &fee.0[7..]);
        assert_ne!(fee, fee_memo(FEE_MEMO_PREFIX, 6));

        // no other transfer of gldt_swap uses these prefixes
        for other in [REFUND_MEMO_PREFIX, MINT_MEMO_PREFIX, BURN_MEMO_PREFIX] {
            assert_ne!(other, FEE_MEMO_PREFIX);
            assert_ne!(other, FEE_REFUND_MEMO_PREFIX);
        }
        assert_ne!(
            &crate::bridge::inbound::IN_MEMO_PREFIX[..],
            &FEE_MEMO_PREFIX[..]
        );
    }

    #[test]
    fn a_refund_returns_the_fee_less_the_ledger_fee() {
        assert_eq!(
            refund_amount(&Nat::from(100_000_000u64)),
            Some(Nat::from(90_000_000u64))
        );
        assert_eq!(
            refund_amount(&Nat::from(GLDT_TX_FEE + 1)),
            Some(Nat::from(1u64))
        );
        assert_eq!(refund_amount(&Nat::from(GLDT_TX_FEE)), None);
        assert_eq!(refund_amount(&Nat::from(0u64)), None);
    }
}
