use crate::nft::Nft;
use crate::swap_canister_config::GeneralFractionalizationConfig;
use bity_ic_canister_time::{timestamp_millis, HOUR_IN_MS, MINUTE_IN_MS};
use candid::{CandidType, Nat};
use icrc_ledger_types::{
    icrc::generic_value::ICRC3Value,
    icrc1::{account::Account, transfer::TransferError as TransferErrorIcrc},
    icrc2::transfer_from::TransferFromError,
};
use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use types::{Milliseconds, TimestampMillis};

pub const STALE_SWAP_TIME_THRESHOLD_MINUTES: u64 = 3;
// ----------------------
//     CRON JOB INTERVALS & Retrys & delays
// ----------------------
pub const MANAGE_GLDT_SUPPLY_INTERVAL: Milliseconds = HOUR_IN_MS * 6;
pub const MANAGE_GLDT_SUPPLY_RETRY_DELAY: Milliseconds = MINUTE_IN_MS * 3;
pub const MANAGE_ARCHIVE_CYCLE_INTERVAL: Milliseconds = MINUTE_IN_MS * 10;
pub const MANAGE_NEW_ARCHIVES_INTERVAL: Milliseconds = MINUTE_IN_MS;
pub const MANAGE_OGY_FEE_ACCOUNTS_INTERVAL: Milliseconds = MINUTE_IN_MS;
pub const MANAGE_SERVICE_STATUS_INTERVAL: Milliseconds = MINUTE_IN_MS;
pub const MANAGE_STALE_SWAPS_INTERVAL: Milliseconds = MINUTE_IN_MS;

pub type SwapIndex = Nat;

#[derive(Serialize, Deserialize, CandidType, Clone, Debug, PartialEq, Eq)]
pub struct SwapInfo {
    pub index: SwapIndex,

    pub status: SwapStatus,
    pub created_at: TimestampMillis,
    pub swap_type: SwapType,
    pub user_account: Account,

    pub nft: Nft,
    pub tokens_amount: GeneralFractionalizationConfig,
}

impl SwapInfo {
    pub fn new(
        index: SwapIndex,
        swap_type: SwapType,
        caller_account: Account,
        nft: Nft,
        tokens_to_burn: GeneralFractionalizationConfig,
    ) -> Self {
        SwapInfo {
            index,
            status: SwapStatus::Init,
            created_at: timestamp_millis(),
            swap_type,
            user_account: caller_account,
            nft,
            tokens_amount: tokens_to_burn,
        }
    }

    pub fn is_swap_over_time_threshold(&self) -> bool {
        let now = timestamp_millis();
        let threshold = self.created_at + MINUTE_IN_MS * STALE_SWAP_TIME_THRESHOLD_MINUTES;
        now > threshold
    }

    /// Whether this swap, ended in its status, is not settled: gldt_swap may hold its NFT with
    /// no GLDT out for it. A forward swap whose NFT may have come in, with no GLDT issued and no
    /// NFT given back; or a reverse swap whose GLDT may have been burned, with the NFT not sent
    /// and no GLDT given back. The NFT is owed to the swap's user, so it backs no GLDT: the
    /// supply balancer leaves it out of the gold, and no swap may take it, until the swap is
    /// settled. Every other status leaves the gold and the supply matched: nothing moved, or
    /// every move was completed or undone.
    ///
    /// `Init` counts: a swap ends in `Init` only when its call trapped after sending the NFT
    /// transfer (forward) or the fee or burn (reverse), or the NFT canister's answer to a forward
    /// swap's transfer did not say whether its NFT moved, so what moved is not known. A swap
    /// that stopped before sending anything ends `NftTransferFromFailed` or `BurnFailed`.
    pub fn reserves_nft(&self) -> bool {
        use SwapStatus::*;
        use SwapType::*;

        matches!(
            (self.swap_type, &self.status),
            (
                Forward,
                Init | NftTransferredFrom | MintFailed(_) | ReimburseFailed(_)
            ) | (
                Reverse,
                Init | Burned | NftTransferFailed(_) | ReimburseFailed(_)
            )
        )
    }

    /// Whether gldt_swap must still hold the NFT of this ended swap: no call that could have
    /// moved the NFT away was ever sent. A forward swap in `NftTransferredFrom` took the NFT in
    /// and sent no transfer back; a reverse swap in `Init` never sent the NFT. In the other
    /// reserving statuses a transfer was sent whose outcome a trap may have hidden, so the NFT
    /// may be gone, and the settlement finds out where it is.
    pub fn nft_must_be_held(&self) -> bool {
        use SwapStatus::*;
        use SwapType::*;

        matches!(
            (self.swap_type, &self.status),
            (Forward, NftTransferredFrom) | (Reverse, Init)
        )
    }

    /// Moves a swap that ended without being settled to `new_status`: the moves the
    /// settlement of a failed swap makes, automatically or by an SNS resolution
    /// ([`Self::sns_resolution`]). The swap flows use [`Self::update_status`] instead.
    ///
    /// | Type | From | To |
    /// |---|---|---|
    /// | Forward | `Init` | `Reimbursed`, `ReimburseFailed`, `NftTransferFromFailed` |
    /// | Forward | `NftTransferredFrom` | `Complete`, `MintFailed` |
    /// | Forward | `MintFailed`, `ReimburseFailed` | `Reimbursed`, `ReimburseFailed` |
    /// | Reverse | `Init` | `Burned`, `BurnFailed`, `ReimburseFailed`, `Complete` |
    /// | Reverse | `Burned` | `NftTransferFailed`, `ReimburseFailed`, `Complete` |
    /// | Reverse | `NftTransferFailed`, `ReimburseFailed` | `Reimbursed`, `ReimburseFailed`, `Complete` |
    pub fn settle_status(&mut self, new_status: SwapStatus) -> Result<(), String> {
        use SwapStatus::*;
        use SwapType::*;

        let allowed = matches!(
            (self.swap_type, &self.status, &new_status),
            (
                Forward,
                Init,
                Reimbursed | ReimburseFailed(_) | NftTransferFromFailed(_)
            ) | (Forward, NftTransferredFrom, Complete | MintFailed(_))
                | (
                    Forward,
                    MintFailed(_) | ReimburseFailed(_),
                    Reimbursed | ReimburseFailed(_)
                )
                | (
                    Reverse,
                    Init,
                    Burned | BurnFailed(_) | ReimburseFailed(_) | Complete
                )
                | (
                    Reverse,
                    Burned,
                    NftTransferFailed(_) | ReimburseFailed(_) | Complete
                )
                | (
                    Reverse,
                    NftTransferFailed(_) | ReimburseFailed(_),
                    Reimbursed | ReimburseFailed(_) | Complete
                )
        );
        if allowed {
            self.status = new_status;
            Ok(())
        } else {
            Err(format!(
                "a {:?} swap is not settled from {:?} to {:?}",
                self.swap_type, self.status, new_status
            ))
        }
    }

    /// What an SNS resolution moving this swap to `to` states, for the voters, and what
    /// follows. A resolution records a fact a person checked on the ledger or the NFT canister
    /// that the canister could not find out by itself.
    ///
    /// | Type | From | To | The fact | Then |
    /// |---|---|---|---|---|
    /// | Forward | `Init`, `MintFailed`, `ReimburseFailed` | `Reimbursed` | the user holds the NFT: it never came in, or it was given back | closed |
    /// | Forward | `NftTransferredFrom` | `Complete` | the GLDT was minted to the user | closed |
    /// | Forward | `NftTransferredFrom` | `MintFailed` | no GLDT was minted | the NFT is given back |
    /// | Forward | `Init`, `MintFailed`, `ReimburseFailed` | `ReimburseFailed` | gldt_swap holds the NFT for this swap alone, and no GLDT was minted for it | the NFT is given back |
    /// | Reverse | `Init` | `BurnFailed` | no GLDT was burned | closed |
    /// | Reverse | `Init`, `Burned` | `ReimburseFailed` | the GLDT was burned and the NFT not sent | the GLDT is refunded |
    /// | Reverse | `Init`, `Burned`, `NftTransferFailed`, `ReimburseFailed` | `Complete` | the NFT reached the user | closed |
    /// | Reverse | `NftTransferFailed`, `ReimburseFailed` | `Reimbursed` | the refund was minted | closed |
    /// | Reverse | `NftTransferFailed`, `ReimburseFailed` | `ReimburseFailed` | no refund was minted | the GLDT is refunded, with a new timestamp |
    pub fn sns_resolution(&self, to: &SwapStatus) -> Result<SnsResolution, String> {
        use SwapStatus::*;
        use SwapType::*;

        let closed = |fact| SnsResolution {
            fact,
            settles_again: false,
        };
        let undone = |fact| SnsResolution {
            fact,
            settles_again: true,
        };
        match (self.swap_type, &self.status, to) {
            (Forward, Init | MintFailed(_) | ReimburseFailed(_), Reimbursed) => Ok(closed(
                "the user holds the NFT: it never came in, or it was given back",
            )),
            (Forward, NftTransferredFrom, Complete) => {
                Ok(closed("the GLDT was minted to the user"))
            }
            (Forward, NftTransferredFrom, MintFailed(_)) => Ok(undone(
                "no GLDT was minted; the NFT is given back to the user",
            )),
            (Forward, Init | MintFailed(_) | ReimburseFailed(_), ReimburseFailed(_)) => Ok(undone(
                "gldt_swap holds the NFT for this swap alone and no GLDT was minted for it; \
                     the NFT is given back to the user",
            )),
            (Reverse, Init, BurnFailed(_)) => Ok(closed("no GLDT was burned")),
            (Reverse, Init | Burned, ReimburseFailed(_)) => Ok(undone(
                "the GLDT was burned and the NFT was not sent; the GLDT is refunded",
            )),
            (Reverse, Init | Burned | NftTransferFailed(_) | ReimburseFailed(_), Complete) => {
                Ok(closed("the NFT reached the user"))
            }
            (Reverse, NftTransferFailed(_) | ReimburseFailed(_), Reimbursed) => {
                Ok(closed("the GLDT refund was minted to the user"))
            }
            (Reverse, NftTransferFailed(_) | ReimburseFailed(_), ReimburseFailed(_)) => Ok(undone(
                "no GLDT refund was minted; the GLDT is refunded with a new timestamp",
            )),
            _ => Err(format!(
                "no SNS resolution moves a {:?} swap from {:?} to {:?}",
                self.swap_type, self.status, to
            )),
        }
    }

    pub fn update_status(&mut self, new_status: SwapStatus) -> Result<(), String> {
        use SwapStatus::*;
        use SwapType::*;

        match (self.swap_type, &self.status, &new_status) {
            // ========================
            // Forward swap transitions
            // ========================
            (Forward, Init, NftTransferredFrom)
            | (Forward, Init, NftTransferFromFailed(_))
            | (Forward, NftTransferredFrom, Minted)
            | (Forward, NftTransferredFrom, MintFailed(_))
            | (Forward, MintFailed(_), Reimbursed)
            | (Forward, MintFailed(_), ReimburseFailed(_))
            | (Forward, ReimburseFailed(_), Reimbursed)
            | (Forward, Minted, Complete) => {
                self.status = new_status;
                Ok(())
            }

            // ========================
            // Reverse swap transitions
            // ========================
            (Reverse, Init, Burned)
            | (Reverse, Init, BurnFailed(_))
            | (Reverse, Burned, NftTransferred)
            | (Reverse, Burned, NftTransferFailed(_))
            | (Reverse, NftTransferFailed(_), Reimbursed)
            | (Reverse, NftTransferFailed(_), ReimburseFailed(_))
            | (Reverse, ReimburseFailed(_), Reimbursed)
            | (Reverse, NftTransferred, Complete) => {
                self.status = new_status;
                Ok(())
            }

            // ========================
            // Allow Complete/Reimbursed to stay the same
            // ========================
            (_, Complete, Complete) | (_, Reimbursed, Reimbursed) => Ok(()),

            // ========================
            // Catch-all for invalid transitions
            // ========================
            _ => Err(format!(
                "Invalid transition for {:?} swap from {:?} to {:?}",
                self.swap_type, self.status, new_status
            )),
        }
    }
}

/// What an SNS resolution of a failed swap states, from [`SwapInfo::sns_resolution`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnsResolution {
    /// The fact the proposal records.
    pub fact: &'static str,
    /// Whether the automatic settlement then undoes the swap; otherwise the swap is closed.
    pub settles_again: bool,
}

/// An SNS resolution of a failed swap: it moves the swap from `status` to `to`, as
/// [`SwapInfo::sns_resolution`] allows.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResolveSwap {
    pub index: SwapIndex,
    /// The swap's status when the proposal was written. The action fails if the status is
    /// another one by then; the reason text of a failure status is not compared.
    pub status: SwapStatus,
    /// The status the swap moves to, with the reason text it records for a failure status.
    pub to: SwapStatus,
}

#[derive(Serialize, Deserialize, CandidType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapType {
    Forward,
    Reverse,
}

impl std::fmt::Display for SwapType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            SwapType::Forward => "forward_swap",
            SwapType::Reverse => "reverse_swap",
        };
        write!(f, "{}", s)
    }
}

#[derive(
    Serialize, Deserialize, CandidType, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode,
)]
pub enum SwapStatus {
    #[n(0)]
    Init,
    #[n(1)]
    Minted,
    #[n(2)]
    MintFailed(#[n(0)] String),
    #[n(3)]
    Burned,
    #[n(4)]
    BurnFailed(#[n(0)] String),
    #[n(5)]
    NftTransferred,
    #[n(6)]
    NftTransferFailed(#[n(0)] String),
    #[n(7)]
    NftTransferredFrom,
    #[n(8)]
    NftTransferFromFailed(#[n(0)] String),
    #[n(9)]
    Complete,
    #[n(10)]
    Failed(#[n(0)] String),
    #[n(11)]
    Reimbursed,
    #[n(12)]
    ReimburseFailed(#[n(0)] String),
}
impl From<SwapStatus> for ICRC3Value {
    fn from(val: SwapStatus) -> Self {
        match val {
            SwapStatus::Init => ICRC3Value::Text("Init".into()),
            SwapStatus::Minted => ICRC3Value::Text("Minted".into()),
            SwapStatus::MintFailed(s) => ICRC3Value::Text(format!("MintFailed:{}", s)),
            SwapStatus::Burned => ICRC3Value::Text("Burned".into()),
            SwapStatus::BurnFailed(s) => ICRC3Value::Text(format!("BurnFailed:{}", s)),
            SwapStatus::NftTransferred => ICRC3Value::Text("NftTransferred".into()),
            SwapStatus::NftTransferFailed(s) => {
                ICRC3Value::Text(format!("NftTransferFailed:{}", s))
            }
            SwapStatus::NftTransferredFrom => ICRC3Value::Text("NftTransferredFrom".into()),
            SwapStatus::NftTransferFromFailed(s) => {
                ICRC3Value::Text(format!("NftTransferFromFailed:{}", s))
            }
            SwapStatus::Complete => ICRC3Value::Text("Complete".into()),
            SwapStatus::Failed(s) => ICRC3Value::Text(format!("Failed:{}", s)),
            SwapStatus::Reimbursed => ICRC3Value::Text("Reimbursed".into()),
            SwapStatus::ReimburseFailed(s) => ICRC3Value::Text(format!("ReimburseFailed:{}", s)),
        }
    }
}

impl TryFrom<&ICRC3Value> for SwapStatus {
    type Error = String;

    fn try_from(value: &ICRC3Value) -> Result<Self, Self::Error> {
        match value {
            ICRC3Value::Text(s) => {
                match s.as_str() {
                    "Init" => Ok(SwapStatus::Init),
                    "Minted" => Ok(SwapStatus::Minted),
                    "Burned" => Ok(SwapStatus::Burned),
                    "NftTransferred" => Ok(SwapStatus::NftTransferred),
                    "NftTransferredFrom" => Ok(SwapStatus::NftTransferredFrom),
                    "Complete" => Ok(SwapStatus::Complete),
                    "Reimbursed" => Ok(SwapStatus::Reimbursed),
                    other => {
                        // Handle variants with extra info like "MintFailed:<reason>"
                        if let Some(stripped) = other.strip_prefix("MintFailed:") {
                            Ok(SwapStatus::MintFailed(stripped.to_string()))
                        } else if let Some(stripped) = other.strip_prefix("BurnFailed:") {
                            Ok(SwapStatus::BurnFailed(stripped.to_string()))
                        } else if let Some(stripped) = other.strip_prefix("NftTransferFailed:") {
                            Ok(SwapStatus::NftTransferFailed(stripped.to_string()))
                        } else if let Some(stripped) = other.strip_prefix("NftTransferFromFailed:")
                        {
                            Ok(SwapStatus::NftTransferFromFailed(stripped.to_string()))
                        } else if let Some(stripped) = other.strip_prefix("Failed:") {
                            Ok(SwapStatus::Failed(stripped.to_string()))
                        } else if let Some(stripped) = other.strip_prefix("ReimburseFailed:") {
                            Ok(SwapStatus::ReimburseFailed(stripped.to_string()))
                        } else {
                            Err(format!("Unknown SwapStatus string: {}", s))
                        }
                    }
                }
            }
            _ => Err("ICRC3Value is not a Text variant".to_string()),
        }
    }
}
impl From<SwapInfo> for ICRC3Value {
    fn from(val: SwapInfo) -> Self {
        let mut map = BTreeMap::new();
        map.insert("index".to_string(), ICRC3Value::Nat(Nat::from(val.index.0)));
        map.insert("status".to_string(), val.status.into());
        map.insert(
            "created_at".to_string(),
            ICRC3Value::Nat(Nat::from(val.created_at)),
        );
        map.insert(
            "swap_type".to_string(),
            ICRC3Value::Text(match val.swap_type {
                SwapType::Forward => "Forward".into(),
                SwapType::Reverse => "Reverse".into(),
            }),
        );
        map.insert(
            "user_account".to_string(),
            ICRC3Value::Text(val.user_account.owner.to_text()), // could later be expanded into a map if needed
        );
        map.insert("nft".to_string(), val.nft.into());
        map.insert("tokens_amount".to_string(), val.tokens_amount.into());

        ICRC3Value::Map(map)
    }
}

#[derive(Serialize, Deserialize, CandidType, Clone, Debug, PartialEq, Eq)]
pub enum MintError {
    TransferFailed(TransferFailReason),
    UnexpectedError(ImpossibleErrorReason),
}

#[derive(Serialize, Deserialize, CandidType, Clone, Debug, PartialEq, Eq)]
pub enum TransferFailReason {
    TransferFromError(TransferFromError),
    TransferError(TransferErrorIcrc),
    CallError(String),
}

#[derive(Serialize, Deserialize, Debug, CandidType, Clone, PartialEq, Eq)]
pub enum ImpossibleErrorReason {
    PrincipalNotFound,
    AmountNotFound,
    NFTResponseInvalid,
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;

    fn swap(swap_type: SwapType, status: SwapStatus) -> SwapInfo {
        SwapInfo {
            index: Nat::from(0u8),
            status,
            created_at: 0,
            swap_type,
            user_account: Principal::from_slice(&[3; 29]).into(),
            nft: Nft {
                id: Nat::from(1u8),
                canister_id: Principal::from_slice(&[1; 10]),
            },
            tokens_amount: GeneralFractionalizationConfig {
                division: 10_000_000_000,
                swap_fee: Nat::from(90_000_000u64),
                ledger_id: Principal::from_slice(&[2; 10]),
            },
        }
    }

    /// Every status, each paired with whether a swap of that type ended in it holds an NFT
    /// that backs no GLDT.
    #[test]
    fn a_swap_reserves_its_nft_exactly_while_the_nft_backs_no_gldt() {
        use SwapStatus::*;
        let e = || "e".to_string();
        // (status, forward reserves, reverse reserves)
        let table = [
            (Init, true, true),
            (Minted, false, false),
            (MintFailed(e()), true, false),
            (Burned, false, true),
            (BurnFailed(e()), false, false),
            (NftTransferred, false, false),
            (NftTransferFailed(e()), false, true),
            (NftTransferredFrom, true, false),
            (NftTransferFromFailed(e()), false, false),
            (Complete, false, false),
            (Failed(e()), false, false),
            (Reimbursed, false, false),
            (ReimburseFailed(e()), true, true),
        ];
        for (status, forward, reverse) in table {
            assert_eq!(
                swap(SwapType::Forward, status.clone()).reserves_nft(),
                forward,
                "forward {status:?}"
            );
            assert_eq!(
                swap(SwapType::Reverse, status.clone()).reserves_nft(),
                reverse,
                "reverse {status:?}"
            );
        }
    }

    fn every_status() -> Vec<SwapStatus> {
        use SwapStatus::*;
        let e = || "e".to_string();
        vec![
            Init,
            Minted,
            MintFailed(e()),
            Burned,
            BurnFailed(e()),
            NftTransferred,
            NftTransferFailed(e()),
            NftTransferredFrom,
            NftTransferFromFailed(e()),
            Complete,
            Failed(e()),
            Reimbursed,
            ReimburseFailed(e()),
        ]
    }

    fn name(status: &SwapStatus) -> String {
        let debug = format!("{status:?}");
        debug.split('(').next().unwrap().to_string()
    }

    #[test]
    fn only_the_nft_of_a_swap_that_never_sent_it_away_must_be_held() {
        for swap_type in [SwapType::Forward, SwapType::Reverse] {
            for status in every_status() {
                let swap = swap(swap_type, status.clone());
                let expected = matches!(
                    (swap_type, name(&status).as_str()),
                    (SwapType::Forward, "NftTransferredFrom") | (SwapType::Reverse, "Init")
                );
                assert_eq!(
                    swap.nft_must_be_held(),
                    expected,
                    "{swap_type:?} {status:?}"
                );
                // an NFT that must be held is reserved
                assert!(!expected || swap.reserves_nft());
            }
        }
    }

    /// The settlement moves follow its table exactly, and start only from a status that
    /// reserves its NFT: a settled swap stays settled.
    #[test]
    fn the_settlement_moves_only_unsettled_swaps_along_its_table() {
        let table: &[(SwapType, &[&str], &[&str])] = &[
            (
                SwapType::Forward,
                &["Init"],
                &["Reimbursed", "ReimburseFailed", "NftTransferFromFailed"],
            ),
            (
                SwapType::Forward,
                &["NftTransferredFrom"],
                &["Complete", "MintFailed"],
            ),
            (
                SwapType::Forward,
                &["MintFailed", "ReimburseFailed"],
                &["Reimbursed", "ReimburseFailed"],
            ),
            (
                SwapType::Reverse,
                &["Init"],
                &["Burned", "BurnFailed", "ReimburseFailed", "Complete"],
            ),
            (
                SwapType::Reverse,
                &["Burned"],
                &["NftTransferFailed", "ReimburseFailed", "Complete"],
            ),
            (
                SwapType::Reverse,
                &["NftTransferFailed", "ReimburseFailed"],
                &["Reimbursed", "ReimburseFailed", "Complete"],
            ),
        ];
        let mut allowed_moves = 0;
        for swap_type in [SwapType::Forward, SwapType::Reverse] {
            for from in every_status() {
                for to in every_status() {
                    let expected = table.iter().any(|(t, froms, tos)| {
                        *t == swap_type
                            && froms.contains(&name(&from).as_str())
                            && tos.contains(&name(&to).as_str())
                    });
                    let mut swap = swap(swap_type, from.clone());
                    let result = swap.settle_status(to.clone());
                    assert_eq!(result.is_ok(), expected, "{swap_type:?} {from:?} -> {to:?}");
                    if expected {
                        allowed_moves += 1;
                        assert_eq!(swap.status, to);
                        assert!(swap_with(swap_type, from.clone()).reserves_nft());
                    } else {
                        assert_eq!(swap.status, from, "a refused move changes nothing");
                    }
                }
            }
        }
        assert_eq!(allowed_moves, 3 + 2 + 2 * 2 + 4 + 3 + 2 * 3);
    }

    fn swap_with(swap_type: SwapType, status: SwapStatus) -> SwapInfo {
        swap(swap_type, status)
    }

    /// Each SNS resolution is a settlement move; one that closes the swap leaves it settled,
    /// and one that hands it back to the automatic settlement leaves it reserving its NFT.
    #[test]
    fn an_sns_resolution_is_a_settlement_move_that_closes_or_hands_back() {
        let mut resolutions = 0;
        for swap_type in [SwapType::Forward, SwapType::Reverse] {
            for from in every_status() {
                for to in every_status() {
                    let swap = swap(swap_type, from.clone());
                    let Ok(resolution) = swap.sns_resolution(&to) else {
                        continue;
                    };
                    resolutions += 1;
                    let mut moved = swap.clone();
                    moved
                        .settle_status(to.clone())
                        .unwrap_or_else(|e| panic!("{swap_type:?} {from:?} -> {to:?}: {e}"));
                    assert_eq!(
                        moved.reserves_nft(),
                        resolution.settles_again,
                        "{swap_type:?} {from:?} -> {to:?}"
                    );
                }
            }
        }
        // forward: 3 to Reimbursed, Complete, MintFailed, 3 given back; reverse: BurnFailed, 2
        // to ReimburseFailed from Init or Burned, 4 to Complete, 2 to Reimbursed, 2 refund again
        assert_eq!(resolutions, 3 + 1 + 1 + 3 + 1 + 2 + 4 + 2 + 2);
    }

    #[test]
    fn an_sns_resolution_from_a_settled_swap_is_refused() {
        let complete = swap(SwapType::Reverse, SwapStatus::Complete);
        assert!(complete.sns_resolution(&SwapStatus::Reimbursed).is_err());
        let fee_failed = swap(SwapType::Reverse, SwapStatus::BurnFailed("e".into()));
        assert!(fee_failed
            .sns_resolution(&SwapStatus::ReimburseFailed("x".into()))
            .is_err());
    }
}
