use candid::{CandidType, Nat, Principal};
use ic_cdk::update;
use serde::Deserialize;
use swapic_dex_api_canister::{Account as WireAccount, LedgerKind as WireLedgerKind};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{EventId, TokenInfo};

use crate::env::IcEnv;
use crate::state::mutate_state;
use crate::wire::{account_from_wire, ledger_kind_from_wire, u128_from_nat};

/// A token as the approval proposal would name it.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct DebugApproveTokenArgs {
    pub ledger: Principal,
    pub symbol: String,
    pub decimals: u8,
    pub fee: Nat,
    pub minting_account: Option<WireAccount>,
    pub ledger_kind: WireLedgerKind,
}

/// Approves a token with a `TokenApproved` event, as the SNS approval would, for the custody
/// tests. Returns the token id.
#[update(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_approve_token(args: DebugApproveTokenArgs) -> Result<u32, String> {
    let fee = u128_from_nat(&args.fee).ok_or("the fee does not fit 128 bits")?;
    let minting_account = args
        .minting_account
        .as_ref()
        .map(account_from_wire)
        .transpose()
        .map_err(|error| format!("{error:?}"))?;
    let ledger_kind = ledger_kind_from_wire(args.ledger_kind);
    mutate_state(|state| {
        if state.store.token_by_ledger(&args.ledger).is_some() {
            return Err("the ledger is approved already".to_string());
        }
        let mut overlay = Overlay::new(&state.store);
        let id = overlay
            .alloc_token_id()
            .map_err(|error| format!("{error:?}"))?;
        let token = TokenInfo {
            ledger: args.ledger,
            symbol: args.symbol.clone(),
            decimals: args.decimals,
            fee,
            minting_account,
            approved_event: EventId(state.log.len()),
            paused: false,
            ledger_kind,
            ledger_module_hash: None,
            ledger_controllers: Vec::new(),
            paused_by: None,
        };
        overlay.set_token(id, token);
        let kind = EventKind::TokenApproved {
            token: id,
            ledger: args.ledger,
            symbol: args.symbol,
            decimals: args.decimals,
            fee,
            minting_account,
            ledger_kind,
            ledger_controllers: Vec::new(),
            ledger_module_hash: None,
        };
        let changes = overlay.into_changes();
        state
            .commit(&IcEnv, kind, changes)
            .map(|_| id.0)
            .map_err(|error| format!("{error:?}"))
    })
}
