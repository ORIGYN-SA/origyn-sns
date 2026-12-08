use candid::CandidType;
use serde::Deserialize;

pub type Args = ();
pub type Response = Vec<SupportedStandard>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupportedStandard {
    pub name: String,
    pub url: String,
}
