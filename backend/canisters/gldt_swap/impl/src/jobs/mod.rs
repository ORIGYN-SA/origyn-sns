pub mod archive_blocks;
pub mod manage_token_supply;
pub mod settle_swaps;
pub mod transfer_fees;

pub(crate) fn start() {
    manage_token_supply::start_job();
    settle_swaps::start_job();
    transfer_fees::start_job();
    crate::bridge::start_jobs();
}
