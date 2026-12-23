//! Integration builds only: stores `Args` as the config's bytes, as a later layout might have
//! written them, and returns the bytes it replaced, so a test can try an upgrade over a layout
//! this code does not know and then put the old bytes back.

pub type Args = Vec<u8>;
pub type Response = Vec<u8>;
