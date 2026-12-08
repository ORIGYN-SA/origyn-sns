//! Integration builds only: the whole state as `swapic_dex_core`'s snapshot encoding, so a test
//! can compare it with the state rebuilt from the event log.

pub type Args = ();
pub type Response = Vec<u8>;
