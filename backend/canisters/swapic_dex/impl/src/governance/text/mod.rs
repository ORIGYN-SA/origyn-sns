//! The texts voters read before they vote. Amounts show the raw nat first and whole tokens in
//! brackets after it ("10000 (0.01 "ckUSDC")"), fee tiers show percent and pips, accounts use
//! the ICRC-1 text form. A symbol always stands in double quotes and a ledger's standards show
//! only names of the form ICRC-n, so neither can pass for the DEX's own words.
//!
//! SNS governance puts these texts into a markdown document, which the NNS dapp renders. So
//! every free text a ledger or a proposal supplied (symbols, standard names) is escaped for
//! markdown too, as the consent texts escape their values: it can add no line, turn no text
//! around, and start no heading, link, emphasis or HTML, and it is cut short, so a hostile
//! ledger cannot fill the proposal. Principals, accounts, hashes and numbers show as they are:
//! their text forms use only letters, digits, `-` and `.`, which mean nothing to markdown
//! there, and voters copy them to check them.
//!
//! A refusal (the validator's error to the proposer, the executor's failure reason) is plain
//! text, read as written: its free texts, a ledger's reject messages among them, get `plain`,
//! the same escape of hidden characters and the same cut, without the markdown escape.

use candid::Principal;
use swapic_dex_core::governance::{
    is_hidden, Approval, LedgerFacts, PauseUpdate, MAX_SYMBOL_BYTES,
};
use swapic_dex_core::journal::WithdrawalAmounts;
use swapic_dex_core::types::{
    Account, FeeTier, LedgerKind, Limits, PauseState, PauseSwitch, TokenInfo, TokenPauseBy,
};

use crate::custody::MAX_STUCK_PER_USER;
use crate::consent::escape;
use crate::state::config::limit_ranges;

/// The most standards an approval text names.
const MAX_STANDARDS_SHOWN: usize = 10;
/// Pips in one percent.
const PIPS_PER_PERCENT: u32 = 10_000;

/// The texts of a proposal's actions, numbered from 1, one per line.
pub fn proposal<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    texts
        .into_iter()
        .zip(1u32..)
        .map(|(text, number)| format!("{number}. {text}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `raw` units of a token with `decimals` decimals in whole tokens: 10000 with 6 decimals is
/// "0.01". The fraction has no trailing zeros.
pub fn whole_tokens(raw: u128, decimals: u8) -> String {
    let decimals = usize::from(decimals);
    let digits = format!("{raw:0>width$}", width = decimals.saturating_add(1));
    let split = digits.len().saturating_sub(decimals);
    let (whole, fraction) = digits
        .split_at_checked(split)
        .unwrap_or((digits.as_str(), ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{fraction}")
    }
}

/// `raw` units of a token as the raw nat with whole tokens in brackets.
pub fn amount(raw: u128, symbol: &str, decimals: u8) -> String {
    format!(
        "{raw} ({} {})",
        whole_tokens(raw, decimals),
        shown_symbol(symbol)
    )
}

fn token_amount(raw: u128, token: &TokenInfo) -> String {
    amount(raw, &token.symbol, token.decimals)
}

/// A fee in pips as percent: 500 pips is "0.05%".
pub fn percent(pips: u32) -> String {
    let whole = pips / PIPS_PER_PERCENT;
    let fraction = format!("{:04}", pips % PIPS_PER_PERCENT);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{whole}%")
    } else {
        format!("{whole}.{fraction}%")
    }
}

/// An account in the ICRC-1 text form.
pub fn account(account: &Account) -> String {
    icrc_ledger_types::icrc1::account::Account {
        owner: account.owner,
        subaccount: account.wire_subaccount(),
    }
    .to_string()
}

/// Principals in brackets, as text.
pub fn principals(list: &[Principal]) -> String {
    let texts: Vec<String> = list.iter().map(Principal::to_text).collect();
    format!("[{}]", texts.join(", "))
}

/// Bytes in lowercase hex, as module hashes are published.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `text`, which a ledger or a proposal supplied, as a refusal shows it, in plain text. Each
/// character is escaped as in Rust source: a hidden one (`is_hidden`) as its code point, a
/// backslash or a double quote with a backslash, so a newline reads `\u{a}`, a right-to-left
/// override `\u{202e}` and a quote `\"`. Then the text is cut to at most `max` bytes, between
/// two characters and never inside an escape. So it can add no line, turn nothing around, end
/// no quote, and grow no longer than `max`, however much escaping adds.
pub fn plain(text: &str, max: usize) -> String {
    cut_escaped(text, max, str::to_owned)
}

/// `text`, which a ledger or a proposal supplied, as voters read it in a proposal: `plain`, and
/// every ASCII punctuation character of the Rust escape also gets a backslash, as the consent
/// texts' `escape` gives it, so markdown shows it as written. Rendered as markdown, the text
/// reads exactly as `plain` shows it. The cut comes last, so it can start no markdown either.
pub fn escaped(text: &str, max: usize) -> String {
    cut_escaped(text, max, escape)
}

/// Each character of `text` escaped as in Rust source, then by `markdown`, cut to `max` bytes
/// between two escaped characters.
fn cut_escaped(text: &str, max: usize, markdown: impl Fn(&str) -> String) -> String {
    let mut shown = String::new();
    let mut rust = String::new();
    for character in text.chars() {
        rust.clear();
        match character {
            '\\' | '"' => {
                rust.push('\\');
                rust.push(character);
            }
            hidden if is_hidden(hidden) => rust.extend(hidden.escape_unicode()),
            visible => rust.push(visible),
        }
        let piece = markdown(&rust);
        if shown.len().saturating_add(piece.len()) > max {
            break;
        }
        shown.push_str(&piece);
    }
    shown
}

/// The most bytes a symbol the DEX accepts takes once escaped: such a symbol holds no hidden
/// character, and escaping makes at most four bytes of one (a backslash or a quote becomes
/// `\\\\` or `\\\"`), so it is never cut.
const MAX_SHOWN_SYMBOL_BYTES: usize = 4 * MAX_SYMBOL_BYTES;

/// A token symbol, escaped and in double quotes, so a reader always sees where it starts and
/// ends: a symbol such as `OK. Kind: DFINITY ledger code` cannot pass for the DEX's own words.
pub fn shown_symbol(symbol: &str) -> String {
    format!("\"{}\"", escaped(symbol, MAX_SHOWN_SYMBOL_BYTES))
}

/// A token symbol as a refusal shows it: `plain`, in double quotes.
pub fn plain_symbol(symbol: &str) -> String {
    format!("\"{}\"", plain(symbol, MAX_SHOWN_SYMBOL_BYTES))
}

/// Whether `name` has the form of an ICRC standard's name: "ICRC-" and one to five digits.
fn is_icrc_name(name: &str) -> bool {
    name.strip_prefix("ICRC-").is_some_and(|number| {
        (1..=5).contains(&number.len()) && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The ICRC standards a ledger lists, at most `MAX_STANDARDS_SHOWN` of them. Entries of any
/// other form are only counted, so a ledger cannot write a sentence of its own into the text.
fn standards(names: &[String]) -> String {
    let icrc: Vec<&String> = names.iter().filter(|name| is_icrc_name(name)).collect();
    let mut parts = Vec::new();
    if !icrc.is_empty() {
        let mut shown = icrc
            .iter()
            .take(MAX_STANDARDS_SHOWN)
            .map(|name| escaped(name, usize::MAX))
            .collect::<Vec<_>>()
            .join(", ");
        let more = icrc.len().saturating_sub(MAX_STANDARDS_SHOWN);
        if more > 0 {
            shown.push_str(&format!(" and {more} more"));
        }
        parts.push(shown);
    }
    match names.len().saturating_sub(icrc.len()) {
        0 => {}
        1 => parts.push("1 other entry not shown".to_owned()),
        other => parts.push(format!("{other} other entries not shown")),
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join("; ")
    }
}

/// ApproveToken: what the ledger answered, for voters to check before the vote. Its
/// controllers and module hash are the ones the proposal pins; a plan refuses any others.
pub fn approve_token(approval: &Approval, facts: &LedgerFacts) -> String {
    let symbol = shown_symbol(&facts.symbol);
    let minting = facts
        .minting_account
        .as_ref()
        .map_or_else(|| "none".to_owned(), account);
    let hash = facts
        .module_hash
        .as_ref()
        .map_or_else(|| "none".to_owned(), |hash| hex(hash));
    let kind = kind_text(approval.ledger_kind);
    format!(
        "Approve {symbol} (ledger {}). Decimals {}, fee {}. Standards: {}. Minting account: \
         {minting}. Ledger controllers: {}. Module hash: {hash}. The proposal pins these \
         controllers and this module hash: if the ledger has others when the proposal \
         executes, the approval fails. Kind: {kind}. After approval anyone can create pools \
         pairing {symbol} with any other approved token.",
        approval.ledger,
        facts.decimals,
        amount(facts.fee, &facts.symbol, facts.decimals),
        standards(&facts.standards),
        principals(&facts.controllers),
    )
}

/// What voters must know of a ledger kind. On a custom ledger a lost reply leaves its transfer
/// open until an SNS upgrade, and a stopped ledger is enough for that, so the text warns
/// that anyone can pile such transfers up to the cap on each principal.
fn kind_text(kind: LedgerKind) -> String {
    match kind {
        LedgerKind::Dfinity => "DFINITY ledger code; compare this hash with DFINITY's \
                                published ledger releases before voting"
            .to_owned(),
        LedgerKind::Other => format!(
            "custom ledger. If a reply from this ledger is lost, that transfer stays open \
             until an SNS upgrade settles it. Warning: a stopped ledger is enough to leave \
             transfers open this way, and anyone can pile them up, {MAX_STUCK_PER_USER} per \
             principal"
        ),
    }
}

/// AddFeeTier.
pub fn add_fee_tier(tier: FeeTier) -> String {
    let pips = tier.fee.pips();
    format!(
        "Add tier {} ({pips} pips), tick spacing {}.",
        percent(pips),
        tier.tick_spacing.get()
    )
}

/// RefreshTokenFee: the fee the ledger has now, and the fee the DEX holds.
pub fn refresh_token_fee(token: &TokenInfo, fee: u128) -> String {
    format!(
        "Read the fee of {} again: its ledger says {} now; the DEX has {}.",
        shown_symbol(&token.symbol),
        token_amount(fee, token),
        token_amount(token.fee, token)
    )
}

/// SetLimits: each limit the action sets, old value to new. `set` holds what the action
/// gives each limit, in the order of `limit_ranges`.
pub fn set_limits(old: &Limits, new: &Limits, set: &[Option<u32>; 11]) -> String {
    let changes: Vec<String> = limit_ranges(old)
        .into_iter()
        .zip(limit_ranges(new))
        .zip(set)
        .filter(|(_, value)| value.is_some())
        .map(|(((range, old), (_, new)), _)| format!("{} {old} → {new}", range.name))
        .collect();
    format!("Limits: {}.", changes.join("; "))
}

fn protocol_fee(divisor: u8) -> String {
    match u32::from(divisor) {
        0 => "off".to_owned(),
        divisor => {
            let basis_points = (2 * PIPS_PER_PERCENT / divisor).div_ceil(2);
            let whole = basis_points / 100;
            let fraction = format!("{:02}", basis_points % 100);
            let fraction = fraction.trim_end_matches('0');
            let share = if fraction.is_empty() {
                format!("{whole}%")
            } else {
                format!("{whole}.{fraction}%")
            };
            format!("1/{divisor} of every swap fee ({share})")
        }
    }
}

/// SetProtocolFee.
pub fn set_protocol_fee(old: u8, new: u8) -> String {
    format!(
        "Protocol fee: {} → {}.",
        protocol_fee(old),
        protocol_fee(new)
    )
}

fn switch_name(switch: PauseSwitch) -> &'static str {
    match switch {
        PauseSwitch::Swaps => "swaps",
        PauseSwitch::AddLiquidity => "add_liquidity",
        PauseSwitch::RemoveLiquidity => "remove_liquidity",
        PauseSwitch::Deposits => "deposits",
        PauseSwitch::Withdrawals => "withdrawals",
    }
}

fn running(paused: bool) -> &'static str {
    if paused {
        "paused"
    } else {
        "running"
    }
}

/// SetPaused: every switch the action sets, old state to new even when the two are the same,
/// and every other switch as unchanged. The executor writes each switch the action sets, so
/// one that a guardian key or another proposal changes during the vote is set back:
/// "withdrawals: running → running" says that withdrawals end up running.
pub fn set_paused(old: PauseState, update: &PauseUpdate) -> String {
    let switches: Vec<String> = update
        .switches()
        .into_iter()
        .map(|(switch, value)| {
            let name = switch_name(switch);
            let before = running(old.is_paused(switch));
            match value {
                Some(paused) => format!("{name}: {before} → {}", running(paused)),
                None => format!("{name}: unchanged ({before})"),
            }
        })
        .collect();
    format!("Set the pause switches. {}.", switches.join("; "))
}

/// SetGuardians.
pub fn set_guardians(old: &[Principal], new: &[Principal]) -> String {
    format!("Guardians: {} → {}.", principals(old), principals(new))
}

/// SetTokenPaused, pause.
pub fn pause_token(token: &TokenInfo) -> String {
    let symbol = shown_symbol(&token.symbol);
    format!(
        "Pause {symbol}: deposits and withdrawals of {symbol}, swaps and quotes through its \
         pools, and every liquidity action in its pools stop. Transfers already sent still \
         settle."
    )
}

fn paused_by(by: Option<TokenPauseBy>) -> String {
    match by {
        None => String::new(),
        Some(TokenPauseBy::Sns) => " (paused by an SNS vote)".to_owned(),
        Some(TokenPauseBy::Guardian) => " (paused by a guardian key)".to_owned(),
        Some(TokenPauseBy::Dex { transfer }) => format!(
            " (paused by the DEX itself when its ledger answered withdrawal {} with \
             InsufficientFunds)",
            transfer.0
        ),
    }
}

/// SetTokenPaused, unpause: who paused the token, and the fee its ledger has now, which the
/// DEX stores before the unpause.
pub fn unpause_token(token: &TokenInfo, fee: u128) -> String {
    format!(
        "Unpause {}{}. Its ledger's fee is {} now; the DEX has {} and stores the ledger's fee \
         first.",
        shown_symbol(&token.symbol),
        paused_by(token.paused_by),
        token_amount(fee, token),
        token_amount(token.fee, token)
    )
}

/// CollectProtocolFees. With `all`, the amount is what the fees hold now, less the fee.
pub fn collect_protocol_fees(
    token: &TokenInfo,
    amounts: WithdrawalAmounts,
    to: &Account,
    all: bool,
) -> String {
    let symbol = shown_symbol(&token.symbol);
    let fee = token_amount(amounts.fee, token);
    let sent = token_amount(amounts.amount, token);
    if all {
        format!(
            "Send all protocol fees of {symbol} to {}, less the ledger fee {fee}: {sent} now.",
            account(to)
        )
    } else {
        format!(
            "Send {sent} of protocol fees to {}. The protocol fees of {symbol} pay it plus \
             the ledger fee {fee}.",
            account(to)
        )
    }
}

#[cfg(test)]
mod tests;
