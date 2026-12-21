use alloy_primitives::U256;
use candid::Principal;
use proptest::prelude::*;

use super::*;
use crate::journal::{
    on_reply, FailCause, LedgerError, LedgerReply, Owner, Purpose, RecordStart, RetryReason,
    Settlement, TransferRecord, WithdrawalAmounts,
};
use crate::route::SwapMode;
use crate::store::testing::{self, fee, spacing, tick_info, token_info};
use crate::types::{
    Account, BuildVersion, Config, EventId, FeeTier, IdCounters, LedgerKind, Limits, PauseState,
    PoolId, PositionId, TokenId, TransferId,
};

fn alice() -> Account {
    Account::new(Principal::from_slice(&[1; 10]), None)
}

fn bob() -> Account {
    Account::new(Principal::from_slice(&[2; 29]), Some([3; 32]))
}

fn wallet(transfer: u64) -> Delivery {
    Delivery::Wallet {
        transfer: TransferId(transfer),
        to: bob(),
        token: TokenId(1),
        amount: 1_000,
        fee: 10,
    }
}

fn credit(amount: u128) -> Delivery {
    Delivery::DexBalance {
        account: alice(),
        token: TokenId(0),
        amount,
    }
}

fn version() -> BuildVersion {
    BuildVersion {
        major: 1,
        minor: 2,
        patch: 3,
    }
}

fn config() -> Config {
    Config {
        layout_version: 1,
        version: version(),
        commit_hash: "c0ffee".to_owned(),
        test_mode: false,
        sns_governance: Principal::from_slice(&[7; 10]),
        guardians: vec![Principal::from_slice(&[8; 29])],
        paused: PauseState::default(),
        protocol_fee_divisor: 0,
        fee_tiers: vec![FeeTier {
            fee: fee(3_000),
            tick_spacing: spacing(60),
        }],
        limits: Limits {
            max_swap_steps: 10_000,
            ..Limits::default()
        },
    }
}

fn hop(pool: u32) -> HopRecord {
    HopRecord {
        pool: PoolId(pool),
        zero_for_one: pool.is_multiple_of(2),
        amount_in: 1_000_000,
        amount_out: 990_000,
        lp_fee: 2_250,
        protocol_fee: 750,
        sqrt_price_after: U256::from(79_228_162_514_264_337_593_543_950_336u128),
        tick_after: -887_272,
        liquidity_after: u128::MAX,
        steps: 3,
        initialized_ticks_crossed: 2,
    }
}

/// One sample of every kind, in kind-number order.
pub(crate) fn sample_kinds() -> Vec<EventKind> {
    vec![
        EventKind::Installed { config: config() },
        EventKind::Upgraded {
            version: version(),
            commit_hash: "abc".to_owned(),
        },
        EventKind::TokenApproved {
            token: TokenId(0),
            ledger: Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 2, 1, 1]),
            symbol: "ICP".to_owned(),
            decimals: 8,
            fee: 10_000,
            minting_account: Some(Account::new(Principal::from_slice(&[4; 29]), None)),
            ledger_kind: LedgerKind::Dfinity,
            ledger_controllers: vec![Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 1])],
            ledger_module_hash: Some([0xAB; 32]),
        },
        EventKind::FeeTierAdded {
            fee: fee(10_000),
            tick_spacing: spacing(200),
        },
        EventKind::LimitsSet {
            limits: Limits::default(),
        },
        EventKind::PauseChanged {
            by: PauseBy::Guardian,
            paused: PauseState {
                withdrawals: true,
                ..PauseState::default()
            },
        },
        EventKind::GuardiansChanged {
            guardians: vec![Principal::anonymous(), Principal::management_canister()],
        },
        EventKind::ProtocolFeeSet { divisor: 4 },
        EventKind::PoolCreated {
            pool: PoolId(3),
            token0: TokenId(0),
            token1: TokenId(1),
            fee: fee(3_000),
            tick_spacing: spacing(60),
            sqrt_price_x96: U256::ONE << 96,
            tick: 0,
        },
        EventKind::DepositStarted {
            transfer: TransferId(1),
            token: TokenId(0),
            from: alice(),
            amount: 500,
            purpose: Purpose::Swap,
            memo: *b"SWAPICDX\0\0\0\0\0\0\0\x01",
            created_at_time: 1_700_000_000_000_000_000,
            reply: LedgerReply::Unknown {
                message: ErrorText::new("SysUnknown"),
            },
        },
        EventKind::WithdrawStarted {
            transfer: TransferId(2),
            token: TokenId(1),
            from: alice(),
            to: bob(),
            amount: 990,
            fee: 10,
        },
        EventKind::Swapped(Box::new(Swapped {
            from: alice(),
            source: Source::Wallet,
            mode: SwapMode::ExactOutput,
            token_in: TokenId(0),
            token_out: TokenId(2),
            amount_in: 1_000_000,
            amount_out: 900_000,
            amount_limit: 1_100_000,
            hops: vec![hop(0), hop(1)],
            delivery: wallet(5),
            leftover: Some(credit(1)),
            deposit: Some(DepositReceipt {
                token: TokenId(0),
                from: alice(),
                amount: 1_100_000,
                memo: [0xEF; 16],
                block_index: 77,
            }),
        })),
        EventKind::LiquidityAdded(Box::new(LiquidityAdded {
            position: PositionId(41),
            opened: true,
            owner: alice(),
            from: Account::new(alice().owner, Some([1; 32])),
            source: Source::Wallet,
            pool: PoolId(3),
            tick_lower: -600,
            tick_upper: 600,
            liquidity_added: 123_456_789,
            liquidity_after: 123_456_789,
            amount0: 10,
            amount1: 100,
            fees_owed0: 0,
            fees_owed1: 0,
            minimums: Minimums {
                amount0: 9,
                amount1: 99,
            },
            returned: vec![credit(2)],
            deposits: vec![DepositReceipt {
                token: TokenId(1),
                from: Account::new(alice().owner, Some([1; 32])),
                amount: 102,
                memo: [0xEE; 16],
                block_index: 78,
            }],
            desired: DesiredAmounts {
                amount0: 11,
                amount1: 102,
            },
        })),
        EventKind::LiquidityRemoved(Box::new(LiquidityRemoved {
            position: PositionId(42),
            owner: alice(),
            pool: PoolId(3),
            tick_lower: -600,
            tick_upper: 600,
            liquidity_removed: 5,
            liquidity_after: 0,
            closed: true,
            amount0: 1,
            amount1: 2,
            fees0: 3,
            fees1: 4,
            minimums: Minimums::default(),
            deliveries: vec![wallet(6), credit(7)],
        })),
        EventKind::FeesCollected(Box::new(FeesCollected {
            position: PositionId(41),
            owner: alice(),
            pool: PoolId(3),
            tick_lower: -600,
            tick_upper: 600,
            fees0: 3,
            fees1: 4,
            deliveries: vec![wallet(8)],
        })),
        EventKind::TransferSettled {
            transfer: TransferId(5),
            block_index: 812_345,
            duplicate: true,
        },
        EventKind::TransferFailed {
            transfer: TransferId(6),
            cause: FailCause::Reply(LedgerReply::Refused(LedgerError::InsufficientFunds {
                balance: 0,
            })),
        },
        EventKind::TransferPending {
            transfer: TransferId(7),
            attempt: 2,
            reply: LedgerReply::Unknown {
                message: ErrorText::new("SysUnknown"),
            },
        },
        EventKind::TransferRetried {
            transfer: TransferId(8),
            reason: RetryReason::TooOld,
            created_at_time: 1_700_000_000_000_000_000,
        },
        EventKind::TransferStuck {
            transfer: TransferId(9),
        },
        EventKind::TransferResolved {
            transfer: TransferId(9),
            executed: true,
            block_index: Some(77),
            version: version(),
        },
        EventKind::TokenFeeUpdated {
            token: TokenId(1),
            old_fee: 10,
            new_fee: 20,
            by: TokenFeeBy::Sns,
        },
        EventKind::ProtocolFeesCollected {
            token: TokenId(1),
            amount: u128::MAX,
            to: bob(),
            transfer: TransferId(10),
            fee: 10,
        },
        EventKind::TokenPauseChanged {
            token: TokenId(2),
            paused: true,
            by: TokenPauseBy::Guardian,
        },
        EventKind::DepositRefunded {
            purpose: Purpose::AddLiquidity,
            reason: RefundReason::OtherDepositFailed {
                token: TokenId(2),
                transfer: Some(TransferId(4)),
            },
            refunds: vec![wallet(12), credit(3)],
            deposits: vec![DepositReceipt {
                token: TokenId(1),
                from: alice(),
                amount: 3,
                memo: [0xCD; 16],
                block_index: u128::MAX,
            }],
        },
        EventKind::Deposited {
            token: TokenId(2),
            from: bob(),
            amount: u128::MAX,
            memo: [0xAB; 16],
            block_index: 812_345,
        },
    ]
}

/// The sample of kind `number`.
fn sample_of(number: u8) -> EventKind {
    sample_kinds()
        .into_iter()
        .find(|kind| kind.number() == number)
        .unwrap()
}

/// An event of `kind` with a few changes, linked to `parent`.
pub(crate) fn sample_event(kind: EventKind, parent: [u8; 32]) -> Event {
    let changes = Changes {
        counters: Some(IdCounters {
            next_token_id: TokenId(1),
            ..IdCounters::default()
        }),
        tokens: vec![(TokenId(0), token_info(testing::ledger(1)))],
        ticks: vec![(PoolId(0), -60, Some(tick_info(1))), (PoolId(0), 60, None)],
        balances: vec![(alice(), TokenId(0), u128::MAX)],
        ..Changes::default()
    };
    Event {
        time: 1_700_000_000_000_000_000,
        caller: alice().owner,
        kind,
        changes,
        parent_hash: parent,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// The stored bytes of one sample of every kind. These bytes are permanent: an event
/// written today must decode the same way in every later version.
const GOLDEN_KINDS: [(u8, &str); 26] = [
    (
        0,
        concat!(
            "8200818a018301020366633066666565f44a0707070707070707070781581d08080808080808080808080808",
            "0808080808080808080808080808080885f4f4f4f4f4008182190bb8183c8b19271000000000000000000000",
        ),
    ),
    (
        1,
        "8201828301020363616263",
    ),
    (
        2,
        concat!(
            "820289004a00000000000000020101634943500819271082581d040404040404040404040404040404040404",
            "040404040404040404040440820080814a000000000000000001015820ababababababababababababababab",
            "ababababababababababababababababab",
        ),
    ),
    (
        3,
        "82038219271018c8",
    ),
    (
        4,
        "8204818b0000000000000000000000",
    ),
    (5, "82058282018085f4f4f4f4f5"),
    (
        6,
        "82068182410440",
    ),
    (
        7,
        "82078104",
    ),
    (
        8,
        "820887030001190bb8183cc24d0100000000000000000000000000",
    ),
    (
        9,
        concat!(
            "8209880100824a01010101010101010101401901f482028050535741504943445800000000000000011b1797",
            "9cfe362a00008203816a537973556e6b6e6f776e",
        ),
    ),
    (
        10,
        concat!(
            "820a860201824a010101010101010101014082581d0202020202020202020202020202020202020202020202",
            "020202020202582003030303030303030303030303030303030303030303030303030303030303031903de0a",
        ),
    ),
    (
        12,
        concat!(
            "820c818c824a010101010101010101014082018082018000021a000f42401a000dbba01a0010c8e0828b00f5",
            "1a000f42401a000f1b301908ca1902eec24d010000000000000000000000003a000d89e7c250ffffffffffff",
            "ffffffffffffffffffff03028b01f41a000f42401a000f1b301908ca1902eec24d0100000000000000000000",
            "00003a000d89e7c250ffffffffffffffffffffffffffffffff03028201850582581d02020202020202020202",
            "0202020202020202020202020202020202020258200303030303030303030303030303030303030303030303",
            "030303030303030303011903e80a820083824a010101010101010101014000018500824a0101010101010101",
            "0101401a0010c8e050efefefefefefefefefefefefefefefef184d",
        ),
    ),
    (
        13,
        concat!(
            "820d81921829f5824a0101010101010101010140824a01010101010101010101582001010101010101010101",
            "01010101010101010101010101010101010101010101820180033902571902581a075bcd151a075bcd150a18",
            "6400008209186381820083824a01010101010101010101400002818501824a01010101010101010101582001",
            "01010101010101010101010101010101010101010101010101010101010101186650eeeeeeeeeeeeeeeeeeee",
            "eeeeeeeeeeee184e820b1866",
        ),
    ),
    (
        14,
        concat!(
            "820e818e182a824a0101010101010101010140033902571902580500f501020304820000828201850682581d",
            "0202020202020202020202020202020202020202020202020202020202582003030303030303030303030303",
            "03030303030303030303030303030303030303011903e80a820083824a01010101010101010101400007",
        ),
    ),
    (
        15,
        concat!(
            "820f81881829824a0101010101010101010140033902571902580304818201850882581d0202020202020202",
            "0202020202020202020202020202020202020202025820030303030303030303030303030303030303030303",
            "0303030303030303030303011903e80a",
        ),
    ),
    (
        16,
        "821083051a000c6539f5",
    ),
    (
        17,
        "8211820682008182018182028100",
    ),
    (
        18,
        "82128307028203816a537973556e6b6e6f776e",
    ),
    (19, "821383088201801b17979cfe362a0000"),
    (
        20,
        "82148109",
    ),
    (
        21,
        "82158409f5184d83010203",
    ),
    (22, "821684010a14820180"),
    (
        23,
        concat!(
            "82178501c250ffffffffffffffffffffffffffffffff82581d02020202020202020202020202020202020202",
            "0202020202020202020258200303030303030303030303030303030303030303030303030303030303030303",
            "0a0a",
        ),
    ),
    (
        24,
        "8218188302f5820180",
    ),
    (
        25,
        concat!(
            "821819848203808201820204828201850c82581d020202020202020202020202020202020202020202020202",
            "020202020258200303030303030303030303030303030303030303030303030303030303030303011903e80a",
            "820083824a01010101010101010101400003818501824a01010101010101010101400350cdcdcdcdcdcdcdcd",
            "cdcdcdcdcdcdcdcdc250ffffffffffffffffffffffffffffffff",
        ),
    ),
    (
        26,
        concat!(
            "82181a850282581d020202020202020202020202020202020202020202020202020202020258200303030303",
            "030303030303030303030303030303030303030303030303030303c250ffffffffffffffffffffffffffffff",
            "ff50abababababababababababababababab1a000c6539",
        ),
    ),
];

#[test]
fn kinds_carry_their_permanent_numbers() {
    let numbers: Vec<u8> = sample_kinds().iter().map(EventKind::number).collect();
    // Number 11 is retired and never reused.
    let expected: Vec<u8> = (0..=26).filter(|number| *number != 11).collect();
    assert_eq!(numbers, expected);
    for kind in sample_kinds() {
        let bytes = minicbor::to_vec(&kind).unwrap();
        // A two-element array, then the variant number.
        assert_eq!(bytes[0], 0x82);
        assert_eq!(minicbor::decode::<u8>(&bytes[1..]).unwrap(), kind.number());
    }
    // Bytes of the retired number decode as no kind at all.
    assert!(minicbor::decode::<EventKind>(&[0x82, 0x0b, 0x80]).is_err());
}

#[test]
fn golden_bytes_of_every_kind() {
    for (kind, (number, golden)) in sample_kinds().iter().zip(GOLDEN_KINDS) {
        assert_eq!(kind.number(), number);
        let bytes = minicbor::to_vec(kind).unwrap();
        assert_eq!(hex(&bytes), golden, "kind {}", kind.number());
        assert_eq!(
            minicbor::decode::<EventKind>(&unhex(golden)).unwrap(),
            *kind
        );
    }
}

const GOLDEN_EVENT: &str = concat!(
    "851b17979cfe362a00004a010101010101010101018214810989f684010000008182008a4a01010101010101",
    "01010163544b4e080af600f4820080f68080828300383b84023862c2581a0100000000000000000000000000",
    "000000000000000000000000018300183cf6808183824a010101010101010101014000c250ffffffffffffff",
    "ffffffffffffffffff8080582011111111111111111111111111111111111111111111111111111111111111",
    "11",
);

#[test]
fn golden_bytes_of_an_event() {
    let event = sample_event(
        EventKind::TransferStuck {
            transfer: TransferId(9),
        },
        [0x11; 32],
    );
    let bytes = encode(&event).unwrap();
    assert_eq!(hex(&bytes), GOLDEN_EVENT);
    assert_eq!(decode(&unhex(GOLDEN_EVENT)).unwrap(), event);
}

/// Who paused a token, byte for byte: each is `[variant, [fields]]`, as stored events keep it.
#[test]
fn golden_bytes_of_who_paused_a_token() {
    let cases = [
        (TokenPauseBy::Sns, "820080"),
        (TokenPauseBy::Guardian, "820180"),
        (
            TokenPauseBy::Dex {
                transfer: TransferId(9),
            },
            "82028109",
        ),
    ];
    for (by, golden) in cases {
        assert_eq!(hex(&minicbor::to_vec(by).unwrap()), golden);
        assert_eq!(
            minicbor::decode::<TokenPauseBy>(&unhex(golden)).unwrap(),
            by
        );
    }
}

/// Who changed the switches and who stored a fee, byte for byte.
#[test]
fn golden_bytes_of_who_paused_the_switches_and_who_stored_a_fee() {
    for (by, golden) in [(PauseBy::Sns, "820080"), (PauseBy::Guardian, "820180")] {
        assert_eq!(hex(&minicbor::to_vec(by).unwrap()), golden);
        assert_eq!(minicbor::decode::<PauseBy>(&unhex(golden)).unwrap(), by);
    }
    for (by, golden) in [(TokenFeeBy::Dex, "820080"), (TokenFeeBy::Sns, "820180")] {
        assert_eq!(hex(&minicbor::to_vec(by).unwrap()), golden);
        assert_eq!(minicbor::decode::<TokenFeeBy>(&unhex(golden)).unwrap(), by);
    }
    // The DEX's own pause of the switches is gone: its bytes decode as nothing.
    assert!(minicbor::decode::<PauseBy>(&unhex("82028109")).is_err());
}

#[test]
fn damaged_events_are_refused() {
    use crate::store::testing::refuses_damaged_copies;
    for kind in sample_kinds() {
        refuses_damaged_copies(&kind);
        refuses_damaged_copies(&sample_event(kind, [0x22; 32]));
    }
    for by in [PauseBy::Sns, PauseBy::Guardian] {
        refuses_damaged_copies(&by);
    }
    for by in [TokenFeeBy::Dex, TokenFeeBy::Sns] {
        refuses_damaged_copies(&by);
    }
    for by in [
        TokenPauseBy::Sns,
        TokenPauseBy::Guardian,
        TokenPauseBy::Dex {
            transfer: TransferId(1),
        },
    ] {
        refuses_damaged_copies(&by);
    }
    for reason in [
        RefundReason::OperationFailed {
            error: ErrorText::new("slippage"),
        },
        RefundReason::OtherDepositFailed {
            token: TokenId(1),
            transfer: None,
        },
        RefundReason::LateSettle {
            transfer: TransferId(4),
            block_index: u128::MAX,
            duplicate: true,
        },
    ] {
        refuses_damaged_copies(&reason);
    }
    for source in [Source::DexBalance, Source::Wallet] {
        refuses_damaged_copies(&source);
    }
    for delivery in [wallet(1), credit(2)] {
        refuses_damaged_copies(&delivery);
    }
    refuses_damaged_copies(&hop(0));
    refuses_damaged_copies(&Minimums {
        amount0: 1,
        amount1: 2,
    });
}

/// The old pool creation event did not say who created the pool. Every event here stores its
/// caller, and both decoders show it.
#[test]
fn hardening_31_every_event_names_its_caller() {
    let kind = sample_of(8);
    assert!(matches!(kind, EventKind::PoolCreated { .. }));
    let creator = Principal::from_slice(&[0x42; 29]);
    let event = Event {
        caller: creator,
        ..sample_event(kind, GENESIS_PARENT)
    };
    let bytes = encode(&event).unwrap();
    assert_eq!(decode(&bytes).unwrap().caller, creator);
    assert_eq!(decode_summary(&bytes).unwrap().caller, creator);
}

/// The event that records how a transfer settled. A new way to settle does not compile here
/// until it has an event.
fn recorded(settlement: Settlement, transfer: TransferId, reply: &LedgerReply) -> EventKind {
    match settlement {
        Settlement::Settled {
            block_index,
            duplicate,
        } => EventKind::TransferSettled {
            transfer,
            block_index,
            duplicate,
        },
        Settlement::Failed { cause, .. } => EventKind::TransferFailed { transfer, cause },
        Settlement::Unknown => EventKind::TransferPending {
            transfer,
            attempt: 1,
            reply: reply.clone(),
        },
        Settlement::Stuck => EventKind::TransferStuck { transfer },
        Settlement::Retry { reason } => EventKind::TransferRetried {
            transfer,
            reason,
            created_at_time: 2,
        },
        Settlement::RefreshFee => EventKind::TransferFailed {
            transfer,
            cause: FailCause::FeeChanged {
                old_fee: 10,
                new_fee: Some(15),
            },
        },
    }
}

/// The old swap event was written before its withdrawal, and a withdrawal that failed left no
/// trace. Every way a withdrawal can end, or wait, has an event that names it.
#[test]
fn hardening_77_every_transfer_outcome_has_an_event() {
    let amounts = WithdrawalAmounts {
        amount: 990,
        fee: 10,
    };
    let start = RecordStart {
        purpose: Purpose::Swap,
        event: EventId(3),
        now: 1,
    };
    let withdrawal = TransferRecord::withdrawal(
        TransferId(4),
        TokenId(1),
        bob(),
        Owner::Account(alice()),
        amounts,
        start,
    )
    .unwrap();
    let lost = LedgerReply::Unknown {
        message: ErrorText::new("timeout"),
    };
    let replies = [
        (
            withdrawal.clone(),
            LedgerKind::Dfinity,
            LedgerReply::Executed { block_index: 9 },
        ),
        (
            withdrawal.clone(),
            LedgerKind::Dfinity,
            LedgerReply::Refused(LedgerError::InsufficientFunds { balance: 0 }),
        ),
        (withdrawal.clone(), LedgerKind::Dfinity, lost.clone()),
        (
            withdrawal.after_unknown(&lost, 1),
            LedgerKind::Other,
            lost.clone(),
        ),
        (
            withdrawal.clone(),
            LedgerKind::Dfinity,
            LedgerReply::Refused(LedgerError::TooOld),
        ),
        (
            withdrawal.clone(),
            LedgerKind::Dfinity,
            LedgerReply::Refused(LedgerError::BadFee { expected_fee: 15 }),
        ),
    ];
    let mut numbers = Vec::new();
    for (record, ledger, reply) in replies {
        let kind = recorded(on_reply(&record, ledger, &reply, 2), record.id, &reply);
        numbers.extend([kind.number()]);
        assert_eq!(
            minicbor::decode::<EventKind>(&minicbor::to_vec(&kind).unwrap()).unwrap(),
            kind
        );
    }
    assert_eq!(numbers, vec![16, 17, 18, 20, 19, 17]);
}

/// Every kind round trips in its stored form: all its rows, but a swap's tick rows.
#[test]
fn every_kind_round_trips_in_an_event() {
    let mut parent = GENESIS_PARENT;
    for kind in sample_kinds() {
        let event = sample_event(kind, parent);
        let bytes = encode(&event).unwrap();
        let stored = Event {
            changes: recorded_changes(&event.kind, &event.changes).into_owned(),
            ..event.clone()
        };
        assert_eq!(decode(&bytes).unwrap(), stored);
        let summary = EventSummary {
            time: event.time,
            caller: event.caller,
            kind: Some(event.kind.clone()),
        };
        assert_eq!(decode_summary(&bytes), Ok(summary));
        parent = hash(&bytes);
    }
}

/// A swap's event stores every row its commit wrote but the crossed tick rows; every other
/// kind stores them all, and a swap that crossed no tick stores its rows unchanged.
#[test]
fn fix_events_a_swap_stores_every_row_but_its_tick_rows() {
    for kind in sample_kinds() {
        let event = sample_event(kind, GENESIS_PARENT);
        let stored = decode(&encode(&event).unwrap()).unwrap();
        if let EventKind::Swapped(_) = event.kind {
            assert!(matches!(
                recorded_changes(&event.kind, &event.changes),
                Cow::Owned(_)
            ));
            assert_eq!(stored.changes.ticks, Vec::new());
            let ticks = event.changes.ticks.clone();
            assert_eq!(
                Changes {
                    ticks,
                    ..stored.changes.clone()
                },
                event.changes
            );
            let no_ticks = Changes {
                ticks: Vec::new(),
                ..event.changes.clone()
            };
            assert!(matches!(
                recorded_changes(&event.kind, &no_ticks),
                Cow::Borrowed(_)
            ));
        } else {
            assert!(matches!(
                recorded_changes(&event.kind, &event.changes),
                Cow::Borrowed(_)
            ));
            assert_eq!(stored, event);
        }
        // Every field but the changes is stored as it is.
        assert_eq!(
            (stored.time, stored.caller, &stored.kind, stored.parent_hash),
            (event.time, event.caller, &event.kind, event.parent_hash)
        );
    }
}

#[test]
fn hash_is_sha256_of_the_stored_bytes() {
    assert_eq!(
        hex(&hash(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(GENESIS_PARENT, [0; 32]);
}

#[test]
fn trailing_bytes_are_refused() {
    let mut bytes = encode(&sample_event(
        EventKind::ProtocolFeeSet { divisor: 4 },
        GENESIS_PARENT,
    ))
    .unwrap();
    let end = bytes.len();
    bytes.extend([0x00]);
    assert_eq!(decode(&bytes), Err(DecodeError::TrailingBytes { at: end }));
}

#[test]
fn malformed_events_are_refused() {
    let bytes = encode(&sample_event(
        EventKind::ProtocolFeeSet { divisor: 4 },
        GENESIS_PARENT,
    ))
    .unwrap();
    // Cut short anywhere.
    for len in 0..bytes.len() {
        assert!(
            matches!(decode(&bytes[..len]), Err(DecodeError::Malformed { .. })),
            "{len}"
        );
    }
    // A summary needs at least the time and the caller.
    assert!(decode_summary(&[]).is_err());
    assert!(decode_summary(&[0x85]).is_err());
    assert!(decode_summary(&[0x85, 0x01]).is_err());
}

/// The old DEX trapped on every page of events holding a kind its code no longer knew.
#[test]
fn hardening_46_unknown_kind_shows_as_none_without_a_panic() {
    let event = sample_event(EventKind::ProtocolFeeSet { divisor: 4 }, GENESIS_PARENT);
    let bytes = encode(&event).unwrap();
    // The kind starts with 82 07 (array of two, kind 7). Make it kind 27, one this code
    // does not know.
    let at = bytes.windows(2).position(|w| w == [0x82, 0x07]).unwrap();
    let mut newer = bytes.clone();
    newer.splice(at + 1..at + 2, [0x18, 27]);
    assert!(matches!(decode(&newer), Err(DecodeError::Malformed { .. })));
    let unknown = EventSummary {
        time: event.time,
        caller: event.caller,
        kind: None,
    };
    assert_eq!(decode_summary(&newer), Ok(unknown.clone()));
    // A known kind whose fields do not decode shows the same way.
    let mut damaged = bytes.clone();
    damaged[at + 2] = 0x1c;
    assert_eq!(decode_summary(&damaged), Ok(unknown));
    // The summary does not read the changes, so damage there leaves the kind readable.
    let changes = minicbor::to_vec(&event.changes).unwrap();
    let start = bytes
        .windows(changes.len())
        .position(|w| w == changes.as_slice())
        .unwrap();
    let mut late = bytes;
    late[start] = 0x1c;
    assert!(decode(&late).is_err());
    assert_eq!(decode_summary(&late).unwrap().kind, Some(event.kind));
}

#[test]
fn caller_of_30_bytes_is_refused() {
    let bytes = encode(&sample_event(
        EventKind::ProtocolFeeSet { divisor: 4 },
        GENESIS_PARENT,
    ))
    .unwrap();
    let caller = alice().owner;
    // The caller is a 10-byte string: header 4a. Grow it to 30 bytes.
    let at = bytes
        .windows(11)
        .position(|w| w[0] == 0x4a && w[1..] == *caller.as_slice())
        .unwrap();
    let mut long = bytes[..at].to_vec();
    long.extend_from_slice(&[0x58, 30]);
    long.extend_from_slice(&[1; 30]);
    long.extend_from_slice(&bytes[at + 11..]);
    assert!(matches!(decode(&long), Err(DecodeError::Malformed { .. })));
    assert!(decode_summary(&long).is_err());
}

#[test]
fn newer_events_with_extra_fields_still_decode() {
    // A later version may append fields to the envelope; this one skips them.
    let event = sample_event(
        EventKind::TransferStuck {
            transfer: TransferId(1),
        },
        GENESIS_PARENT,
    );
    let mut bytes = encode(&event).unwrap();
    assert_eq!(bytes[0], 0x85);
    bytes[0] = 0x86;
    bytes.extend([0xf6]);
    assert_eq!(decode(&bytes).unwrap(), event);
}

/// minicbor reads an unknown enum variant in an optional field as None. Swapped.leftover is
/// the only such field in an event: an event from a later version with a new kind of
/// delivery there still decodes here, without its leftover.
#[test]
fn a_later_delivery_in_leftover_reads_as_none() {
    let kind = sample_of(12);
    let EventKind::Swapped(swapped) = &kind else {
        panic!("expected a swap");
    };
    let leftover = minicbor::to_vec(swapped.leftover.unwrap()).unwrap();
    let mut bytes = minicbor::to_vec(&kind).unwrap();
    let at = bytes
        .windows(leftover.len())
        .position(|w| w == leftover.as_slice())
        .unwrap();
    // A delivery is [variant, [fields]], and this one is variant 0. Variant 7 does not exist.
    assert_eq!(bytes[at..at + 2], [0x82, 0x00]);
    bytes[at + 1] = 0x07;
    let EventKind::Swapped(read) = minicbor::decode::<EventKind>(&bytes).unwrap() else {
        panic!("expected a swap");
    };
    let expected = Swapped {
        leftover: None,
        ..(**swapped).clone()
    };
    assert_eq!(*read, expected);
    // Skipping the unknown delivery still needs all of it: a cut copy is refused.
    for cut in at + 2..bytes.len() {
        assert!(
            minicbor::decode::<EventKind>(&bytes[..cut]).is_err(),
            "cut at {cut}"
        );
    }
}

#[test]
fn malformed_reason_is_short() {
    let Err(DecodeError::Malformed { reason }) = decode(&[0xff; 4]) else {
        panic!("expected a malformed event");
    };
    assert!(!reason.as_str().is_empty());
    assert!(reason.as_str().len() <= 256);
}

fn any_event_bytes() -> impl Strategy<Value = Vec<u8>> {
    (0..sample_kinds().len()).prop_map(|n| {
        let kind = sample_kinds().swap_remove(n);
        encode(&sample_event(kind, GENESIS_PARENT)).unwrap()
    })
}

proptest! {
    #[test]
    fn random_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode(&bytes);
        let _ = decode_summary(&bytes);
    }

    #[test]
    fn mutated_events_never_panic(bytes in any_event_bytes(), edits in testing::edits()) {
        let bytes = testing::mutate(bytes, &edits);
        if let Ok(event) = decode(&bytes) {
            // Whatever decodes encodes to bytes that decode to the same event.
            let again = encode(&event).unwrap();
            prop_assert_eq!(decode(&again).unwrap(), event);
        }
        let _ = decode_summary(&bytes);
    }
}
