use candid::Principal;

use crate::create_pool::CreatePoolError;
use crate::{Account, CommonError, LiquidityFailure, PauseSwitch, SwapFailure};

fn every_common_error() -> Vec<CommonError> {
    let token = Principal::from_slice(&[7; 10]);
    let recipient = Account {
        owner: Principal::from_slice(&[8; 29]),
        subaccount: Some(vec![1; 32]),
    };
    vec![
        CommonError::AnonymousCaller,
        CommonError::DeadlinePassed {
            deadline: 1,
            now: 2,
        },
        CommonError::Paused(PauseSwitch::Withdrawals),
        CommonError::TokenPaused { token },
        CommonError::TokenNotApproved { token },
        CommonError::AmountZero,
        CommonError::AmountTooLarge,
        CommonError::InvalidSubaccount,
        CommonError::RecipientNotAllowed { recipient },
        CommonError::TooManyInFlight,
        CommonError::TokenBusy { token },
        CommonError::LedgerDown { token },
        CommonError::TooManyStuckTransfers { token, max: 32 },
        CommonError::InternalError {
            message: "a token row is missing".to_string(),
        },
        CommonError::EventLogNearlyFull,
    ]
}

/// A flat error holds every common case under the same name and fields, so a client that
/// decodes a `CommonError` reply as the flat type reads the same case.
fn keeps_every_common_case<T>()
where
    T: From<CommonError> + candid::CandidType + for<'a> serde::Deserialize<'a> + PartialEq,
    T: std::fmt::Debug,
{
    for common in every_common_error() {
        let flat = T::from(common.clone());
        assert_eq!(format!("{flat:?}"), format!("{common:?}"));
        let bytes = candid::encode_one(&common).unwrap();
        assert_eq!(candid::decode_one::<T>(&bytes).unwrap(), flat);
    }
}

#[test]
fn flat_errors_hold_every_common_case() {
    keeps_every_common_case::<SwapFailure>();
    keeps_every_common_case::<LiquidityFailure>();
    keeps_every_common_case::<CreatePoolError>();
}
