use ic_cdk::update;

/// The callback of the DEX's next transfer call traps once the reply arrives, as a bug after
/// the call would.
#[update]
fn trap_after_next_ledger_call() {
    super::hooked_ledger::trap_after_next();
}
