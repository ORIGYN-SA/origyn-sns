use candid::ser::TypeSerialize;
use candid::{CandidType, Nat, Principal};
use swapic_dex_api_canister::quote::QuoteOk;
use swapic_dex_api_canister::swap::{SwapError, SwapOk};
use swapic_dex_api_canister::{
    Account, Credit, Delivery, HopResult, PauseSwitch, PoolKey, SwapFailure, TransferError,
    TransferFromError, Withdrawal, WithdrawalStatus,
};

use super::*;

/// The header `candid::encode_one` writes before a value of type `T`, built as its
/// `IDLBuilder` builds it.
fn header_of<T: CandidType>() -> Vec<u8> {
    candid::types::internal::env_clear();
    let mut types = TypeSerialize::new();
    types.push_type(&T::ty()).unwrap();
    types.serialize().unwrap();
    let mut header = b"DIDL".to_vec();
    header.extend_from_slice(types.get_result());
    header
}

fn principal(byte: u8) -> Principal {
    Principal::from_slice(&[byte; 10])
}

fn account(byte: u8) -> Account {
    Account {
        owner: principal(byte),
        subaccount: Some(vec![byte; 32]),
    }
}

fn pool() -> PoolKey {
    PoolKey {
        token0: principal(1),
        token1: principal(2),
        fee: 3_000,
    }
}

fn hop() -> HopResult {
    HopResult {
        pool: pool(),
        token_in: principal(2),
        token_out: principal(1),
        amount_in: Nat::from(10_436u32),
        amount_out: Nat::from(10_329u32),
        lp_fee: Nat::from(31u32),
        protocol_fee: Nat::from(0u32),
        sqrt_price_x96_after: Nat::from(79_628_261_205_832_501_296_326_761_667u128),
        tick_after: -100,
        liquidity_after: Nat::from(830_630_437u32),
        initialized_ticks_crossed: 1,
        steps: 2,
    }
}

/// Every case of `SwapFailure`.
fn failures() -> Vec<SwapFailure> {
    let token = principal(3);
    vec![
        SwapFailure::AnonymousCaller,
        SwapFailure::DeadlinePassed {
            deadline: 1,
            now: u64::MAX,
        },
        SwapFailure::Paused(PauseSwitch::Swaps),
        SwapFailure::TokenPaused { token },
        SwapFailure::TokenNotApproved { token },
        SwapFailure::AmountZero,
        SwapFailure::AmountTooLarge,
        SwapFailure::InvalidSubaccount,
        SwapFailure::RecipientNotAllowed {
            recipient: account(4),
        },
        SwapFailure::TooManyInFlight,
        SwapFailure::TokenBusy { token },
        SwapFailure::LedgerDown { token },
        SwapFailure::TooManyStuckTransfers { token, max: 3 },
        SwapFailure::InternalError {
            message: "a bug".to_owned(),
        },
        SwapFailure::EventLogNearlyFull,
        SwapFailure::EmptyPath,
        SwapFailure::PathTooLong { max: 4, len: 5 },
        SwapFailure::RepeatedToken { token },
        SwapFailure::FeeTierNotFound { fee: 1 },
        SwapFailure::PoolNotInitialized { pool: pool() },
        SwapFailure::TooLittleReceived {
            amount_out: Nat::from(1u8),
            amount_out_minimum: Nat::from(2u8),
        },
        SwapFailure::TooMuchRequested {
            amount_in: Nat::from(u128::MAX),
            amount_in_maximum: Nat::from(1u8),
        },
        SwapFailure::NotEnoughLiquidity { pool: pool() },
        SwapFailure::ZeroOutput { pool: pool() },
        SwapFailure::TooManySteps { limit: 5_000 },
        SwapFailure::InsufficientDexBalance {
            token,
            balance: Nat::from(0u8),
            required: Nat::from(7u8),
        },
        SwapFailure::AmountOutBelowFee {
            amount_out: Nat::from(9u8),
            fee: Nat::from(10u8),
        },
        SwapFailure::TooManyRoutes { max: 10, len: 11 },
        SwapFailure::QuoteStepsUsedUp { limit: 5_000 },
    ]
}

/// Every case of `Delivery` and of `WithdrawalStatus`.
fn deliveries() -> Vec<Delivery> {
    let withdrawal = |status| {
        Delivery::Wallet(Withdrawal {
            transfer_id: 8,
            to: account(5),
            token: principal(1),
            amount: Nat::from(10_319u32),
            fee: Nat::from(10u8),
            status,
        })
    };
    vec![
        Delivery::DexBalance(Credit {
            account: account(6),
            token: principal(1),
            amount: Nat::from(10_329u32),
            balance_after: Nat::from(20_000u32),
        }),
        withdrawal(WithdrawalStatus::Completed {
            block_index: Nat::from(12u8),
        }),
        withdrawal(WithdrawalStatus::Pending),
        withdrawal(WithdrawalStatus::FeeChanged {
            old_fee: Nat::from(10u8),
            new_fee: Some(Nat::from(11u8)),
        }),
        withdrawal(WithdrawalStatus::FeeChanged {
            old_fee: Nat::from(10u8),
            new_fee: None,
        }),
        withdrawal(WithdrawalStatus::Failed(TransferError::InsufficientFunds {
            balance: Nat::from(1u8),
        })),
        withdrawal(WithdrawalStatus::LedgerCallFailed {
            message: "unreachable".to_owned(),
        }),
    ]
}

fn swap_replies() -> Vec<swap::Response> {
    let mut replies: Vec<swap::Response> = deliveries()
        .into_iter()
        .map(|delivery| {
            Ok(SwapOk {
                amount_in: Nat::from(10_436u32),
                amount_out: Nat::from(10_329u32),
                hops: vec![hop(); 4],
                delivery: delivery.clone(),
                refund: Some(delivery),
                event_id: 17,
            })
        })
        .collect();
    replies.push(Ok(SwapOk {
        amount_in: Nat::from(0u8),
        amount_out: Nat::from(0u8),
        hops: Vec::new(),
        delivery: deliveries().remove(0),
        refund: None,
        event_id: u64::MAX,
    }));
    for failure in failures() {
        replies.push(Err(SwapError::Rejected(failure.clone())));
        replies.push(Err(SwapError::DepositPending {
            transfer_id: 3,
            error: Some(failure.clone()),
        }));
        replies.push(Err(SwapError::Refunded {
            error: failure,
            refund: Box::new(deliveries().remove(1)),
        }));
    }
    replies.extend([
        Err(SwapError::DepositFailed(
            TransferFromError::InsufficientAllowance {
                allowance: Nat::from(5u8),
            },
        )),
        Err(SwapError::LedgerCallFailed {
            message: "no answer".to_owned(),
        }),
        Err(SwapError::DepositPending {
            transfer_id: 3,
            error: None,
        }),
        Err(SwapError::DepositNotSaved {
            token: principal(2),
            block_index: Some(Nat::from(4u8)),
            message: "out of memory".to_owned(),
        }),
        Err(SwapError::DepositNotSaved {
            token: principal(2),
            block_index: None,
            message: String::new(),
        }),
    ]);
    replies
}

fn quote_replies() -> Vec<quote::Response> {
    let mut replies: Vec<quote::Response> = vec![
        Ok(QuoteOk {
            amount_in: Nat::from(6_266_921u32),
            amount_out: Nat::from(6_169_131u32),
            hops: vec![hop(); 4],
        }),
        Ok(QuoteOk {
            amount_in: Nat::from(0u8),
            amount_out: Nat::from(0u8),
            hops: Vec::new(),
        }),
    ];
    replies.extend(failures().into_iter().map(Err));
    replies
}

/// The pinned headers are the ones candid builds for the reply types, and each reply,
/// whatever its case, encodes to the bytes of `candid::encode_one`.
#[test]
fn speed_reply_header_matches_candid() {
    assert_eq!(SWAP, header_of::<swap::Response>());
    assert_eq!(QUOTE, header_of::<quote::Response>());
    assert_eq!(QUOTE_MANY, header_of::<quote_many::Response>());
    for reply in swap_replies() {
        assert_eq!(
            super::swap(reply.clone()),
            candid::encode_one(&reply).unwrap()
        );
    }
    for reply in quote_replies() {
        assert_eq!(
            super::quote(reply.clone()),
            candid::encode_one(&reply).unwrap()
        );
    }
    for replies in [Vec::new(), quote_replies()] {
        assert_eq!(
            super::quote_many(replies.clone()),
            candid::encode_one(&replies).unwrap()
        );
    }
}
