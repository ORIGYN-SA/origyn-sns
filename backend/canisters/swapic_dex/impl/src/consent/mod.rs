//! ICRC-21: the text a wallet shows before the user signs a call to the DEX.
//!
//! The text comes from the same checks the method runs. The argument is decoded under the
//! method's own limits (`limits::decode`), then checked by the method's own checks
//! (`flows::checks`, `custody::check_deposit`, `custody::check_withdraw`), and the text is
//! built from the values they return. A call those checks refuse gets the refusal, never a
//! text. Checks that read a DEX balance or the price are left to the call: both can change
//! before it runs, and the call makes them itself.
//!
//! Any caller may ask, the anonymous principal included: a wallet may ask before it knows
//! who signs. Asking changes nothing and reads only public state. Every text is in English
//! and every time is in UTC.

mod format;
mod texts;

use candid::Principal;
use icrc_ledger_types::icrc21::errors::{ErrorInfo, Icrc21Error};
use icrc_ledger_types::icrc21::requests::{
    ConsentMessageMetadata, ConsentMessageRequest, DisplayMessageType,
};
use icrc_ledger_types::icrc21::responses::{ConsentInfo, ConsentMessage};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::PositionId;

use crate::limits::inspect::shown_name;
use crate::limits::{self, Argument};

pub use texts::{escape, Field, FieldValue, Message};

/// The methods with an approval text. Every other method gets `UnsupportedCanisterCall`.
pub const COVERED_METHODS: [&str; 8] = [
    "deposit",
    "withdraw",
    "swap",
    "create_pool",
    "open_position",
    "add_liquidity",
    "remove_liquidity",
    "collect_fees",
];

/// The language of every text, whatever the request asks for.
pub const LANGUAGE: &str = "en";

/// The `icrc21_canister_call_consent_message` method: the text of a call to `request.method`
/// with the argument `request.arg`, as the request's device asks for it (markdown when it
/// names none).
pub fn consent_message(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    request: &ConsentMessageRequest,
) -> Result<ConsentInfo, Icrc21Error> {
    let message = message(store, caller, dex, now, &request.method, &request.arg)?;
    let consent_message = match request.user_preferences.device_spec {
        Some(DisplayMessageType::FieldsDisplay) => {
            ConsentMessage::FieldsDisplayMessage(message.fields_display())
        }
        Some(DisplayMessageType::GenericDisplay) | None => {
            ConsentMessage::GenericDisplayMessage(message.markdown())
        }
    };
    Ok(ConsentInfo {
        consent_message,
        metadata: ConsentMessageMetadata {
            language: LANGUAGE.to_string(),
            utc_offset_minutes: None,
        },
    })
}

/// The text of a call to `method` with the argument bytes `arg`, made by `caller`.
pub fn message(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    method: &str,
    arg: &[u8],
) -> Result<Message, Icrc21Error> {
    let text = match method {
        "deposit" => texts::deposit(store, signer(caller), &argument(method, arg)?),
        "withdraw" => texts::withdraw(store, signer(caller), dex, &argument(method, arg)?),
        "swap" => texts::swap(store, signer(caller), dex, now, &argument(method, arg)?),
        "create_pool" => texts::create_pool(store, now, &argument(method, arg)?),
        "open_position" => {
            texts::open_position(store, signer(caller), now, &argument(method, arg)?)
        }
        "add_liquidity" => {
            let args: texts::AddLiquidityArgs = argument(method, arg)?;
            let caller = position_signer(store, caller, args.position_id);
            texts::add_liquidity(store, caller, now, &args)
        }
        "remove_liquidity" => {
            let args: texts::RemoveLiquidityArgs = argument(method, arg)?;
            let caller = position_signer(store, caller, args.position_id);
            texts::remove_liquidity(store, caller, dex, now, &args)
        }
        "collect_fees" => {
            let args: texts::CollectFeesArgs = argument(method, arg)?;
            let caller = position_signer(store, caller, args.position_id);
            texts::collect_fees(store, caller, dex, &args)
        }
        other => {
            return Err(Icrc21Error::UnsupportedCanisterCall(ErrorInfo {
                description: format!(
                    "Swapic DEX has no approval text for the method {:?}; it has one for {}",
                    shown_name(other),
                    COVERED_METHODS.join(", ")
                ),
            }))
        }
    };
    text.map_err(|reason| {
        Icrc21Error::ConsentMessageUnavailable(ErrorInfo {
            description: format!("Swapic DEX would refuse this {method} call: {reason}"),
        })
    })
}

/// The argument of `method`, decoded under the method's own limits. An argument the method
/// would not decode gets no text.
fn argument<A: Argument<Decoded = (A,)>>(method: &str, arg: &[u8]) -> Result<A, Icrc21Error> {
    limits::decode::<A>(arg)
        .map(|(argument,)| argument)
        .map_err(|refusal| {
            Icrc21Error::UnsupportedCanisterCall(ErrorInfo {
                description: format!("{method}: {refusal}"),
            })
        })
}

/// Stands for the signer when the anonymous principal asks: the checks then run with a
/// principal that may hold accounts, and the text names no principal it did not get. The
/// management canister signs no call, so it is never anyone's real account.
pub const ANONYMOUS_STAND_IN: Principal = Principal::management_canister();

/// The principal the checks run with: the caller, or the stand-in for an anonymous caller.
/// The text never shows it: the caller's own accounts read "the account you sign with".
fn signer(caller: Principal) -> Principal {
    if caller == Principal::anonymous() {
        ANONYMOUS_STAND_IN
    } else {
        caller
    }
}

/// The principal the checks of a call on a position run with: the caller, or for an
/// anonymous caller the position owner's principal, the only one whose call could run.
fn position_signer(store: &impl Store, caller: Principal, position_id: u64) -> Principal {
    if caller == Principal::anonymous() {
        store
            .position(PositionId(position_id))
            .map_or(caller, |position| position.owner.owner)
    } else {
        caller
    }
}

#[cfg(test)]
mod tests;
