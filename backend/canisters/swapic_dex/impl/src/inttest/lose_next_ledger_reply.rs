use ic_cdk::update;

/// The DEX treats the replies of its next `count` transfer calls as lost, after the ledger
/// executed them.
#[update]
fn lose_next_ledger_reply(count: u32) {
    super::hooked_ledger::lose_replies(count);
}
