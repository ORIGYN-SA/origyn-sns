//! Values as the text a person reads. The rebuilt state and the live answers go through the
//! same functions, so two values compare equal exactly when their texts do.

use candid::{Int, Nat, Principal};
use swapic_dex_api_canister::Account as WireAccount;
use swapic_dex_core::governance::is_hidden;
use swapic_dex_core::types::Account;

#[cfg(test)]
mod tests;

/// A `nat` in plain decimal digits.
pub fn nat(value: &Nat) -> String {
    value.0.to_str_radix(10)
}

/// An `int` in plain decimal digits.
pub fn int(value: &Int) -> String {
    value.0.to_str_radix(10)
}

/// Text in quotes, with control characters escaped.
pub fn text(value: &str) -> String {
    format!("{value:?}")
}

/// `value` with the backslash and every character `is_hidden` names (controls such as the
/// newline and ESC, format characters, the line and paragraph separators, the default
/// ignorables) written as `\u{..}`. Text from the DEX, a node, a gateway or a ledger can
/// then neither start a line of the output nor reach the terminal as a command.
pub fn visible(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character == '\\' || is_hidden(character) {
                character.escape_unicode().to_string()
            } else {
                character.to_string()
            }
        })
        .collect()
}

/// `none`, or the value.
pub fn option<T>(value: Option<T>, show: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| "none".to_owned(), show)
}

/// Items between brackets, comma separated.
pub fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(", "))
}

pub fn principals(values: &[Principal]) -> String {
    list(values.iter().map(Principal::to_text))
}

/// An account: the owner alone for the default subaccount, else the owner, a dot and the
/// subaccount in hex.
pub fn account(owner: Principal, subaccount: Option<&[u8]>) -> String {
    match subaccount {
        Some(bytes) if bytes.iter().any(|byte| *byte != 0) => {
            format!("{owner}.{}", hex::encode(bytes))
        }
        _ => owner.to_text(),
    }
}

pub fn core_account(value: &Account) -> String {
    account(value.owner, Some(&value.subaccount))
}

pub fn wire_account(value: &WireAccount) -> String {
    account(value.owner, value.subaccount.as_deref())
}
