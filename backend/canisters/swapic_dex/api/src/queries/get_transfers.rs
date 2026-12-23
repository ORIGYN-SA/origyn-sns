//! Open transfers in id order: all of them, or those whose books belong to one principal.

use candid::{CandidType, Principal};
use serde::Deserialize;

use crate::TransferView;

pub type Args = GetTransfersArgs;
pub type Response = Vec<TransferView>;

#[derive(CandidType, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct GetTransfersArgs {
    pub owner: Option<Principal>,
    pub start_after: Option<u64>,
    pub limit: Option<u32>,
}
