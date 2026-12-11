//! The world of the custody tests: the DEX installed by the SNS, its ledgers approved, users
//! with tokens in their wallets, and the calls and checks the tests make.

use std::cell::Ref;
use std::time::Duration;

use candid::{decode_one, encode_one, CandidType, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::approve::ApproveArgs;
use pocket_ic::common::rest::RawMessageId;
use pocket_ic::{PocketIc, RejectResponse};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use swapic_dex_api_canister::deposit::{self, DepositArgs, DepositError};
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::withdraw::{self, WithdrawArgs, WithdrawOk};
use swapic_dex_api_canister::{
    Account as WireAccount, LedgerKind, Limits, OpenTransferStatus, PauseState, TokenView,
    TransferView,
};
use swapic_dex_core::events::{self, Event, EventKind};
use swapic_dex_core::store::Snapshot;

use crate::client::icrc1_icrc2_token::{icrc1_balance_of, icrc1_transfer, icrc2_approve};
use crate::client::pocket::{execute_query, execute_update, unwrap_response};
use crate::swapic_dex_suite::invariants::{self, Solvency};
use crate::swapic_dex_suite::setup::fake_ledger::{self, FakeLedger};
use crate::swapic_dex_suite::setup::governance::{approve_token, assert_executed};
use crate::swapic_dex_suite::setup::ledgers::{self, LedgerCode};
use crate::swapic_dex_suite::setup::{init_args, DexEnv};

/// The ledger call timeout and the settle interval the custody tests install: the defaults.
pub const TIMEOUT_SECONDS: u64 = 120;
pub const SETTLE_SECONDS: u64 = 60;

/// The fee of the fake ledgers, and of the real ones.
pub const FAKE_FEE: u128 = 10;
pub const REAL_FEE: u128 = 10_000;

/// What the bystander holds in the DEX before a test attacks another token.
pub const BYSTANDER_BALANCE: u128 = 5_000_000;

/// Rounds a submitted call gets to finish.
const CALL_ROUNDS: u32 = 300;

/// A ledger the DEX has approved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub ledger: Principal,
    pub code: LedgerCode,
    pub kind: LedgerKind,
    pub fee: u128,
}

/// A DEX with three approved tokens: a real ICRC ledger no test attacks, and two fake
/// ledgers, one approved as `Dfinity` and one as `Other`.
pub struct CustodyEnv {
    pub dex: DexEnv,
    /// Owns the minting account of every test ledger.
    pub minter: Principal,
    pub icrc: Token,
    pub fake: Token,
    pub fake_other: Token,
}

/// The limits a DEX installed without limits gets. `with_custody` checks that they still are.
pub fn default_limits() -> Limits {
    Limits {
        max_swap_steps: 5_000,
        max_quote_routes: 10,
        max_quote_steps: 10_000,
        max_page_size: 500,
        max_events_per_page: 1_000,
        max_in_flight_per_caller: 32,
        max_in_flight_total: 2_000,
        max_open_transfers_per_token: 1_000,
        ledger_call_timeout_seconds: TIMEOUT_SECONDS as u32,
        settle_interval_seconds: SETTLE_SECONDS as u32,
        settle_batch: 20,
    }
}

/// Runs `test` on a custody world with the default limits, then the checks every test ends
/// with.
pub fn with_custody(test: impl FnOnce(&CustodyEnv)) {
    with_custody_limits(None, test)
}

/// Runs `test` on a custody world whose DEX was installed with `limits`, then the checks every
/// test ends with.
pub fn with_custody_limits(limits: Option<Limits>, test: impl FnOnce(&CustodyEnv)) {
    let env = CustodyEnv::new(limits);
    assert_eq!(
        env.dex.config().limits,
        limits.unwrap_or_else(default_limits)
    );
    test(&env);
    invariants::check(&env.dex);
}

/// User number `n`.
pub fn user(n: u8) -> Principal {
    Principal::from_slice(&[0x55, n])
}

pub fn alice() -> Account {
    Account {
        owner: user(1),
        subaccount: None,
    }
}

pub fn bob() -> Account {
    Account {
        owner: user(2),
        subaccount: None,
    }
}

/// The bystander: a user of the ICRC token only.
pub fn carol() -> Account {
    Account {
        owner: user(3),
        subaccount: None,
    }
}

/// Subaccount `n` of `owner`.
pub fn sub(owner: Principal, n: u8) -> Account {
    Account {
        owner,
        subaccount: Some([n; 32]),
    }
}

pub fn wire(account: Account) -> WireAccount {
    WireAccount {
        owner: account.owner,
        subaccount: account.subaccount.map(|bytes| bytes.to_vec()),
    }
}

/// The open transfers of the debug_custody query.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WaitingDeposit {
    pub attempt: u64,
    pub token: Principal,
    pub from: WireAccount,
    pub amount: Nat,
    pub sent_at: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DebugCustody {
    pub timer_at: Option<u64>,
    pub open: Vec<(Principal, u32)>,
    pub waiting: Vec<WaitingDeposit>,
}

#[derive(CandidType)]
struct SetTokenPausedArgs {
    ledger: Principal,
    paused: bool,
}

impl CustodyEnv {
    fn new(limits: Option<Limits>) -> Self {
        let dex = DexEnv::registered();
        dex.install(swapic_dex_api_canister::InitArgs {
            limits,
            ..init_args(&dex)
        });
        dex.register_functions();
        let minter = user(0);
        let mut env = Self {
            dex,
            minter,
            icrc: placeholder(),
            fake: placeholder(),
            fake_other: placeholder(),
        };
        env.icrc = env.add_token(LedgerCode::Icrc, LedgerKind::Dfinity, REAL_FEE);
        env.fake = env.add_token(LedgerCode::Fake, LedgerKind::Dfinity, FAKE_FEE);
        env.fake_other = env.add_token(LedgerCode::Fake, LedgerKind::Other, FAKE_FEE);
        env
    }

    pub fn pic(&self) -> Ref<'_, PocketIc> {
        self.dex.pic.borrow()
    }

    pub fn dex_id(&self) -> Principal {
        self.dex.dex
    }

    /// The DEX's own account on every ledger.
    pub fn dex_account(&self) -> Account {
        Account {
            owner: self.dex.dex,
            subaccount: None,
        }
    }

    pub fn minting_account(&self) -> Account {
        Account {
            owner: self.minter,
            subaccount: None,
        }
    }

    /// Installs a ledger running `code` and approves it in the DEX as `kind`, by an
    /// ApproveToken proposal.
    pub fn add_token(&self, code: LedgerCode, kind: LedgerKind, fee: u128) -> Token {
        let ledger = ledgers::install(&self.pic(), code, self.minter, fee);
        // The symbols `ledgers::install` gives each code; every test ledger has 8 decimals.
        let symbol = match code {
            LedgerCode::Icrc => "ICRC",
            LedgerCode::Icp => "ICP",
            LedgerCode::Fake => "FAKE",
        };
        let approval = approve_token(ledger, symbol, 8, fee, kind);
        assert_executed(&self.dex.propose_settings(vec![approval]));
        Token {
            ledger,
            code,
            kind,
            fee,
        }
    }

    pub fn fake_ledger(&self, token: Token) -> FakeLedger {
        assert_eq!(token.code, LedgerCode::Fake);
        FakeLedger {
            pic: self.dex.pic.clone(),
            id: token.ledger,
        }
    }

    // Calls.

    pub fn update<A: CandidType, R: CandidType + DeserializeOwned>(
        &self,
        sender: Principal,
        method: &str,
        args: &A,
    ) -> R {
        execute_update(&self.pic(), sender, self.dex.dex, method, args)
    }

    pub fn query<A: CandidType, R: CandidType + DeserializeOwned>(
        &self,
        method: &str,
        args: &A,
    ) -> R {
        execute_query(
            &self.pic(),
            Principal::anonymous(),
            self.dex.dex,
            method,
            args,
        )
    }

    /// Submits an update call to the DEX without running it.
    pub fn submit<A: CandidType>(&self, sender: Principal, method: &str, args: &A) -> RawMessageId {
        self.pic()
            .submit_call(self.dex.dex, sender, method, encode_one(args).unwrap())
            .expect("the call was not accepted")
    }

    /// Runs rounds until the submitted call has replied, and returns its reply.
    pub fn outcome<R: CandidType + DeserializeOwned>(&self, call: RawMessageId) -> R {
        unwrap_response(self.raw_outcome(call))
    }

    /// Runs rounds until the submitted call has finished, and returns its reply or reject.
    pub fn raw_outcome(&self, call: RawMessageId) -> Result<Vec<u8>, RejectResponse> {
        for _ in 0..CALL_ROUNDS {
            if let Some(reply) = self.pic().ingress_status(call.clone()) {
                return reply;
            }
            self.pic().tick();
        }
        panic!("the call did not finish in {CALL_ROUNDS} rounds");
    }

    /// Whether the submitted call has replied.
    pub fn finished(&self, call: &RawMessageId) -> bool {
        self.pic().ingress_status(call.clone()).is_some()
    }

    pub fn deposit_args(token: Token, amount: u128, account: Account) -> DepositArgs {
        DepositArgs {
            token: token.ledger,
            amount: Nat::from(amount),
            subaccount: account.subaccount.map(|bytes| bytes.to_vec()),
        }
    }

    pub fn withdraw_args(
        token: Token,
        amount: u128,
        account: Account,
        to: Option<Account>,
    ) -> WithdrawArgs {
        WithdrawArgs {
            token: token.ledger,
            amount: Nat::from(amount),
            subaccount: account.subaccount.map(|bytes| bytes.to_vec()),
            to: to.map(wire),
        }
    }

    pub fn deposit(&self, account: Account, token: Token, amount: u128) -> deposit::Response {
        let args = Self::deposit_args(token, amount, account);
        self.update(account.owner, "deposit", &args)
    }

    pub fn submit_deposit(&self, account: Account, token: Token, amount: u128) -> RawMessageId {
        let args = Self::deposit_args(token, amount, account);
        self.submit(account.owner, "deposit", &args)
    }

    pub fn withdraw(
        &self,
        account: Account,
        token: Token,
        amount: u128,
        to: Option<Account>,
    ) -> withdraw::Response {
        let args = Self::withdraw_args(token, amount, account, to);
        self.update(account.owner, "withdraw", &args)
    }

    pub fn submit_withdraw(
        &self,
        account: Account,
        token: Token,
        amount: u128,
        to: Option<Account>,
    ) -> RawMessageId {
        let args = Self::withdraw_args(token, amount, account, to);
        self.submit(account.owner, "withdraw", &args)
    }

    // Wallets.

    pub fn wallet(&self, token: Token, account: Account) -> u128 {
        let balance = icrc1_balance_of(&self.pic(), Principal::anonymous(), token.ledger, &account);
        u128::try_from(balance.0).expect("a wallet balance fits 128 bits")
    }

    /// The DEX's own balance on `token`'s ledger.
    pub fn dex_wallet(&self, token: Token) -> u128 {
        self.wallet(token, self.dex_account())
    }

    /// Mints `amount` to `account`.
    pub fn mint(&self, token: Token, account: Account, amount: u128) {
        if token.code == LedgerCode::Fake {
            self.fake_ledger(token).mint(account, amount);
            return;
        }
        let arg = TransferArg {
            from_subaccount: None,
            to: account,
            fee: None,
            created_at_time: None,
            memo: None,
            amount: Nat::from(amount),
        };
        let reply = icrc1_transfer(&self.pic(), self.minter, token.ledger, &arg);
        assert!(
            matches!(
                reply,
                crate::client::icrc1_icrc2_token::icrc1_transfer::Response::Ok(_)
            ),
            "the mint failed"
        );
    }

    /// Lets the DEX spend `amount` from `account`'s wallet.
    pub fn approve_dex(&self, token: Token, account: Account, amount: u128) {
        let args = ApproveArgs {
            from_subaccount: account.subaccount,
            spender: self.dex_account(),
            amount: Nat::from(amount),
            expected_allowance: None,
            expires_at: None,
            fee: None,
            memo: None,
            created_at_time: None,
        };
        let reply = icrc2_approve(&self.pic(), account.owner, token.ledger, &args);
        assert!(
            matches!(
                reply,
                crate::client::icrc1_icrc2_token::icrc2_approve::Response::Ok(_)
            ),
            "the approval failed: {reply:?}"
        );
    }

    /// Leaves exactly `amount` plus one deposit fee in `account`'s wallet, all of it approved
    /// for the DEX: a deposit of `amount` empties the wallet.
    pub fn ready_to_deposit(&self, token: Token, account: Account, amount: u128) {
        self.mint(token, account, amount + 2 * token.fee);
        self.approve_dex(token, account, amount + token.fee);
    }

    /// Deposits `amount` into `account`'s DEX balance and checks that it landed.
    pub fn deposit_ok(&self, token: Token, account: Account, amount: u128) {
        self.ready_to_deposit(token, account, amount);
        let reply = self.deposit(account, token, amount);
        assert!(reply.is_ok(), "the deposit failed: {reply:?}");
    }

    // The DEX's books.

    /// `account`'s DEX balance of `token`.
    pub fn balance(&self, account: Account, token: Token) -> u128 {
        let args = GetBalancesArgs {
            owner: account.owner,
            start_after: None,
            limit: None,
        };
        let balances: Vec<BalanceView> = self.query("get_balances", &args);
        balances
            .into_iter()
            .find(|view| view.account == wire(account) && view.token == token.ledger)
            .map(|view| u128::try_from(view.amount.0).expect("a balance fits 128 bits"))
            .unwrap_or(0)
    }

    /// The fee the DEX holds for `token`.
    pub fn fee_of(&self, token: Token) -> u128 {
        u128::try_from(self.token_view(token).fee.0).expect("a fee fits 128 bits")
    }

    /// The DEX's view of `token`.
    pub fn token_view(&self, token: Token) -> TokenView {
        let tokens: Vec<TokenView> = self.query("get_tokens", &GetTokensArgs::default());
        tokens
            .into_iter()
            .find(|view| view.ledger == token.ledger)
            .expect("the token is approved")
    }

    pub fn transfers(&self) -> Vec<TransferView> {
        self.query("get_transfers", &GetTransfersArgs::default())
    }

    pub fn transfer(&self, id: u64) -> Option<TransferView> {
        self.query("get_transfer", &id)
    }

    pub fn custody(&self) -> DebugCustody {
        execute_query(
            &self.pic(),
            self.dex.debug_caller(),
            self.dex.dex,
            "debug_custody",
            &(),
        )
    }

    /// Every event from number `start` on.
    pub fn events_since(&self, start: u64) -> Vec<Event> {
        let page = self.dex.event_bytes(start, u32::MAX);
        page.blocks
            .iter()
            .map(|bytes| events::decode(bytes).expect("a stored event does not decode"))
            .collect()
    }

    pub fn event_count(&self) -> u64 {
        self.dex.config().event_count
    }

    // Test hooks of the DEX, which take only `DexEnv::debug_caller`.

    pub fn lose_next_ledger_reply(&self, count: u32) {
        self.update::<_, ()>(self.dex.debug_caller(), "lose_next_ledger_reply", &count)
    }

    pub fn trap_after_next_ledger_call(&self) {
        self.update::<_, ()>(self.dex.debug_caller(), "trap_after_next_ledger_call", &())
    }

    pub fn set_paused(&self, paused: PauseState) {
        let reply: Result<(), String> =
            self.update(self.dex.debug_caller(), "debug_set_paused", &paused);
        reply.expect("the pause failed");
    }

    pub fn pause_token(&self, token: Token, paused: bool) {
        let args = SetTokenPausedArgs {
            ledger: token.ledger,
            paused,
        };
        let reply: Result<(), String> =
            self.update(self.dex.debug_caller(), "debug_set_token_paused", &args);
        reply.expect("the token pause failed");
    }

    // Ledgers.

    /// Stops `token`'s ledger, as its controller.
    pub fn stop_ledger(&self, token: Token) {
        self.pic()
            .stop_canister(token.ledger, Some(self.minter))
            .expect("the ledger did not stop");
    }

    pub fn start_ledger(&self, token: Token) {
        self.pic()
            .start_canister(token.ledger, Some(self.minter))
            .expect("the ledger did not start");
    }

    /// Replaces the code of a fake ledger, as its controller would. The fake ledger keeps its
    /// books on the heap only, so its new code starts with empty books.
    pub fn replace_ledger_code(&self, token: Token) {
        assert_eq!(token.code, LedgerCode::Fake);
        self.pic()
            .upgrade_canister(
                token.ledger,
                fake_ledger::wasm(),
                encode_one(()).unwrap(),
                Some(self.minter),
            )
            .expect("the ledger's code did not change");
    }

    // Time.

    /// Runs `count` rounds.
    pub fn rounds(&self, count: u32) {
        for _ in 0..count {
            self.pic().tick();
        }
    }

    /// Moves the clock `seconds` ahead and runs a few rounds.
    pub fn advance(&self, seconds: u64) {
        self.pic().advance_time(Duration::from_secs(seconds));
        self.rounds(5);
    }

    /// Moves the clock past the ledger call timeout: a call still waiting gets `SysUnknown`.
    pub fn pass_call_timeout(&self) {
        self.advance(TIMEOUT_SECONDS + 1);
    }

    /// Moves the clock past one settle interval and lets the settle timer run and its ledger
    /// calls finish.
    pub fn run_settle_timer(&self) {
        self.pic()
            .advance_time(Duration::from_secs(SETTLE_SECONDS + 1));
        self.rounds(15);
    }

    // Checks.

    /// The DEX's heap in bytes.
    pub fn heap_bytes(&self) -> u128 {
        let status = self
            .pic()
            .canister_status(self.dex.dex, Some(self.dex.sns.root_id))
            .expect("canister_status failed");
        u128::try_from(status.memory_metrics.wasm_memory_size.0).expect("the heap fits")
    }

    /// The DEX's canister log, one line per record.
    pub fn log_lines(&self) -> Vec<String> {
        self.pic()
            .fetch_canister_logs(self.dex.dex, self.dex.sns.root_id)
            .expect("fetch_canister_logs failed")
            .into_iter()
            .map(|record| String::from_utf8_lossy(&record.content).into_owned())
            .collect()
    }

    /// The solvency numbers of `token`.
    pub fn solvency(&self, token: Token) -> Solvency {
        let state =
            Snapshot::decode(&self.dex.state_dump()).expect("the state dump does not decode");
        invariants::solvency(&self.dex, &state)
            .into_iter()
            .find(|numbers| numbers.ledger == token.ledger)
            .expect("the token is approved")
    }

    /// The DEX has not trapped since it was installed.
    pub fn assert_never_trapped(&self) {
        let traps: Vec<String> = self
            .log_lines()
            .into_iter()
            .filter(|line| line.contains("[TRAP]"))
            .collect();
        assert_eq!(traps, Vec::<String>::new(), "the DEX trapped");
    }

    /// The solvency check skips `token`, whose ledger lied: the test checks its numbers itself.
    pub fn skip_solvency(&self, token: Token) {
        self.dex.unchecked.borrow_mut().extend([token.ledger]);
    }

    /// Puts `BYSTANDER_BALANCE` of the ICRC token in carol's DEX balance, before an attack on
    /// another token.
    pub fn bystander_deposits(&self) {
        self.deposit_ok(self.icrc, carol(), BYSTANDER_BALANCE);
    }

    /// After an attack on another token: carol's ICRC balance is untouched, she can still
    /// withdraw, the DEX answers its queries, and it never trapped.
    pub fn assert_bystander_unharmed(&self) {
        assert_eq!(self.balance(carol(), self.icrc), BYSTANDER_BALANCE);
        let amount = BYSTANDER_BALANCE / 2;
        let reply = self.withdraw(carol(), self.icrc, amount, None);
        assert!(
            reply.is_ok(),
            "the bystander's withdrawal failed: {reply:?}"
        );
        assert_eq!(
            self.balance(carol(), self.icrc),
            BYSTANDER_BALANCE - amount - REAL_FEE
        );
        assert_eq!(self.wallet(self.icrc, carol()), amount);
        assert!(self.dex.config().event_count > 0);
        let _ = self.transfers();
        self.assert_never_trapped();
    }

    /// Decodes a candid reply that a fake ledger kept from a call it made.
    pub fn decode<R: CandidType + DeserializeOwned>(bytes: &[u8]) -> R {
        decode_one(bytes).expect("the reply does not decode")
    }
}

/// Where an open transfer stands, without its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    InFlight,
    Pending,
    Stuck,
}

pub fn open_status(view: &TransferView) -> Open {
    match view.status {
        OpenTransferStatus::InFlight { .. } => Open::InFlight,
        OpenTransferStatus::Pending { .. } => Open::Pending,
        OpenTransferStatus::Stuck { .. } => Open::Stuck,
    }
}

impl CustodyEnv {
    /// Where open transfer `id` stands; it must be open.
    pub fn status_of(&self, id: u64) -> Open {
        let view = self
            .transfer(id)
            .unwrap_or_else(|| panic!("transfer {id} is not open"));
        open_status(&view)
    }

    /// The kinds of the events from number `start` on.
    pub fn kinds_since(&self, start: u64) -> Vec<EventKind> {
        self.events_since(start)
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// A withdrawal that answered `Pending`; returns its transfer id.
    pub fn pending_withdrawal(reply: withdraw::Response) -> u64 {
        match reply {
            Ok(WithdrawOk { withdrawal, .. })
                if withdrawal.status == swapic_dex_api_canister::WithdrawalStatus::Pending =>
            {
                withdrawal.transfer_id
            }
            other => panic!("the withdrawal is not pending: {other:?}"),
        }
    }

    /// A deposit that answered `DepositPending`; returns its transfer id.
    pub fn pending_deposit(reply: deposit::Response) -> u64 {
        match reply {
            Err(DepositError::DepositPending { transfer_id }) => transfer_id,
            other => panic!("the deposit is not pending: {other:?}"),
        }
    }

    /// Withdraws with the ledger's answer lost after the ledger executed the withdrawal;
    /// returns the transfer id.
    pub fn lost_withdrawal(&self, account: Account, token: Token, amount: u128) -> u64 {
        self.lose_next_ledger_reply(1);
        Self::pending_withdrawal(self.withdraw(account, token, amount, None))
    }

    /// Deposits with the ledger's answer lost after the ledger saw the call; returns the
    /// transfer id. The wallet must be ready.
    pub fn lost_deposit(&self, account: Account, token: Token, amount: u128) -> u64 {
        self.lose_next_ledger_reply(1);
        Self::pending_deposit(self.deposit(account, token, amount))
    }

    /// The withdrawal reply's status, for a reply that is `Ok`.
    pub fn completed_block(reply: &withdraw::Response) -> Nat {
        match reply {
            Ok(WithdrawOk { withdrawal, .. }) => match &withdrawal.status {
                swapic_dex_api_canister::WithdrawalStatus::Completed { block_index } => {
                    block_index.clone()
                }
                other => panic!("the withdrawal did not complete: {other:?}"),
            },
            Err(error) => panic!("the withdrawal failed: {error:?}"),
        }
    }
}

fn placeholder() -> Token {
    Token {
        ledger: Principal::anonymous(),
        code: LedgerCode::Fake,
        kind: LedgerKind::Dfinity,
        fee: 0,
    }
}
