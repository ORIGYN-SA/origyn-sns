//! Stored event kinds as their public views: token ids become ledger principals, pool ids
//! become pool keys, amounts become `nat`.

use candid::Principal;
use swapic_dex_api_canister as api;
use swapic_dex_core::events::{
    Delivery, DepositReceipt, DesiredAmounts, EventKind, FeesCollected, HopRecord, LiquidityAdded,
    LiquidityRemoved, Minimums, PauseBy, RefundReason, Source, Swapped, TokenFeeBy, TokenPauseBy,
};
use swapic_dex_core::journal::{FailCause, LedgerError, LedgerReply, RetryReason};
use swapic_dex_core::route::SwapMode;
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{Config, PoolId, TokenId};

use super::{
    account_to_wire, build_version_to_wire, fee_tier_to_wire, ledger_kind_to_wire, limits_to_wire,
    nat_from_u128, nat_from_u256, pause_state_to_wire, pool_key_to_wire, purpose_to_wire,
};

/// The view of `kind`, or `None` when a token or pool it names has no row (which `apply`
/// never allows).
pub fn event_kind_view(kind: &EventKind, store: &impl Store) -> Option<api::EventKindView> {
    let names = Names { store };
    Some(match kind {
        EventKind::Installed { config } => api::EventKindView::Installed {
            config: config_record(config),
        },
        EventKind::Upgraded {
            version,
            commit_hash,
        } => api::EventKindView::Upgraded {
            version: build_version_to_wire(*version),
            commit_hash: commit_hash.clone(),
        },
        EventKind::TokenApproved {
            token: _,
            ledger,
            symbol,
            decimals,
            fee,
            minting_account,
            ledger_kind,
            ledger_controllers,
            ledger_module_hash,
        } => api::EventKindView::TokenApproved {
            ledger: *ledger,
            symbol: symbol.clone(),
            decimals: *decimals,
            fee: nat_from_u128(*fee),
            minting_account: minting_account.as_ref().map(account_to_wire),
            ledger_kind: ledger_kind_to_wire(*ledger_kind),
            ledger_controllers: ledger_controllers.clone(),
            ledger_module_hash: ledger_module_hash.map(|hash| hash.to_vec()),
        },
        EventKind::FeeTierAdded { fee, tick_spacing } => {
            api::EventKindView::FeeTierAdded(api::FeeTier {
                fee: fee.pips(),
                tick_spacing: tick_spacing.get(),
            })
        }
        EventKind::LimitsSet { limits } => api::EventKindView::LimitsSet {
            limits: limits_to_wire(*limits),
        },
        EventKind::PauseChanged { by, paused } => api::EventKindView::PauseChanged {
            by: pause_by(*by),
            paused: pause_state_to_wire(*paused),
        },
        EventKind::GuardiansChanged { guardians } => api::EventKindView::GuardiansChanged {
            guardians: guardians.clone(),
        },
        EventKind::ProtocolFeeSet { divisor } => {
            api::EventKindView::ProtocolFeeSet { divisor: *divisor }
        }
        EventKind::PoolCreated {
            pool,
            token0,
            token1,
            fee,
            tick_spacing,
            sqrt_price_x96,
            tick,
        } => api::EventKindView::PoolCreated {
            pool_id: pool.0,
            pool: api::PoolKey {
                token0: names.ledger(*token0)?,
                token1: names.ledger(*token1)?,
                fee: fee.pips(),
            },
            tick_spacing: tick_spacing.get(),
            sqrt_price_x96: nat_from_u256(*sqrt_price_x96),
            tick: *tick,
        },
        EventKind::DepositStarted {
            transfer,
            token,
            from,
            amount,
            purpose,
            memo,
            created_at_time,
            reply,
        } => api::EventKindView::DepositStarted {
            transfer: transfer.0,
            token: names.ledger(*token)?,
            from: account_to_wire(from),
            amount: nat_from_u128(*amount),
            purpose: purpose_to_wire(*purpose),
            memo: memo.to_vec(),
            created_at_time: *created_at_time,
            reply: ledger_reply(reply),
        },
        EventKind::WithdrawStarted {
            transfer,
            token,
            from,
            to,
            amount,
            fee,
        } => api::EventKindView::WithdrawStarted {
            transfer: transfer.0,
            token: names.ledger(*token)?,
            from: account_to_wire(from),
            to: account_to_wire(to),
            amount: nat_from_u128(*amount),
            fee: nat_from_u128(*fee),
        },
        EventKind::Swapped(swapped) => {
            api::EventKindView::Swapped(Box::new(names.swapped(swapped)?))
        }
        EventKind::LiquidityAdded(added) => {
            api::EventKindView::LiquidityAdded(names.liquidity_added(added)?)
        }
        EventKind::LiquidityRemoved(removed) => {
            api::EventKindView::LiquidityRemoved(names.liquidity_removed(removed)?)
        }
        EventKind::FeesCollected(collected) => {
            api::EventKindView::FeesCollected(names.fees_collected(collected)?)
        }
        EventKind::TransferSettled {
            transfer,
            block_index,
            duplicate,
        } => api::EventKindView::TransferSettled {
            transfer: transfer.0,
            block_index: nat_from_u128(*block_index),
            duplicate: *duplicate,
        },
        EventKind::TransferFailed { transfer, cause } => api::EventKindView::TransferFailed {
            transfer: transfer.0,
            cause: fail_cause(cause),
        },
        EventKind::TransferPending {
            transfer,
            attempt,
            reply,
        } => api::EventKindView::TransferPending {
            transfer: transfer.0,
            attempt: *attempt,
            reply: ledger_reply(reply),
        },
        EventKind::TransferRetried {
            transfer,
            reason,
            created_at_time,
        } => api::EventKindView::TransferRetried {
            transfer: transfer.0,
            reason: retry_reason(*reason),
            created_at_time: *created_at_time,
        },
        EventKind::TransferStuck { transfer } => api::EventKindView::TransferStuck {
            transfer: transfer.0,
        },
        EventKind::TransferResolved {
            transfer,
            executed,
            block_index,
            version,
        } => api::EventKindView::TransferResolved {
            transfer: transfer.0,
            executed: *executed,
            block_index: block_index.map(nat_from_u128),
            version: build_version_to_wire(*version),
        },
        EventKind::TokenFeeUpdated {
            token,
            old_fee,
            new_fee,
            by,
        } => api::EventKindView::TokenFeeUpdated {
            token: names.ledger(*token)?,
            old_fee: nat_from_u128(*old_fee),
            new_fee: nat_from_u128(*new_fee),
            by: token_fee_by(*by),
        },
        EventKind::ProtocolFeesCollected {
            token,
            amount,
            to,
            transfer,
            fee,
        } => api::EventKindView::ProtocolFeesCollected {
            token: names.ledger(*token)?,
            amount: nat_from_u128(*amount),
            to: account_to_wire(to),
            transfer: transfer.0,
            fee: nat_from_u128(*fee),
        },
        EventKind::TokenPauseChanged { token, paused, by } => {
            api::EventKindView::TokenPauseChanged {
                token: names.ledger(*token)?,
                paused: *paused,
                by: token_pause_by(*by),
            }
        }
        EventKind::DepositRefunded {
            purpose,
            reason,
            refunds,
            deposits,
        } => api::EventKindView::DepositRefunded {
            purpose: purpose_to_wire(*purpose),
            reason: names.refund_reason(reason)?,
            refunds: names.deliveries(refunds)?,
            deposits: names.receipts(deposits)?,
        },
        EventKind::Deposited {
            token,
            from,
            amount,
            memo,
            block_index,
        } => api::EventKindView::Deposited {
            token: names.ledger(*token)?,
            from: account_to_wire(from),
            amount: nat_from_u128(*amount),
            memo: memo.to_vec(),
            block_index: nat_from_u128(*block_index),
        },
    })
}

/// The reply view of the hops of a route as it ran, in swap order, or `None` when a pool or
/// token a hop names has no row.
pub fn hop_results(hops: &[HopRecord], store: &impl Store) -> Option<Vec<api::HopResult>> {
    let names = Names { store };
    hops.iter().map(|hop| names.hop_result(hop)).collect()
}

/// The installed configuration as the public record.
pub fn config_record(config: &Config) -> api::ConfigRecord {
    api::ConfigRecord {
        layout_version: config.layout_version,
        version: build_version_to_wire(config.version),
        commit_hash: config.commit_hash.clone(),
        test_mode: config.test_mode,
        sns_governance: config.sns_governance,
        guardians: config.guardians.clone(),
        paused: pause_state_to_wire(config.paused),
        protocol_fee_divisor: config.protocol_fee_divisor,
        fee_tiers: config
            .fee_tiers
            .iter()
            .copied()
            .map(fee_tier_to_wire)
            .collect(),
        limits: limits_to_wire(config.limits),
    }
}

/// Turns ids into the ledgers and pool keys of the rows they name.
struct Names<'a, S> {
    store: &'a S,
}

impl<S: Store> Names<'_, S> {
    fn ledger(&self, token: TokenId) -> Option<Principal> {
        self.store.token(token).map(|info| info.ledger)
    }

    fn pool(&self, pool: PoolId) -> Option<api::PoolKey> {
        pool_key_to_wire(&self.store.pool(pool)?.key(), self.store)
    }

    fn refund_reason(&self, reason: &RefundReason) -> Option<api::RefundReasonRecord> {
        Some(match reason {
            RefundReason::OperationFailed { error } => api::RefundReasonRecord::OperationFailed {
                error: error.as_str().to_owned(),
            },
            RefundReason::OtherDepositFailed { token, transfer } => {
                api::RefundReasonRecord::OtherDepositFailed {
                    token: self.ledger(*token)?,
                    transfer: transfer.map(|id| id.0),
                }
            }
            RefundReason::LateSettle {
                transfer,
                block_index,
                duplicate,
            } => api::RefundReasonRecord::LateSettle {
                transfer: transfer.0,
                block_index: nat_from_u128(*block_index),
                duplicate: *duplicate,
            },
        })
    }

    fn delivery(&self, delivery: &Delivery) -> Option<api::DeliveryRecord> {
        Some(match delivery {
            Delivery::DexBalance {
                account,
                token,
                amount,
            } => api::DeliveryRecord::DexBalance {
                account: account_to_wire(account),
                token: self.ledger(*token)?,
                amount: nat_from_u128(*amount),
            },
            Delivery::Wallet {
                transfer,
                to,
                token,
                amount,
                fee,
            } => api::DeliveryRecord::Wallet {
                transfer: transfer.0,
                to: account_to_wire(to),
                token: self.ledger(*token)?,
                amount: nat_from_u128(*amount),
                fee: nat_from_u128(*fee),
            },
        })
    }

    fn deliveries(&self, deliveries: &[Delivery]) -> Option<Vec<api::DeliveryRecord>> {
        deliveries.iter().map(|d| self.delivery(d)).collect()
    }

    fn receipt(&self, receipt: &DepositReceipt) -> Option<api::DepositReceiptRecord> {
        Some(api::DepositReceiptRecord {
            token: self.ledger(receipt.token)?,
            from: account_to_wire(&receipt.from),
            amount: nat_from_u128(receipt.amount),
            memo: receipt.memo.to_vec(),
            block_index: nat_from_u128(receipt.block_index),
        })
    }

    fn receipts(&self, receipts: &[DepositReceipt]) -> Option<Vec<api::DepositReceiptRecord>> {
        receipts
            .iter()
            .map(|receipt| self.receipt(receipt))
            .collect()
    }

    fn hop(&self, hop: &HopRecord) -> Option<api::HopRecord> {
        Some(api::HopRecord {
            pool: self.pool(hop.pool)?,
            zero_for_one: hop.zero_for_one,
            amount_in: nat_from_u128(hop.amount_in),
            amount_out: nat_from_u128(hop.amount_out),
            lp_fee: nat_from_u128(hop.lp_fee),
            protocol_fee: nat_from_u128(hop.protocol_fee),
            sqrt_price_after: nat_from_u256(hop.sqrt_price_after),
            tick_after: hop.tick_after,
            liquidity_after: nat_from_u128(hop.liquidity_after),
            steps: hop.steps,
            initialized_ticks_crossed: hop.initialized_ticks_crossed,
        })
    }

    /// The reply view of a hop: the pool's key and the tokens in and out.
    fn hop_result(&self, hop: &HopRecord) -> Option<api::HopResult> {
        let pool = self.store.pool(hop.pool)?;
        let (token_in, token_out) = if hop.zero_for_one {
            (pool.token0, pool.token1)
        } else {
            (pool.token1, pool.token0)
        };
        Some(api::HopResult {
            pool: self.pool(hop.pool)?,
            token_in: self.ledger(token_in)?,
            token_out: self.ledger(token_out)?,
            amount_in: nat_from_u128(hop.amount_in),
            amount_out: nat_from_u128(hop.amount_out),
            lp_fee: nat_from_u128(hop.lp_fee),
            protocol_fee: nat_from_u128(hop.protocol_fee),
            sqrt_price_x96_after: nat_from_u256(hop.sqrt_price_after),
            tick_after: hop.tick_after,
            liquidity_after: nat_from_u128(hop.liquidity_after),
            initialized_ticks_crossed: hop.initialized_ticks_crossed,
            steps: hop.steps,
        })
    }

    fn swapped(&self, swapped: &Swapped) -> Option<api::SwappedRecord> {
        Some(api::SwappedRecord {
            from: account_to_wire(&swapped.from),
            source: source(swapped.source),
            mode: match swapped.mode {
                SwapMode::ExactInput => api::SwapMode::ExactInput,
                SwapMode::ExactOutput => api::SwapMode::ExactOutput,
            },
            token_in: self.ledger(swapped.token_in)?,
            token_out: self.ledger(swapped.token_out)?,
            amount_in: nat_from_u128(swapped.amount_in),
            amount_out: nat_from_u128(swapped.amount_out),
            amount_limit: nat_from_u128(swapped.amount_limit),
            hops: swapped
                .hops
                .iter()
                .map(|hop| self.hop(hop))
                .collect::<Option<_>>()?,
            delivery: self.delivery(&swapped.delivery)?,
            leftover: match &swapped.leftover {
                Some(leftover) => Some(self.delivery(leftover)?),
                None => None,
            },
            deposit: match &swapped.deposit {
                Some(deposit) => Some(self.receipt(deposit)?),
                None => None,
            },
        })
    }

    fn liquidity_added(&self, added: &LiquidityAdded) -> Option<api::LiquidityAddedRecord> {
        Some(api::LiquidityAddedRecord {
            position: added.position.0,
            opened: added.opened,
            owner: account_to_wire(&added.owner),
            from: account_to_wire(&added.from),
            source: source(added.source),
            pool: self.pool(added.pool)?,
            tick_lower: added.tick_lower,
            tick_upper: added.tick_upper,
            liquidity_added: nat_from_u128(added.liquidity_added),
            liquidity_after: nat_from_u128(added.liquidity_after),
            amount0: nat_from_u128(added.amount0),
            amount1: nat_from_u128(added.amount1),
            fees_owed0: nat_from_u128(added.fees_owed0),
            fees_owed1: nat_from_u128(added.fees_owed1),
            minimums: minimums(&added.minimums),
            returned: self.deliveries(&added.returned)?,
            deposits: self.receipts(&added.deposits)?,
            desired: desired_amounts(&added.desired),
        })
    }

    fn liquidity_removed(&self, removed: &LiquidityRemoved) -> Option<api::LiquidityRemovedRecord> {
        Some(api::LiquidityRemovedRecord {
            position: removed.position.0,
            owner: account_to_wire(&removed.owner),
            pool: self.pool(removed.pool)?,
            tick_lower: removed.tick_lower,
            tick_upper: removed.tick_upper,
            liquidity_removed: nat_from_u128(removed.liquidity_removed),
            liquidity_after: nat_from_u128(removed.liquidity_after),
            closed: removed.closed,
            amount0: nat_from_u128(removed.amount0),
            amount1: nat_from_u128(removed.amount1),
            fees0: nat_from_u128(removed.fees0),
            fees1: nat_from_u128(removed.fees1),
            minimums: minimums(&removed.minimums),
            deliveries: self.deliveries(&removed.deliveries)?,
        })
    }

    fn fees_collected(&self, collected: &FeesCollected) -> Option<api::FeesCollectedRecord> {
        Some(api::FeesCollectedRecord {
            position: collected.position.0,
            owner: account_to_wire(&collected.owner),
            pool: self.pool(collected.pool)?,
            tick_lower: collected.tick_lower,
            tick_upper: collected.tick_upper,
            fees0: nat_from_u128(collected.fees0),
            fees1: nat_from_u128(collected.fees1),
            deliveries: self.deliveries(&collected.deliveries)?,
        })
    }
}

fn pause_by(by: PauseBy) -> api::PauseBy {
    match by {
        PauseBy::Sns => api::PauseBy::Sns,
        PauseBy::Guardian => api::PauseBy::Guardian,
    }
}

fn token_fee_by(by: TokenFeeBy) -> api::TokenFeeBy {
    match by {
        TokenFeeBy::Dex => api::TokenFeeBy::Dex,
        TokenFeeBy::Sns => api::TokenFeeBy::Sns,
    }
}

pub fn token_pause_by(by: TokenPauseBy) -> api::TokenPauseBy {
    match by {
        TokenPauseBy::Sns => api::TokenPauseBy::Sns,
        TokenPauseBy::Guardian => api::TokenPauseBy::Guardian,
        TokenPauseBy::Dex { transfer } => api::TokenPauseBy::Dex {
            transfer: transfer.0,
        },
    }
}

fn source(source: Source) -> api::SourceKind {
    match source {
        Source::DexBalance => api::SourceKind::DexBalance,
        Source::Wallet => api::SourceKind::Wallet,
    }
}

fn minimums(minimums: &Minimums) -> api::Minimums {
    api::Minimums {
        amount0: nat_from_u128(minimums.amount0),
        amount1: nat_from_u128(minimums.amount1),
    }
}

fn desired_amounts(desired: &DesiredAmounts) -> api::DesiredAmounts {
    api::DesiredAmounts {
        amount0: nat_from_u128(desired.amount0),
        amount1: nat_from_u128(desired.amount1),
    }
}

fn ledger_error(error: &LedgerError) -> api::LedgerErrorRecord {
    match error {
        LedgerError::BadFee { expected_fee } => api::LedgerErrorRecord::BadFee {
            expected_fee: nat_from_u128(*expected_fee),
        },
        LedgerError::BadBurn { min_burn_amount } => api::LedgerErrorRecord::BadBurn {
            min_burn_amount: nat_from_u128(*min_burn_amount),
        },
        LedgerError::InsufficientFunds { balance } => api::LedgerErrorRecord::InsufficientFunds {
            balance: nat_from_u128(*balance),
        },
        LedgerError::InsufficientAllowance { allowance } => {
            api::LedgerErrorRecord::InsufficientAllowance {
                allowance: nat_from_u128(*allowance),
            }
        }
        LedgerError::TooOld => api::LedgerErrorRecord::TooOld,
        LedgerError::CreatedInFuture { ledger_time } => api::LedgerErrorRecord::CreatedInFuture {
            ledger_time: *ledger_time,
        },
        LedgerError::Duplicate { duplicate_of } => api::LedgerErrorRecord::Duplicate {
            duplicate_of: nat_from_u128(*duplicate_of),
        },
        LedgerError::TemporarilyUnavailable => api::LedgerErrorRecord::TemporarilyUnavailable,
        LedgerError::GenericError {
            error_code,
            message,
        } => api::LedgerErrorRecord::GenericError {
            error_code: nat_from_u128(*error_code),
            message: message.as_str().to_owned(),
        },
    }
}

fn ledger_reply(reply: &LedgerReply) -> api::LedgerReplyRecord {
    match reply {
        LedgerReply::Executed { block_index } => api::LedgerReplyRecord::Executed {
            block_index: nat_from_u128(*block_index),
        },
        LedgerReply::Refused(error) => api::LedgerReplyRecord::Refused(ledger_error(error)),
        LedgerReply::Rejected { message } => api::LedgerReplyRecord::Rejected {
            message: message.as_str().to_owned(),
        },
        LedgerReply::Unknown { message } => api::LedgerReplyRecord::Unknown {
            message: message.as_str().to_owned(),
        },
    }
}

fn fail_cause(cause: &FailCause) -> api::FailCauseRecord {
    match cause {
        FailCause::Reply(reply) => api::FailCauseRecord::Reply(ledger_reply(reply)),
        FailCause::FeeChanged { old_fee, new_fee } => api::FailCauseRecord::FeeChanged {
            old_fee: nat_from_u128(*old_fee),
            new_fee: new_fee.map(nat_from_u128),
        },
    }
}

fn retry_reason(reason: RetryReason) -> api::RetryReasonRecord {
    match reason {
        RetryReason::TooOld => api::RetryReasonRecord::TooOld,
        RetryReason::CreatedInFuture => api::RetryReasonRecord::CreatedInFuture,
    }
}
