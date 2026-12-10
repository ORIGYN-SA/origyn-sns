use crate::bridge::inbound::{classify_mint, IcMinter, MintResult, Minter};
use crate::guards::{balancer_running, reject_anonymous_caller, GuardNft};
use crate::model::nft_batches::{
    nft_transfer_outcome, FromError, GroupedNftsByCanister, NftTransferOutcome,
};
use crate::model::settlement::mint_call;
use crate::state::{icrc3_commit_prepared_transaction, mutate_state, read_state, RuntimeState};
use crate::utils::prepare_transactions;
use bity_ic_canister_time::SECOND_IN_MS;
use candid::Principal;
use futures::future::join_all;
use gldt_swap_api_canister::swap_nft_for_tokens::SwapNftForTokensErrors;
pub use gldt_swap_api_canister::swap_nft_for_tokens::{
    Args as SwapNftForTokensArgs, Response as SwapNftForTokensResponse,
};
use gldt_swap_api_canister::swap_tokens_for_nft::RetryInMilliseconds;
use gldt_swap_common::general_error::GeneralError;
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{SwapIndex, SwapInfo, SwapStatus, SwapType};
use ic_cdk::api::msg_caller;
use ic_cdk::update;
use std::collections::{HashMap, HashSet};
use tracing::{error, info};
use utils::env::Environment;

#[update(guard = "crate::guards::small_arg")]
async fn swap_nft_for_tokens(args: SwapNftForTokensArgs) -> SwapNftForTokensResponse {
    swap_nft_for_tokens_impl(args).await
}

pub async fn swap_nft_for_tokens_impl(args: SwapNftForTokensArgs) -> SwapNftForTokensResponse {
    let _span = tracing::info_span!("SWAP_NFT_FOR_TOKENS").entered();

    let caller = msg_caller();
    let (swap_ids, ()) = forward_swap(caller, args, &mut MintOnIcp).await?;
    Ok(swap_ids)
}

/// Step 3 of the forward swap, the one step `swap_nft_for_tokens` and `swap_nft_for_evm` do
/// differently: what the caller gets for the NFTs that moved to gldt_swap.
pub(crate) trait ForwardPayout {
    /// The swap's own errors, or the payout's.
    type Error: From<SwapNftForTokensErrors>;
    /// Returned with the swap ids.
    type Receipt;

    /// The payout's own checks of `nfts`. They run after the swap's checks, and again right
    /// before the swaps are created, after the last await before the NFTs move: a refusal
    /// changes nothing and moves no NFT.
    fn check(&mut self, nfts: &HashSet<Nft>) -> Result<(), Self::Error>;

    /// Issues the GLDT of the swaps whose NFT moved (`moved`), each for the value its swap
    /// records.
    async fn issue(
        &mut self,
        caller: Principal,
        swaps: &HashMap<SwapIndex, SwapInfo>,
        moved: Vec<SwapIndex>,
    ) -> Result<Issued, Self::Error>;

    /// Runs in the `mutate_state` that marks the `issued` swaps `Minted` and every swap
    /// `Complete`, with no await since `issue`.
    fn record(
        &mut self,
        state: &mut RuntimeState,
        caller: Principal,
        swaps: &HashMap<SwapIndex, SwapInfo>,
        issued: &[SwapIndex],
    ) -> Self::Receipt;
}

/// What [`ForwardPayout::issue`] did.
pub(crate) struct Issued {
    /// The swaps whose GLDT was issued.
    pub issued: Vec<SwapIndex>,
    /// The swaps whose GLDT was not issued, each with the reason; their NFT is given back.
    pub failed: Vec<(SwapIndex, String)>,
    /// The swaps whose GLDT may have been issued: they stay `NftTransferredFrom`, and the
    /// settlement finishes them.
    pub unknown: Vec<SwapIndex>,
}

/// `swap_nft_for_tokens`: the GLDT is minted to the caller on ICP.
struct MintOnIcp;

impl ForwardPayout for MintOnIcp {
    type Error = SwapNftForTokensErrors;
    type Receipt = ();

    fn check(&mut self, _nfts: &HashSet<Nft>) -> Result<(), Self::Error> {
        Ok(())
    }

    /// One mint per swap, with the memo `GLDT-MT` and the swap index and a `created_at_time`
    /// stored in the step that sends it ([`mint_call`]). A mint with no answer that settles it
    /// leaves its swap `NftTransferredFrom`, and the settlement sends the same mint again: the
    /// ledger mints at most once (audit finding A2).
    async fn issue(
        &mut self,
        _caller: Principal,
        _swaps: &HashMap<SwapIndex, SwapInfo>,
        moved: Vec<SwapIndex>,
    ) -> Result<Issued, Self::Error> {
        // every timestamp stored, then every call sent, with no return between them
        let calls = mutate_state(|s| {
            let now = s.env.now_nanos();
            moved
                .into_iter()
                .map(|index| {
                    let call = mint_call(&mut s.data.swap_system, &index, now);
                    (index, call)
                })
                .collect::<Vec<_>>()
        });
        let replies = join_all(calls.iter().map(|(_, call)| async move {
            match call {
                Ok((ledger, args)) => Ok(IcMinter { ledger: *ledger }.transfer(args.clone()).await),
                Err(e) => Err(e.clone()),
            }
        }))
        .await;

        let mut issued = Issued {
            issued: Vec::new(),
            failed: Vec::new(),
            unknown: Vec::new(),
        };
        for ((index, _), reply) in calls.into_iter().zip(replies) {
            let reply = match reply {
                Ok(reply) => reply,
                // nothing was sent
                Err(e) => {
                    error!(%index, error = %e, "mint not sent");
                    issued.failed.push((index, e));
                    continue;
                }
            };
            match classify_mint(reply, false) {
                MintResult::Ok(_) | MintResult::Duplicate(_) => issued.issued.push(index),
                MintResult::Refused(e) => {
                    error!(%index, error = ?e, "mint refused");
                    issued
                        .failed
                        .push((index, format!("Token transfer failed: {e:?}")));
                }
                result @ (MintResult::NoAnswer | MintResult::TooOld) => {
                    error!(%index, ?result, "the mint's outcome is not known; the settlement sends it again");
                    issued.unknown.push(index);
                }
            }
        }
        Ok(issued)
    }

    fn record(
        &mut self,
        _state: &mut RuntimeState,
        _caller: Principal,
        _swaps: &HashMap<SwapIndex, SwapInfo>,
        _issued: &[SwapIndex],
    ) {
    }
}

/// The forward swap: the caller's NFTs move to gldt_swap and `payout` issues their GLDT.
/// Swaps whose GLDT was not issued get their NFT back.
pub(crate) async fn forward_swap<P: ForwardPayout>(
    caller: Principal,
    args: HashSet<Nft>,
    payout: &mut P,
) -> Result<(Vec<SwapIndex>, P::Receipt), P::Error> {
    reject_anonymous_caller()
        .map_err(|e| SwapNftForTokensErrors::GeneralError(GeneralError::InvalidPrincipal(e)))?;

    if args.is_empty() {
        return Err(
            SwapNftForTokensErrors::GeneralError(GeneralError::EmptyArgs(
                "There were no NFTs provided for swap".to_string(),
            ))
            .into(),
        );
    }

    if args.len() > 100 {
        return Err(SwapNftForTokensErrors::Limit(
            "You may only swap 100 in any given request. batch your calls in batches of 100"
                .to_string(),
        )
        .into());
    }

    if balancer_running() {
        return Err(SwapNftForTokensErrors::Retry(RetryInMilliseconds(
            SECOND_IN_MS * 30,
            "the supply is currently being balanced. please try again in 15 seconds".to_string(),
        ))
        .into());
    }

    read_state(|s| s.data.swap_configs.validate_nfts(&args))
        .map_err(SwapNftForTokensErrors::from)?;

    payout.check(&args)?;

    let batched_nfts = GroupedNftsByCanister::from_nfts(args.clone());

    batched_nfts
        .validate_all_owned_by(caller)
        .await
        .into_iter()
        .find_map(|res| res.err())
        .map_or(Ok(()), |err| {
            Err(SwapNftForTokensErrors::GeneralError(
                GeneralError::UserIsNotNftOwner(err.to_string()),
            ))
        })?;

    // An NFT another swap is on, or reserved for a failed swap that is not settled, is not
    // free: the settlement of that swap decides what it owes by where the NFT is. This check
    // and the guards below run with no await between them, so no other swap can take one of
    // these NFTs after the check.
    let in_use = read_state(|s| s.data.swap_system.nfts_in_use());
    if let Some(nft) = args.iter().find(|nft| in_use.contains(nft)) {
        return Err(
            SwapNftForTokensErrors::GeneralError(GeneralError::AlreadyProcessing(format!(
                "NFT {} of {} is held for another swap",
                nft.id, nft.canister_id
            )))
            .into(),
        );
    }

    let _nft_guards: Vec<_> = args
        .iter()
        .map(|nft| {
            GuardNft::new(nft.clone()).map_err(|e| {
                error!("NFT guard creation failed: {:?}", e);
                SwapNftForTokensErrors::GeneralError(GeneralError::AlreadyProcessing(e))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    // the state may have changed during the ownership check
    payout.check(&args)?;

    // 1. Create swaps
    let swaps = mutate_state(|s| {
        s.data.swap_system.create_swaps_batch(
            SwapType::Forward,
            caller,
            args.clone(),
            &s.data.swap_configs,
        )
    })
    .map_err(|e| {
        error!("Failed to create swaps: {:?}", e);
        SwapNftForTokensErrors::GeneralError(e)
    })?;

    let swap_ids: Vec<candid::Nat> = swaps.keys().cloned().collect();

    let mut dropped = Vec::new();
    let result = transfer_issue_and_reimburse(
        caller,
        &batched_nfts,
        &swaps,
        &swap_ids,
        payout,
        &mut dropped,
    )
    .await;
    // however the steps ended, this call's swaps leave the active swaps
    mutate_state(|s| {
        s.data
            .swap_system
            .finalize_call_swaps(&swap_ids, &s.data.nft_guards)
    });
    let receipt = result?;
    Ok((
        swap_ids
            .into_iter()
            .filter(|id| !dropped.contains(id))
            .collect(),
        receipt,
    ))
}

/// Removes the swaps `ids`, whose NFT never moved: they leave no record, so a caller cannot
/// grow the failed swaps for free with NFTs it did not approve (audit finding A17).
fn drop_swaps(ids: &[SwapIndex]) {
    mutate_state(|s| {
        for id in ids {
            s.data.swap_system.remove_swap(id);
        }
    });
}

/// Steps 2 to 4 of the forward swap, for the swaps [`forward_swap`] just created. It finalizes
/// them however this returns. The swaps whose NFT the NFT canister refused to move are
/// removed, and their ids added to `dropped`.
async fn transfer_issue_and_reimburse<P: ForwardPayout>(
    caller: Principal,
    batched_nfts: &GroupedNftsByCanister,
    swaps: &HashMap<SwapIndex, SwapInfo>,
    swap_ids: &[SwapIndex],
    payout: &mut P,
    dropped: &mut Vec<SwapIndex>,
) -> Result<P::Receipt, P::Error> {
    let prepared_transactions = match prepare_transactions(swaps) {
        Ok(prepared) => prepared,
        Err(e) => {
            // nothing was sent and no NFT moved
            drop_swaps(swap_ids);
            dropped.extend_from_slice(swap_ids);
            return Err(SwapNftForTokensErrors::from(e).into());
        }
    };
    ic_cdk::println!("prepared_transactions {:?}", prepared_transactions);

    // 2. Transfer NFTs
    let transfer_results = batched_nfts.batch_transfer_from_all(caller).await;

    let mut successful_swap_ids = Vec::new();
    let mut failed_swaps: HashMap<SwapIndex, String> = HashMap::new();
    let mut unknown = 0usize;

    // each swap by its own NFT's result
    for swap in swaps.values() {
        match nft_transfer_outcome(&transfer_results, &swap.nft) {
            NftTransferOutcome::Moved => {
                successful_swap_ids.push(swap.index.clone());
            }
            // the NFT did not move: the swap leaves no record (audit finding A17)
            NftTransferOutcome::Failed(FromError::Refused(err)) => {
                info!(
                    "swap {}: NFT {} of {} not moved: {err:?}",
                    swap.index, swap.nft.id, swap.nft.canister_id
                );
                dropped.push(swap.index.clone());
            }
            // the NFT may have moved: the swap stays `Init`, which reserves the NFT, and the
            // settlement asks the NFT canister who holds it (audit finding A2)
            NftTransferOutcome::Failed(FromError::Unknown(reason)) => {
                unknown += 1;
                error!(
                    "swap {}: whether NFT {} of {} moved is not known: {reason}",
                    swap.index, swap.nft.id, swap.nft.canister_id
                );
            }
            NftTransferOutcome::NoEntry => {
                failed_swaps.insert(
                    swap.index.clone(),
                    "NFT not found in transfer results".to_string(),
                );
            }
        }
    }

    drop_swaps(dropped);
    mutate_state(|s| {
        let swap_system = &mut s.data.swap_system;

        swap_system.update_swaps_statuses(&successful_swap_ids, SwapStatus::NftTransferredFrom);

        for (swap_index, error_msg) in &failed_swaps {
            swap_system.update_swaps_status(
                swap_index,
                SwapStatus::NftTransferFromFailed(error_msg.clone()),
            );
        }
    });

    if successful_swap_ids.is_empty() {
        let msg = if unknown > 0 {
            format!(
                "Whether {unknown} NFT(s) moved is not known; no GLDT was sent. Those swaps are \
                 settled later: an NFT that moved is given back."
            )
        } else {
            "No NFT transfers succeeded; tokens are not transferred.".to_string()
        };
        return Err(SwapNftForTokensErrors::GeneralError(GeneralError::CallError(msg)).into());
    }

    // 3. Issue the GLDT
    let issued = payout.issue(caller, swaps, successful_swap_ids).await?;

    let receipt = mutate_state(|s| {
        let receipt = payout.record(s, caller, swaps, &issued.issued);
        let swap_system = &mut s.data.swap_system;
        // `Minted` also on the EVM path, where the GLDT was issued as an EVM voucher
        swap_system.update_swaps_statuses(&issued.issued, SwapStatus::Minted);
        for (swap_id, reason) in &issued.failed {
            swap_system.update_swaps_status(swap_id, SwapStatus::MintFailed(reason.clone()));
        }
        swap_system.update_swaps_statuses(swap_ids, SwapStatus::Complete);
        receipt
    });

    info!("All token transfers completed");
    let complete_swaps = read_state(|s| s.data.swap_system.filter_completed_swaps(swap_ids));

    for (swap_index, _) in complete_swaps {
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

    // 4. Reimburse failed swaps
    let swaps_to_reimburse = read_state(|s| s.data.swap_system.filter_swaps_to_reimburse(swap_ids));

    let nfts_for_reimburse: Vec<_> = swaps_to_reimburse.values().map(|s| s.nft.clone()).collect();

    let grouped_to_transfer = GroupedNftsByCanister::from_nfts(nfts_for_reimburse.clone());
    let nft_transfer_results = grouped_to_transfer.batch_transfer_all(caller).await;

    let mut nft_transfer_success: Vec<SwapIndex> = Vec::new();
    let mut nft_transfer_failed: HashMap<SwapIndex, String> = HashMap::new();

    for swap in swaps_to_reimburse.values() {
        match nft_transfer_outcome(&nft_transfer_results, &swap.nft) {
            NftTransferOutcome::Moved => {
                nft_transfer_success.push(swap.index.clone());
            }
            NftTransferOutcome::Failed(err) => {
                nft_transfer_failed
                    .insert(swap.index.clone(), format!("NFT transfer error: {:?}", err));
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
        let swap_system = &mut s.data.swap_system;
        swap_system.update_swaps_statuses(&nft_transfer_success, SwapStatus::Reimbursed);
        for (idx, reason) in &nft_transfer_failed {
            swap_system.update_swaps_status(idx, SwapStatus::ReimburseFailed(reason.clone()));
        }
    });

    Ok(receipt)
}
