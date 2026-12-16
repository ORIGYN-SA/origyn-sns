//! The approval texts and the standards on PocketIC: a swap runs exactly as its text shows it
//! (finding C5), anyone may ask for a text and asking changes nothing, and ICRC-10 lists the
//! two standards the DEX supports.

use candid::{decode_one, encode_args, encode_one, Nat, Principal};
use icrc_ledger_types::icrc21::errors::Icrc21Error;
use icrc_ledger_types::icrc21::requests::{
    ConsentMessageMetadata, ConsentMessageRequest, ConsentMessageSpec, DisplayMessageType,
};
use icrc_ledger_types::icrc21::responses::{ConsentInfo, ConsentMessage, FieldsDisplay, Value};
use swapic_dex_api_canister::swap::{self, SwapOk};
use swapic_dex_api_canister::{
    Account as WireAccount, DeliveryRecord, Destination, EventKindView, SourceKind, SwapMode,
    SwappedRecord,
};
use utils::icrcs::icrc10::icrc10_supported_standards::SupportedStandard;

use crate::swapic_dex_suite::setup::custody::{alice, bob, sub, wire, with_custody, CustodyEnv};
use crate::swapic_dex_suite::setup::gate::{caller_canister, query_only};
use crate::swapic_dex_suite::setup::safety::inspect_refusal;
use crate::swapic_dex_suite::setup::trading::{
    exact_input, exact_output, from_dex, from_wallet, raw, swap_args, to_wallet, FEE_LOW,
    FEE_MEDIUM,
};
use crate::swapic_dex_suite::setup::with_installed_dex;

const CONSENT: &str = "icrc21_canister_call_consent_message";

fn request(method: &str, arg: Vec<u8>) -> ConsentMessageRequest {
    ConsentMessageRequest {
        method: method.to_string(),
        arg,
        user_preferences: ConsentMessageSpec {
            metadata: ConsentMessageMetadata {
                language: "en".to_string(),
                utc_offset_minutes: None,
            },
            device_spec: Some(DisplayMessageType::FieldsDisplay),
        },
    }
}

/// The fields of the text `sender` gets for a call of `method` with `arg`. Asking changes
/// nothing.
fn fields_of(c: &CustodyEnv, sender: Principal, method: &str, arg: Vec<u8>) -> FieldsDisplay {
    let request = request(method, arg);
    let reply: Result<ConsentInfo, Icrc21Error> =
        c.changes_nothing(|| c.update(sender, CONSENT, &request));
    match reply.expect("no text").consent_message {
        ConsentMessage::FieldsDisplayMessage(fields) => fields,
        other => panic!("not the fields: {other:?}"),
    }
}

/// The value of the field labeled `label`.
#[track_caller]
fn field<'a>(fields: &'a FieldsDisplay, label: &str) -> &'a Value {
    fields
        .fields
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, value)| value)
        .unwrap_or_else(|| panic!("no field {label:?}: {fields:?}"))
}

fn text(content: impl Into<String>) -> Value {
    Value::Text {
        content: content.into(),
    }
}

/// `amount` of the token on `ledger`, as the fields show an amount.
fn amount(c: &CustodyEnv, ledger: Principal, amount: &Nat) -> Value {
    let token = c
        .dex
        .tokens()
        .into_iter()
        .find(|token| token.ledger == ledger)
        .expect("the token is approved");
    Value::TokenAmount {
        decimals: token.decimals,
        amount: u64::try_from(raw(amount)).expect("the amount fits 64 bits"),
        symbol: token.symbol,
    }
}

/// A token as the texts name it: its symbol, then its ledger.
fn name(c: &CustodyEnv, ledger: Principal) -> String {
    let symbol = c
        .dex
        .tokens()
        .into_iter()
        .find(|token| token.ledger == ledger)
        .expect("the token is approved")
        .symbol;
    format!("{symbol} ({ledger})")
}

/// An account of the signer as the texts show it.
fn own(account: &WireAccount) -> String {
    match &account.subaccount {
        Some(subaccount) if subaccount.iter().any(|byte| *byte != 0) => {
            let hex: String = subaccount
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            format!("the account you sign with, subaccount {hex}")
        }
        _ => "the account you sign with".to_string(),
    }
}

fn tier(fee: u32) -> &'static str {
    match fee {
        FEE_LOW => "0.05%",
        FEE_MEDIUM => "0.3%",
        other => panic!("no tier {other} in these tests"),
    }
}

/// The route a swap ran, as a text shows a route: each token by its name, each pool by its
/// fee tier, in swap order.
fn route_ran(c: &CustodyEnv, swapped: &SwappedRecord) -> String {
    let mut route = name(c, swapped.token_in);
    let mut token = swapped.token_in;
    for hop in &swapped.hops {
        let (token_in, token_out) = if hop.zero_for_one {
            (hop.pool.token0, hop.pool.token1)
        } else {
            (hop.pool.token1, hop.pool.token0)
        };
        assert_eq!(token_in, token, "the hops do not chain");
        route.push_str(&format!(
            " → {} pool → {}",
            tier(hop.pool.fee),
            name(c, token_out)
        ));
        token = token_out;
    }
    assert_eq!(token, swapped.token_out, "the route ends elsewhere");
    route
}

/// The Swapped event the swap wrote as event `id`.
fn swapped(c: &CustodyEnv, id: u64) -> SwappedRecord {
    let page = c.dex.events(id, 1);
    match page.events.into_iter().next().and_then(|event| event.kind) {
        Some(EventKindView::Swapped(record)) => *record,
        other => panic!("event {id} is no swap: {other:?}"),
    }
}

/// Sends `arg`, the bytes a text was made for, to `swap` from `sender`, as they are.
fn swap_bytes(c: &CustodyEnv, sender: Principal, arg: Vec<u8>) -> SwapOk {
    let answer = c
        .dex
        .ingress(sender, "swap", arg)
        .expect("the swap was refused");
    let reply: swap::Response = decode_one(&answer).unwrap();
    reply.expect("the swap failed")
}

/// The text a wallet shows for some argument bytes, and the swap those same bytes run: the
/// accounts, the route, the tokens and the amounts the text shows are the ones the Swapped
/// event records. Both fake tokens are named FAKE, so only their ledgers tell them apart in
/// the route.
#[test]
fn finding_c5_consent_matches_execution() {
    with_custody(|c| {
        c.liquid_pool(c.fake, c.icrc, FEE_MEDIUM);
        c.liquid_pool(c.icrc, c.fake_other, FEE_LOW);

        // Exact input over two hops, from alice's DEX balance to bob's wallet.
        let payer = alice();
        c.deposit_ok(c.fake, payer, 100_000);
        let route = exact_input(
            c.fake,
            &[(c.icrc, FEE_MEDIUM), (c.fake_other, FEE_LOW)],
            100_000,
            90_000,
        );
        let arg = encode_one(swap_args(route, from_dex(payer), to_wallet(bob()))).unwrap();
        let shown = fields_of(c, payer.owner, "swap", arg.clone());
        // Any caller may ask, the anonymous principal included, and gets the same text.
        assert_eq!(
            fields_of(c, Principal::anonymous(), "swap", arg.clone()),
            shown
        );
        let ok = swap_bytes(c, payer.owner, arg);
        let ran = swapped(c, ok.event_id);

        assert_eq!(shown.intent, "Swap on Swapic DEX");
        assert_eq!(ran.mode, SwapMode::ExactInput);
        assert_eq!(
            field(&shown, "You pay"),
            &amount(c, ran.token_in, &ran.amount_in)
        );
        assert_eq!(
            field(&shown, "You receive at least"),
            &amount(c, ran.token_out, &ran.amount_limit)
        );
        assert_eq!(
            (ran.source, &ran.from),
            (SourceKind::DexBalance, &wire(payer))
        );
        assert_eq!(
            field(&shown, "Paid from"),
            &text(format!("your Swapic DEX balance ({})", own(&ran.from)))
        );
        let DeliveryRecord::Wallet { to, token, fee, .. } = &ran.delivery else {
            panic!("not to a wallet: {:?}", ran.delivery);
        };
        assert_eq!((to, *token), (&wire(bob()), c.fake_other.ledger));
        assert_eq!(
            field(&shown, "Sent to"),
            &text(format!("the wallet of {}", to.owner))
        );
        assert_eq!(
            field(
                &shown,
                "Ledger fee of the delivery, taken from the swap output"
            ),
            &amount(c, *token, fee)
        );
        assert_eq!(field(&shown, "Route"), &text(route_ran(c, &ran)));
        assert_eq!(ran.hops.len(), 2);
        assert!(raw(&ran.amount_out) >= raw(&ran.amount_limit));

        // Exact output over the same pools the other way, from a wallet subaccount to the
        // signer's own DEX balance.
        let payer = sub(alice().owner, 5);
        c.ready_to_deposit(c.fake_other, payer, 20_000);
        let route = exact_output(
            c.fake,
            &[(c.fake_other, FEE_LOW), (c.icrc, FEE_MEDIUM)],
            10_000,
            20_000,
        );
        let own_balance = Destination::DexBalance { account: None };
        let arg = encode_one(swap_args(route, from_wallet(payer), own_balance)).unwrap();
        let shown = fields_of(c, payer.owner, "swap", arg.clone());
        let ok = swap_bytes(c, payer.owner, arg);
        let ran = swapped(c, ok.event_id);

        assert_eq!(ran.mode, SwapMode::ExactOutput);
        assert_eq!(
            field(&shown, "You pay at most"),
            &amount(c, ran.token_in, &ran.amount_limit)
        );
        assert_eq!(
            field(&shown, "You receive exactly"),
            &amount(c, ran.token_out, &ran.amount_out)
        );
        assert_eq!((ran.source, &ran.from), (SourceKind::Wallet, &wire(payer)));
        assert_eq!(
            field(&shown, "Paid from"),
            &text(format!("your wallet ({})", own(&ran.from)))
        );
        let DeliveryRecord::DexBalance { account, token, .. } = &ran.delivery else {
            panic!("not to a DEX balance: {:?}", ran.delivery);
        };
        assert_eq!(*token, c.fake.ledger);
        assert_eq!(account.owner, payer.owner);
        assert_eq!(
            field(&shown, "Sent to"),
            &text(format!("your Swapic DEX balance ({})", own(account)))
        );
        assert_eq!(field(&shown, "Route"), &text(route_ran(c, &ran)));
        assert_eq!(ran.hops.len(), 2);
        // The unused input goes back to the wallet that paid, as the text says.
        let Value::Text { content: unused } = field(&shown, "Anything unused") else {
            panic!("the unused part is no text");
        };
        assert!(
            unused.starts_with("goes back to the wallet it came from, minus the ledger fee of "),
            "{unused}"
        );
        let Some(DeliveryRecord::Wallet { to, token, .. }) = &ran.leftover else {
            panic!("the unused input did not go back: {:?}", ran.leftover);
        };
        assert_eq!((to, *token), (&wire(payer), c.fake_other.ledger));
    });
}

/// ICRC-10 lists ICRC-10 and ICRC-21, to a query from the anonymous principal and to a call
/// from another canister alike. Sent by ingress, which asks for the update route, the query is
/// refused, and the DEX pays nothing.
#[test]
fn hardening_58_icrc10_lists_icrc10_and_icrc21() {
    with_installed_dex(|env| {
        let expected = vec![
            SupportedStandard {
                name: "ICRC-10".to_string(),
                url: "https://github.com/dfinity/ICRC/blob/main/ICRCs/ICRC-10/ICRC-10.md"
                    .to_string(),
            },
            SupportedStandard {
                name: "ICRC-21".to_string(),
                url: "https://github.com/dfinity/wg-identity-authentication/blob/main/topics/ICRC-21/icrc_21_consent_msg.md"
                    .to_string(),
            },
        ];
        let method = "icrc10_supported_standards";
        let none = encode_args(()).unwrap();
        let (answer, cycles) = env.ingress_cost(Principal::anonymous(), method, none.clone());
        assert_eq!(inspect_refusal(answer), query_only(method));
        assert_eq!(cycles, 0);
        let caller = caller_canister(env);
        for answer in [
            env.query_bytes(Principal::anonymous(), method, none.clone())
                .map_err(|reject| format!("{reject:?}")),
            env.canister_call_cost(&caller, method, none).0,
        ] {
            let standards: Vec<SupportedStandard> =
                decode_one(&answer.expect("the standards were refused")).unwrap();
            assert_eq!(standards, expected);
        }
    });
}
