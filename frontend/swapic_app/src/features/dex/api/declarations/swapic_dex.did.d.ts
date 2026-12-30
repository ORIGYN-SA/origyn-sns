import type { Principal } from '@icp-sdk/core/principal';
import type { ActorMethod } from '@icp-sdk/core/agent';
import type { IDL } from '@icp-sdk/core/candid';

/**
 * An ICRC-1 account. A subaccount must have 32 bytes; a missing one is the default (all
 * zero) subaccount. The canister refuses other lengths with `InvalidSubaccount`.
 */
export interface Account {
  'owner' : Principal,
  'subaccount' : [] | [Uint8Array | number[]],
}
export interface AddLiquidityArgs {
  /**
   * Any subaccount of the caller, DEX balance or wallet.
   */
  'from' : Source,
  /**
   * Nanoseconds since the Unix epoch.
   */
  'deadline' : [] | [bigint],
  'amounts' : LiquidityAmounts,
  'position_id' : bigint,
}
/**
 * The errors of `open_position` and `add_liquidity`.
 */
export type AddLiquidityError = {
    /**
     * Your deposits arrived but could not be added; they were sent back.
     */
    'Refunded' : { 'error' : LiquidityFailure, 'refunds' : Array<Delivery> }
  } |
  {
    /**
     * The ledger of `token` could not be called; the other token, if it arrived, was sent
     * back.
     */
    'LedgerCallFailed' : {
      'token' : Principal,
      'message' : string,
      'refunds' : Array<Delivery>,
    }
  } |
  {
    /**
     * The ledger refused the deposit of `token`; the other token, if it arrived, was sent
     * back.
     */
    'DepositFailed' : {
      'token' : Principal,
      'error' : LedgerErrorRecord,
      'refunds' : Array<Delivery>,
    }
  } |
  {
    /**
     * Nothing moved.
     */
    'Rejected' : LiquidityFailure
  } |
  {
    /**
     * Your deposits landed (`landed`) or may land, but the DEX could not save them or their
     * refunds; nothing was added. The settle timer sends each back to your wallet when it
     * settles it, and settles the deposits whose answers were lost too; `pending_transfer_ids`
     * names those it has records for.
     */
    'DepositNotSaved' : {
      'landed' : Array<DepositBlock>,
      'message' : string,
      'pending_transfer_ids' : BigUint64Array | bigint[],
    }
  } |
  {
    /**
     * A deposit's answer was lost, or the settle timer took a deposit over; it goes back to
     * the wallet when it settles. `transfer_ids` names the journal records that settle them;
     * a lost answer the DEX could not save has no record yet, and the settle timer finds it.
     * `error` is why the add failed when it ran after the deposits landed, or InternalError
     * when the DEX itself failed on a deposit; null otherwise.
     */
    'DepositPending' : {
      'transfer_ids' : BigUint64Array | bigint[],
      'error' : [] | [LiquidityFailure],
      'refunds' : Array<Delivery>,
    }
  };
/**
 * The reply of `open_position` and `add_liquidity`.
 */
export interface AddLiquidityOk {
  'liquidity' : bigint,
  /**
   * Paid into the pool.
   */
  'amount0' : bigint,
  'amount1' : bigint,
  'liquidity_added' : bigint,
  /**
   * Unclaimed fees on the position; `collect_fees` or `remove_liquidity` pays them.
   */
  'tokens_owed0' : bigint,
  'tokens_owed1' : bigint,
  'event_id' : bigint,
  /**
   * Wallet source: the unused amounts, sent back.
   */
  'refunds' : Array<Delivery>,
  /**
   * The new number, for `open_position`.
   */
  'position_id' : bigint,
}
export type Args = { 'Upgrade' : UpgradeArgs } |
  { 'Init' : InitArgs };
/**
 * The last balance of the previous page.
 */
export interface BalanceCursor {
  'token' : Principal,
  'subaccount' : [] | [Uint8Array | number[]],
}
export interface BalanceView {
  'token' : Principal,
  'account' : Account,
  'amount' : bigint,
}
/**
 * Represents a semantic version number following the MAJOR.MINOR.PATCH format.
 * 
 * # Examples
 * 
 * ```
 * use types::BuildVersion;
 * 
 * let version = BuildVersion::new(1, 2, 3);
 * assert_eq!(version.to_string(), "1.2.3");
 * 
 * let parsed = "1.2.3".parse::<BuildVersion>().unwrap();
 * assert_eq!(version, parsed);
 * ```
 */
export interface BuildVersion {
  /**
   * Major version number, incremented for incompatible API changes
   */
  'major' : number,
  /**
   * Minor version number, incremented for backwards-compatible functionality additions
   */
  'minor' : number,
  /**
   * Patch version number, incremented for backwards-compatible bug fixes
   */
  'patch' : number,
}
export interface CollectFeesArgs {
  /**
   * A missing account means the position's owner account.
   */
  'to' : Destination,
  'position_id' : bigint,
}
export interface CollectFeesOk {
  'deliveries' : Array<Delivery>,
  'event_id' : bigint,
  'fees0' : bigint,
  'fees1' : bigint,
  'position_id' : bigint,
}
/**
 * Refusals every update method makes before anything moves.
 */
export type CommonError = { 'TooManyInFlight' : null } |
  { 'Paused' : PauseSwitch } |
  {
    /**
     * The DEX's event log is nearly full and keeps its last room for exits: new swaps,
     * liquidity adds, positions, pools, deposits and removes that leave liquidity in their
     * position wait until an upgrade makes room. Withdrawals, removes of a whole position
     * and fee collections go on.
     */
    'EventLogNearlyFull' : null
  } |
  { 'DeadlinePassed' : { 'now' : bigint, 'deadline' : bigint } } |
  {
    /**
     * The token has too many open transfers; try again later.
     */
    'TokenBusy' : { 'token' : Principal }
  } |
  {
    /**
     * A subaccount that does not have 32 bytes.
     */
    'InvalidSubaccount' : null
  } |
  {
    /**
     * Everything involving this token is stopped.
     */
    'TokenPaused' : { 'token' : Principal }
  } |
  { 'AmountZero' : null } |
  {
    /**
     * The token's ledger failed a call or did not answer it: it may be stopped, broken or
     * overloaded. New transfers of the token wait until the ledger answers again, which the
     * DEX checks at each settle run (60 s by default). Trading on DEX balances goes on.
     */
    'LedgerDown' : { 'token' : Principal }
  } |
  {
    /**
     * Anonymous, the DEX itself, or the token's minting account.
     */
    'RecipientNotAllowed' : { 'recipient' : Account }
  } |
  { 'TokenNotApproved' : { 'token' : Principal } } |
  {
    /**
     * The DEX found its own state inconsistent, which never happens: a bug. Nothing moved
     * that the reply does not name; the canister log has the details.
     */
    'InternalError' : { 'message' : string }
  } |
  {
    /**
     * The caller has `max` transfers of this token that only an SNS upgrade can settle, or
     * the token has `max` such transfers in all, which holds back only new deposits. New
     * transfers wait until some of them are settled.
     */
    'TooManyStuckTransfers' : { 'max' : number, 'token' : Principal }
  } |
  {
    /**
     * An amount does not fit 128 bits (swap, deposit and liquidity amounts: 127 bits).
     */
    'AmountTooLarge' : null
  } |
  { 'AnonymousCaller' : null };
/**
 * The configuration an install wrote.
 */
export interface ConfigRecord {
  'fee_tiers' : Array<FeeTier>,
  'test_mode' : boolean,
  'guardians' : Array<Principal>,
  'version' : BuildVersion,
  'sns_governance' : Principal,
  'protocol_fee_divisor' : number,
  'layout_version' : number,
  'commit_hash' : string,
  'limits' : Limits,
  'paused' : PauseState,
}
/**
 * The canister's settings and the size of its books.
 */
export interface ConfigView {
  'fee_tiers' : Array<FeeTier>,
  'guardians' : Array<Principal>,
  'pool_count' : number,
  'event_count' : bigint,
  'version' : BuildVersion,
  'sns_governance' : Principal,
  'token_count' : number,
  /**
   * 0 is off; otherwise the protocol takes 1/divisor of every swap fee.
   */
  'protocol_fee_divisor' : number,
  'commit_hash' : string,
  'open_transfers' : bigint,
  'limits' : Limits,
  'paused' : PauseState,
}
export interface ConsentInfo {
  'metadata' : ConsentMessageMetadata,
  'consent_message' : ConsentMessage,
}
export type ConsentMessage = { 'FieldsDisplayMessage' : FieldsDisplay } |
  { 'GenericDisplayMessage' : string };
export interface ConsentMessageMetadata {
  'utc_offset_minutes' : [] | [number],
  'language' : string,
}
export interface ConsentMessageRequest {
  'arg' : Uint8Array | number[],
  'method' : string,
  'user_preferences' : ConsentMessageSpec,
}
export interface ConsentMessageSpec {
  'metadata' : ConsentMessageMetadata,
  'device_spec' : [] | [DisplayMessageType],
}
export interface CreatePoolArgs {
  /**
   * Square root of the starting price (token1 per token0), Q64.96.
   */
  'sqrt_price_x96' : bigint,
  'pool' : PoolKey,
}
/**
 * Why a pool was not created: every `CommonError` case, then its own. It fails only
 * before anything moves.
 */
export type CreatePoolError = {
    /**
     * The key must be sorted. The DEX never sorts it, because amount0 and amount1 would
     * swap meaning.
     */
    'TokensOutOfOrderOrEqual' : { 'token0' : Principal, 'token1' : Principal }
  } |
  { 'TooManyInFlight' : null } |
  { 'Paused' : PauseSwitch } |
  { 'EventLogNearlyFull' : null } |
  { 'DeadlinePassed' : { 'now' : bigint, 'deadline' : bigint } } |
  { 'TokenBusy' : { 'token' : Principal } } |
  { 'InvalidSubaccount' : null } |
  { 'TokenPaused' : { 'token' : Principal } } |
  { 'AmountZero' : null } |
  { 'InvalidSqrtPrice' : { 'sqrt_price_x96' : bigint } } |
  { 'LedgerDown' : { 'token' : Principal } } |
  { 'RecipientNotAllowed' : { 'recipient' : Account } } |
  { 'FeeTierNotFound' : { 'fee' : number } } |
  { 'TokenNotApproved' : { 'token' : Principal } } |
  { 'InternalError' : { 'message' : string } } |
  { 'TooManyStuckTransfers' : { 'max' : number, 'token' : Principal } } |
  { 'AmountTooLarge' : null } |
  { 'AnonymousCaller' : null } |
  { 'PoolAlreadyInitialized' : { 'pool_id' : number } };
/**
 * Tokens added to a DEX balance.
 */
export interface Credit {
  'token' : Principal,
  'balance_after' : bigint,
  'account' : Account,
  'amount' : bigint,
}
/**
 * Where tokens went.
 */
export type Delivery = { 'DexBalance' : Credit } |
  { 'Wallet' : Withdrawal };
/**
 * Tokens handed over at the end of an operation.
 */
export type DeliveryRecord = { 'DexBalance' : BalanceView } |
  {
    /**
     * `to` receives `amount`; the books paid `amount + fee`.
     */
    'Wallet' : {
      'to' : Account,
      'fee' : bigint,
      'token' : Principal,
      'amount' : bigint,
      'transfer' : bigint,
    }
  };
export interface DepositArgs {
  'token' : Principal,
  'subaccount' : [] | [Uint8Array | number[]],
  'amount' : bigint,
}
/**
 * A wallet deposit that landed: its token and the ledger block that holds it.
 */
export interface DepositBlock { 'token' : Principal, 'block_index' : bigint }
export type DepositError = {
    /**
     * The ledger could not be called (stopped, missing, out of cycles); nothing moved.
     */
    'LedgerCallFailed' : { 'message' : string }
  } |
  {
    /**
     * The ledger refused, with its own error; nothing moved. After BadFee the DEX holds the
     * fee the ledger named, so a new deposit names it.
     */
    'DepositFailed' : TransferFromError
  } |
  {
    /**
     * Nothing moved.
     */
    'Rejected' : CommonError
  } |
  {
    /**
     * Your deposit landed at `block_index`, or may land when `block_index` is null (the
     * ledger's answer was lost), but the DEX could not save it; the settle timer credits it
     * when it settles it.
     */
    'DepositNotSaved' : {
      'token' : Principal,
      'block_index' : [] | [bigint],
      'message' : string,
    }
  } |
  {
    /**
     * The ledger's answer was lost. If the deposit went through, your DEX balance is
     * credited when it settles.
     */
    'DepositPending' : { 'transfer_id' : bigint }
  };
export interface DepositOk {
  'block_index' : bigint,
  'credit' : Credit,
  'event_id' : bigint,
}
/**
 * A deposit the ledger executed at `block_index`, sent with `memo`.
 */
export interface DepositReceiptRecord {
  'token' : Principal,
  'block_index' : bigint,
  'from' : Account,
  'memo' : Uint8Array | number[],
  'amount' : bigint,
}
/**
 * Where the output of a call goes. A missing account means the caller's own account.
 */
export type Destination = { 'DexBalance' : { 'account' : [] | [Account] } } |
  { 'Wallet' : { 'account' : [] | [Account] } };
export type DisplayMessageType = { 'GenericDisplay' : null } |
  { 'FieldsDisplay' : null };
export interface ErrorInfo { 'description' : string }
/**
 * What an event did. It mirrors the stored kind field by field, with token ids shown as
 * ledger principals, pool ids as pool keys, and amounts as `nat`.
 */
export type EventKindView = {
    'TransferResolved' : {
      'block_index' : [] | [bigint],
      'version' : BuildVersion,
      'executed' : boolean,
      'transfer' : bigint,
    }
  } |
  { 'FeeTierAdded' : FeeTier } |
  {
    'PoolCreated' : {
      'sqrt_price_x96' : bigint,
      'pool' : PoolKey,
      'tick' : number,
      'pool_id' : number,
      'tick_spacing' : number,
    }
  } |
  { 'PauseChanged' : { 'by' : PauseBy, 'paused' : PauseState } } |
  {
    'TokenApproved' : {
      'fee' : bigint,
      'decimals' : number,
      'ledger_module_hash' : [] | [Uint8Array | number[]],
      'minting_account' : [] | [Account],
      'ledger_controllers' : Array<Principal>,
      'ledger' : Principal,
      'ledger_kind' : LedgerKind,
      'symbol' : string,
    }
  } |
  {
    /**
     * Boxed, as the largest record; candid sees the record itself.
     */
    'Swapped' : SwappedRecord
  } |
  { 'TransferStuck' : { 'transfer' : bigint } } |
  {
    'TransferRetried' : {
      'created_at_time' : bigint,
      'transfer' : bigint,
      'reason' : RetryReasonRecord,
    }
  } |
  { 'Upgraded' : { 'version' : BuildVersion, 'commit_hash' : string } } |
  {
    /**
     * `amount + fee` left the balance of `from`; `to` receives `amount`.
     */
    'WithdrawStarted' : {
      'to' : Account,
      'fee' : bigint,
      'token' : Principal,
      'from' : Account,
      'amount' : bigint,
      'transfer' : bigint,
    }
  } |
  { 'FeesCollected' : FeesCollectedRecord } |
  {
    'TransferSettled' : {
      'block_index' : bigint,
      'duplicate' : boolean,
      'transfer' : bigint,
    }
  } |
  {
    /**
     * The ledger's answer was lost; the settle timer checks until it knows.
     */
    'TransferPending' : {
      'attempt' : number,
      'transfer' : bigint,
      'reply' : LedgerReplyRecord,
    }
  } |
  { 'GuardiansChanged' : { 'guardians' : Array<Principal> } } |
  { 'ProtocolFeeSet' : { 'divisor' : number } } |
  {
    'TokenFeeUpdated' : {
      'by' : TokenFeeBy,
      'new_fee' : bigint,
      'old_fee' : bigint,
      'token' : Principal,
    }
  } |
  {
    /**
     * `to` receives `amount`; the token's protocol fees paid `amount + fee`.
     */
    'ProtocolFeesCollected' : {
      'to' : Account,
      'fee' : bigint,
      'token' : Principal,
      'amount' : bigint,
      'transfer' : bigint,
    }
  } |
  {
    'TokenPauseChanged' : {
      'by' : TokenPauseBy,
      'token' : Principal,
      'paused' : boolean,
    }
  } |
  { 'LiquidityRemoved' : LiquidityRemovedRecord } |
  {
    /**
     * A `deposit` call landed at ledger block `block_index`.
     */
    'Deposited' : DepositReceiptRecord
  } |
  {
    /**
     * A deposit whose ledger answer (`reply`) was lost, kept as the journal record
     * `transfer` until it settles.
     */
    'DepositStarted' : {
      'token' : Principal,
      'from' : Account,
      'memo' : Uint8Array | number[],
      'created_at_time' : bigint,
      'amount' : bigint,
      'transfer' : bigint,
      'reply' : LedgerReplyRecord,
      'purpose' : TransferPurpose,
    }
  } |
  { 'TransferFailed' : { 'cause' : FailCauseRecord, 'transfer' : bigint } } |
  { 'LimitsSet' : { 'limits' : Limits } } |
  {
    /**
     * Deposited tokens went back because the call they paid for (`purpose`) could not use
     * them; an amount at or below the ledger fee stays in the DEX balance. `deposits` are the
     * call's deposits that landed and are credited by this event.
     */
    'DepositRefunded' : {
      'deposits' : Array<DepositReceiptRecord>,
      'purpose' : TransferPurpose,
      'refunds' : Array<DeliveryRecord>,
      'reason' : RefundReasonRecord,
    }
  } |
  { 'Installed' : { 'config' : ConfigRecord } } |
  { 'LiquidityAdded' : LiquidityAddedRecord };
/**
 * One event. `kind` is `None` when this version cannot decode it: a kind added by a later
 * version, or a damaged one.
 */
export interface EventView {
  'id' : bigint,
  'kind' : [] | [EventKindView],
  /**
   * Nanoseconds since the Unix epoch.
   */
  'time' : bigint,
  'caller' : Principal,
}
/**
 * Exactly `amount_in` enters the route; the recipient must get at least
 * `amount_out_minimum` where it was asked to go.
 */
export interface ExactInputParams {
  'token_in' : Principal,
  'path' : Array<PathKey>,
  'amount_out_minimum' : bigint,
  'amount_in' : bigint,
}
/**
 * The recipient gets exactly `amount_out`; the route may take at most `amount_in_maximum`.
 */
export interface ExactOutputParams {
  'amount_in_maximum' : bigint,
  'path' : Array<PathKey>,
  'amount_out' : bigint,
  'token_out' : Principal,
}
/**
 * Why a transfer failed for sure.
 */
export type FailCauseRecord = { 'Reply' : LedgerReplyRecord } |
  {
    /**
     * The ledger refused a withdrawal's fee. It is never sent again with another fee;
     * `new_fee` is the fee read back from the ledger, `None` when it could not be read.
     */
    'FeeChanged' : { 'new_fee' : [] | [bigint], 'old_fee' : bigint }
  };
/**
 * A fee tier pools can be created on.
 */
export interface FeeTier {
  /**
   * Pips: millionths of the amount.
   */
  'fee' : number,
  'tick_spacing' : number,
}
export interface FeesCollectedRecord {
  'deliveries' : Array<DeliveryRecord>,
  'owner' : Account,
  'pool' : PoolKey,
  'tick_lower' : number,
  'tick_upper' : number,
  'position' : bigint,
  'fees0' : bigint,
  'fees1' : bigint,
}
export interface FieldsDisplay {
  'fields' : Array<[string, Value]>,
  'intent' : string,
}
export interface GetBalancesArgs {
  'owner' : Principal,
  'start_after' : [] | [BalanceCursor],
  'limit' : [] | [number],
}
/**
 * Stored events exactly as the log holds them, with the certified hash of the last event.
 */
export interface GetEventBytesResult {
  /**
   * The IC certificate over `tip_hash`, in query calls.
   */
  'certificate' : [] | [Uint8Array | number[]],
  'start' : bigint,
  'log_length' : bigint,
  'blocks' : Array<Uint8Array | number[]>,
  /**
   * SHA-256 of the last event's stored bytes; zeros for an empty log.
   */
  'tip_hash' : Uint8Array | number[],
}
/**
 * A page of the event log: `length` events from `start`.
 */
export interface GetEventsArgs {
  'start' : bigint,
  /**
   * At most `max_events_per_page`; a page also stops at about 1.5 MB.
   */
  'length' : number,
}
export interface GetEventsResult {
  'events' : Array<EventView>,
  'log_length' : bigint,
}
export interface GetPoolsArgs {
  'start_after' : [] | [number],
  'limit' : [] | [number],
}
export interface GetPositionsArgs {
  'owner' : Account,
  'start_after' : [] | [bigint],
  'limit' : [] | [number],
}
export interface GetTicksArgs {
  'pool' : PoolKey,
  'start_after' : [] | [number],
  'limit' : [] | [number],
}
export interface GetTokensArgs {
  'start_after' : [] | [Principal],
  'limit' : [] | [number],
}
export interface GetTransfersArgs {
  'owner' : [] | [Principal],
  'start_after' : [] | [bigint],
  'limit' : [] | [number],
}
export type GuardianError = { 'EmptyRequest' : null } |
  { 'TokenNotApproved' : { 'token' : Principal } } |
  { 'NotGuardian' : null };
/**
 * One hop of a swap as it ran.
 */
export interface HopRecord {
  'sqrt_price_after' : bigint,
  /**
   * The initialized ticks the hop crossed, as Uniswap's QuoterV2 counts them.
   */
  'initialized_ticks_crossed' : number,
  'tick_after' : number,
  'pool' : PoolKey,
  'zero_for_one' : boolean,
  'amount_out' : bigint,
  'steps' : number,
  'liquidity_after' : bigint,
  'amount_in' : bigint,
  'protocol_fee' : bigint,
  'lp_fee' : bigint,
}
/**
 * What one hop did.
 */
export interface HopResult {
  /**
   * The initialized ticks the hop crossed, as Uniswap's QuoterV2 counts them
   * (`initializedTicksCrossedList`).
   */
  'initialized_ticks_crossed' : number,
  'token_in' : Principal,
  'tick_after' : number,
  'sqrt_price_x96_after' : bigint,
  'pool' : PoolKey,
  'amount_out' : bigint,
  /**
   * Swap loop passes.
   */
  'steps' : number,
  'liquidity_after' : bigint,
  /**
   * Including the fees.
   */
  'amount_in' : bigint,
  'token_out' : Principal,
  'protocol_fee' : bigint,
  'lp_fee' : bigint,
}
export type Icrc21Error = {
    'GenericError' : { 'description' : string, 'error_code' : bigint }
  } |
  { 'InsufficientPayment' : ErrorInfo } |
  { 'UnsupportedCanisterCall' : ErrorInfo } |
  { 'ConsentMessageUnavailable' : ErrorInfo };
/**
 * The argument of the first install.
 */
export interface InitArgs {
  /**
   * At least one.
   */
  'fee_tiers' : Array<FeeTier>,
  /**
   * Only lets `sns_governance` differ from ORIGYN's governance canister. It changes
   * nothing else.
   */
  'test_mode' : boolean,
  /**
   * Zero to three keys that can pause.
   */
  'guardians' : Array<Principal>,
  'version' : BuildVersion,
  /**
   * The only caller of the governance methods.
   */
  'sns_governance' : Principal,
  'commit_hash' : string,
  /**
   * `None` installs the default limits.
   */
  'limits' : [] | [Limits],
}
/**
 * A ledger's own refusal.
 */
export type LedgerErrorRecord = {
    'GenericError' : { 'message' : string, 'error_code' : bigint }
  } |
  { 'TemporarilyUnavailable' : null } |
  { 'InsufficientAllowance' : { 'allowance' : bigint } } |
  { 'BadBurn' : { 'min_burn_amount' : bigint } } |
  { 'Duplicate' : { 'duplicate_of' : bigint } } |
  { 'BadFee' : { 'expected_fee' : bigint } } |
  { 'CreatedInFuture' : { 'ledger_time' : bigint } } |
  { 'TooOld' : null } |
  { 'InsufficientFunds' : { 'balance' : bigint } };
/**
 * Which ledger code a token runs, as the approval proposal states it.
 */
export type LedgerKind = {
    /**
     * DFINITY's ICRC or ICP ledger code: a transfer whose reply was lost is sent again.
     */
    'Dfinity' : null
  } |
  {
    /**
     * Any other ICRC-2 ledger: a transfer whose reply was lost waits for an SNS upgrade.
     */
    'Other' : null
  };
/**
 * One ledger call's result, as the DEX classified it.
 */
export type LedgerReplyRecord = {
    /**
     * Rejected before the ledger's logic ran: this attempt did not execute.
     */
    'Rejected' : { 'message' : string }
  } |
  { 'Executed' : { 'block_index' : bigint } } |
  {
    /**
     * No definite answer.
     */
    'Unknown' : { 'message' : string }
  } |
  { 'Refused' : LedgerErrorRecord };
/**
 * Caps on the work one call may do. The SNS changes them within ceilings fixed in code.
 */
export interface Limits {
  /**
   * Routes in one `quote_many` call.
   */
  'max_quote_routes' : number,
  'ledger_call_timeout_seconds' : number,
  'settle_batch' : number,
  /**
   * Swap loop passes shared by one `quote_many` call.
   */
  'max_quote_steps' : number,
  'max_page_size' : number,
  'max_in_flight_total' : number,
  'max_events_per_page' : number,
  /**
   * Swap loop passes for one swap call, all hops together.
   */
  'max_swap_steps' : number,
  /**
   * Open journal records of one token before new transfers of it are refused.
   */
  'max_open_transfers_per_token' : number,
  'max_in_flight_per_caller' : number,
  'settle_interval_seconds' : number,
}
/**
 * A change of limits: each field that is set replaces the current value.
 */
export interface LimitsUpdate {
  'max_quote_routes' : [] | [number],
  'ledger_call_timeout_seconds' : [] | [number],
  'settle_batch' : [] | [number],
  'max_quote_steps' : [] | [number],
  'max_page_size' : [] | [number],
  'max_in_flight_total' : [] | [number],
  'max_events_per_page' : [] | [number],
  'max_swap_steps' : [] | [number],
  'max_open_transfers_per_token' : [] | [number],
  'max_in_flight_per_caller' : [] | [number],
  'settle_interval_seconds' : [] | [number],
}
export interface LiquidityAddedRecord {
  /**
   * With `minimums`, the request the liquidity was computed from.
   */
  'desired' : Minimums,
  'minimums' : Minimums,
  'opened' : boolean,
  'source' : SourceKind,
  'owner' : Account,
  'from' : Account,
  'fees_owed0' : bigint,
  'fees_owed1' : bigint,
  'pool' : PoolKey,
  'amount0' : bigint,
  'amount1' : bigint,
  'tick_lower' : number,
  'liquidity_added' : bigint,
  'liquidity_after' : bigint,
  /**
   * The wallet deposits that paid, credited by this event; none for a DEX balance source.
   */
  'deposits' : Array<DepositReceiptRecord>,
  'tick_upper' : number,
  'position' : bigint,
  'returned' : Array<DeliveryRecord>,
}
/**
 * The amounts an add may use, and the least it must put in (price protection).
 */
export interface LiquidityAmounts {
  'amount1_min' : bigint,
  'amount0_desired' : bigint,
  'amount0_min' : bigint,
  'amount1_desired' : bigint,
}
/**
 * Why a liquidity call cannot run: every `CommonError` case, then its own. Nothing moved.
 */
export type LiquidityFailure = {
    'PositionNotFound' : { 'position_id' : bigint }
  } |
  {
    'InsufficientDexBalance' : {
      'token' : Principal,
      'balance' : bigint,
      'required' : bigint,
    }
  } |
  { 'LiquidityAboveOwned' : { 'owned' : bigint, 'liquidity' : bigint } } |
  { 'TooManyInFlight' : null } |
  { 'Paused' : PauseSwitch } |
  {
    /**
     * These amounts add no liquidity at this price and range.
     */
    'ZeroLiquidity' : null
  } |
  { 'PoolNotInitialized' : { 'pool' : PoolKey } } |
  { 'EventLogNearlyFull' : null } |
  { 'DeadlinePassed' : { 'now' : bigint, 'deadline' : bigint } } |
  { 'TokenBusy' : { 'token' : Principal } } |
  {
    /**
     * collect_fees: the position owes no fee, so the call moves nothing and is refused.
     */
    'NothingToCollect' : { 'position_id' : bigint }
  } |
  { 'TickLiquidityOverflow' : { 'tick' : number } } |
  { 'InvalidSubaccount' : null } |
  { 'TokenPaused' : { 'token' : Principal } } |
  {
    /**
     * The amounts paid fall below the minimums.
     */
    'PriceSlippageCheck' : {
      'amount1_min' : bigint,
      'amount0_min' : bigint,
      'amount0' : bigint,
      'amount1' : bigint,
    }
  } |
  { 'AmountZero' : null } |
  { 'TickMisaligned' : { 'tick' : number, 'tick_spacing' : number } } |
  { 'TicksMisordered' : { 'tick_lower' : number, 'tick_upper' : number } } |
  { 'LedgerDown' : { 'token' : Principal } } |
  { 'RecipientNotAllowed' : { 'recipient' : Account } } |
  { 'TickLowerOutOfBounds' : { 'tick_lower' : number } } |
  { 'NotOwner' : { 'owner' : Account, 'position_id' : bigint } } |
  {
    /**
     * The reserve check, which should never fire.
     */
    'NotEnoughLiquidity' : { 'pool' : PoolKey }
  } |
  { 'TokenNotApproved' : { 'token' : Principal } } |
  { 'TickUpperOutOfBounds' : { 'tick_upper' : number } } |
  { 'InternalError' : { 'message' : string } } |
  { 'TooManyStuckTransfers' : { 'max' : number, 'token' : Principal } } |
  { 'AmountTooLarge' : null } |
  { 'AnonymousCaller' : null };
export interface LiquidityRemovedRecord {
  'closed' : boolean,
  'minimums' : Minimums,
  'deliveries' : Array<DeliveryRecord>,
  'owner' : Account,
  'pool' : PoolKey,
  'amount0' : bigint,
  'amount1' : bigint,
  'tick_lower' : number,
  'liquidity_after' : bigint,
  'tick_upper' : number,
  'position' : bigint,
  'liquidity_removed' : bigint,
  'fees0' : bigint,
  'fees1' : bigint,
}
/**
 * The smallest principal amounts the caller accepted.
 */
export interface Minimums { 'amount0' : bigint, 'amount1' : bigint }
export interface OpenPositionArgs {
  /**
   * The new position's owner is `(caller, that subaccount)`.
   */
  'from' : Source,
  'pool' : PoolKey,
  /**
   * Nanoseconds since the Unix epoch.
   */
  'deadline' : [] | [bigint],
  'amounts' : LiquidityAmounts,
  'tick_lower' : number,
  'tick_upper' : number,
}
/**
 * Where an open transfer stands. Times are nanoseconds since the Unix epoch.
 */
export type OpenTransferStatus = {
    /**
     * Only an SNS upgrade can settle it.
     */
    'Stuck' : { 'since' : bigint }
  } |
  { 'InFlight' : { 'since' : bigint } } |
  {
    /**
     * The ledger's answer was lost; the DEX keeps checking.
     */
    'Pending' : { 'since' : bigint }
  };
/**
 * One hop of a route. In an exact input route the token is the hop's output; in an exact
 * output route it is the hop's input. Both paths are in swap order.
 */
export interface PathKey {
  /**
   * Pips.
   */
  'fee' : number,
  'intermediary_token' : Principal,
}
/**
 * Who changed the pause switches.
 */
export type PauseBy = { 'Sns' : null } |
  {
    /**
     * The event's caller is the guardian key.
     */
    'Guardian' : null
  };
/**
 * The five pause switches; `true` means paused.
 */
export interface PauseState {
  'add_liquidity' : boolean,
  'remove_liquidity' : boolean,
  'swaps' : boolean,
  'withdrawals' : boolean,
  'deposits' : boolean,
}
/**
 * One of the five pause switches.
 */
export type PauseSwitch = {
    /**
     * Also covers `create_pool`.
     */
    'AddLiquidity' : null
  } |
  { 'Swaps' : null } |
  {
    /**
     * Every withdrawal, including wallet deliveries, refunds and protocol fee collection.
     */
    'Withdrawals' : null
  } |
  {
    /**
     * Every deposit, including those of swaps and liquidity calls paid from a wallet.
     */
    'Deposits' : null
  } |
  {
    /**
     * Also covers `collect_fees`.
     */
    'RemoveLiquidity' : null
  };
/**
 * What a guardian key can pause.
 */
export type PauseTarget = { 'Token' : Principal } |
  { 'Switch' : PauseSwitch };
/**
 * The identity of a pool. `token0` must sort before `token1` (principal order); the canister
 * refuses unsorted keys instead of sorting them, because amount0 and amount1 would swap
 * meaning.
 */
export interface PoolKey {
  /**
   * Pips: millionths of the amount (3000 is 0.3%).
   */
  'fee' : number,
  'token0' : Principal,
  'token1' : Principal,
}
/**
 * One pool as it is now.
 */
export interface PoolView {
  'fee_growth_global0_x128' : bigint,
  /**
   * Square root of the price (token1 per token0), Q64.96.
   */
  'sqrt_price_x96' : bigint,
  'pool' : PoolKey,
  'tick' : number,
  /**
   * Active liquidity.
   */
  'liquidity' : bigint,
  /**
   * Tokens the pool holds for its liquidity providers.
   */
  'reserve0' : bigint,
  'reserve1' : bigint,
  'fee_growth_global1_x128' : bigint,
  'pool_id' : number,
  /**
   * The event that created the pool.
   */
  'created_event' : bigint,
  'max_liquidity_per_tick' : bigint,
  'tick_spacing' : number,
}
/**
 * One position as it is now.
 */
export interface PositionView {
  'fee_growth_inside0_last_x128' : bigint,
  'owner' : Account,
  'pool' : PoolKey,
  'liquidity' : bigint,
  /**
   * What the liquidity is worth at the current price.
   */
  'amount0' : bigint,
  'amount1' : bigint,
  'fee_growth_inside1_last_x128' : bigint,
  'tick_lower' : number,
  /**
   * Unclaimed fees, computed now.
   */
  'tokens_owed0' : bigint,
  'tokens_owed1' : bigint,
  'tick_upper' : number,
  'position_id' : bigint,
}
/**
 * A route to price, without wallet fees.
 */
export type QuoteArgs = {
    'ExactOutput' : {
      'path' : Array<PathKey>,
      'amount_out' : bigint,
      'token_out' : Principal,
    }
  } |
  {
    'ExactInput' : {
      'token_in' : Principal,
      'path' : Array<PathKey>,
      'amount_in' : bigint,
    }
  };
/**
 * Path amounts, without ledger fees.
 */
export interface QuoteOk {
  'hops' : Array<HopResult>,
  'amount_out' : bigint,
  'amount_in' : bigint,
}
/**
 * Why deposited tokens went back.
 */
export type RefundReasonRecord = {
    /**
     * The call could not run after its deposits landed.
     */
    'OperationFailed' : { 'error' : string }
  } |
  {
    /**
     * The deposit of the call's other token did not land; `transfer` is its journal
     * record when its answer was lost.
     */
    'OtherDepositFailed' : { 'token' : Principal, 'transfer' : [] | [bigint] }
  } |
  {
    /**
     * The deposit `transfer`, whose answer was lost, landed after its call had ended.
     */
    'LateSettle' : {
      'block_index' : bigint,
      'duplicate' : boolean,
      'transfer' : bigint,
    }
  };
export interface RemoveLiquidityArgs {
  /**
   * A missing account means the position's owner account.
   */
  'to' : Destination,
  'amount1_min' : bigint,
  /**
   * `None` removes all of it; the position then closes.
   */
  'liquidity' : [] | [bigint],
  /**
   * Nanoseconds since the Unix epoch.
   */
  'deadline' : [] | [bigint],
  /**
   * What lands per token, earned fees included; a wallet withdrawal counts after the ledger
   * fee, an amount kept in a DEX balance counts in full.
   */
  'amount0_min' : bigint,
  'position_id' : bigint,
}
export interface RemoveLiquidityOk {
  'closed' : boolean,
  'deliveries' : Array<Delivery>,
  'liquidity' : bigint,
  'amount0' : bigint,
  'amount1' : bigint,
  'event_id' : bigint,
  'liquidity_removed' : bigint,
  'fees0' : bigint,
  'fees1' : bigint,
  'position_id' : bigint,
}
export type Result = { 'Ok' : AddLiquidityOk } |
  { 'Err' : AddLiquidityError };
export type Result_1 = { 'Ok' : CollectFeesOk } |
  { 'Err' : LiquidityFailure };
export type Result_10 = { 'Ok' : WithdrawOk } |
  { 'Err' : WithdrawError };
export type Result_2 = { 'Ok' : PoolView } |
  { 'Err' : CreatePoolError };
export type Result_3 = { 'Ok' : DepositOk } |
  { 'Err' : DepositError };
export type Result_4 = { 'Ok' : PauseState } |
  { 'Err' : GuardianError };
export type Result_5 = { 'Ok' : ConsentInfo } |
  { 'Err' : Icrc21Error };
export type Result_6 = { 'Ok' : QuoteOk } |
  { 'Err' : SwapFailure };
export type Result_7 = { 'Ok' : RemoveLiquidityOk } |
  { 'Err' : LiquidityFailure };
export type Result_8 = { 'Ok' : SwapOk } |
  { 'Err' : SwapError };
export type Result_9 = { 'Ok' : string } |
  { 'Err' : string };
/**
 * Why a transfer was sent once more with a new time.
 */
export type RetryReasonRecord = { 'CreatedInFuture' : null } |
  { 'TooOld' : null };
/**
 * Actions of the safety vote.
 */
export type SafetyAction = {
    /**
     * Zero to three keys.
     */
    'SetGuardians' : { 'guardians' : Array<Principal> }
  } |
  { 'SetTokenPaused' : { 'ledger' : Principal, 'paused' : boolean } } |
  {
    /**
     * Each switch that is set changes; the others stay as they are.
     */
    'SetPaused' : {
      'add_liquidity' : [] | [boolean],
      'remove_liquidity' : [] | [boolean],
      'swaps' : [] | [boolean],
      'withdrawals' : [] | [boolean],
      'deposits' : [] | [boolean],
    }
  };
/**
 * Actions of the normal settings vote.
 */
export type SettingsAction = {
    /**
     * Approves a ledger. Symbol, decimals and fee are the values the ledger must report. The
     * symbol has at most 32 bytes and no control or format character, no line or paragraph
     * separator, and no default ignorable code point such as U+3164 HANGUL FILLER.
     * 
     * `ledger_module_hash` (32 bytes) and `ledger_controllers` (at most 10, in any order) are
     * the code and the controllers voters review: the management canister must report exactly
     * these for the ledger when the proposal is made and again when it executes.
     */
    'ApproveToken' : {
      'fee' : bigint,
      'decimals' : number,
      'ledger_module_hash' : Uint8Array | number[],
      'ledger_controllers' : Array<Principal>,
      'ledger' : Principal,
      'ledger_kind' : LedgerKind,
      'symbol' : string,
    }
  } |
  {
    /**
     * 0 turns the protocol fee off; 4 to 10 takes 1/divisor of every swap fee.
     */
    'SetProtocolFee' : { 'divisor' : number }
  } |
  {
    /**
     * Reads the token's fee from its ledger again and stores it.
     */
    'RefreshTokenFee' : { 'ledger' : Principal }
  } |
  { 'AddFeeTier' : FeeTier } |
  { 'SetLimits' : LimitsUpdate };
/**
 * Where the input of a call comes from. The account is always the caller's own.
 */
export type Source = {
    /**
     * The caller's DEX balance in this subaccount.
     */
    'DexBalance' : { 'subaccount' : [] | [Uint8Array | number[]] }
  } |
  {
    /**
     * Deposited from the caller's wallet in this subaccount; needs an ICRC-2 approval.
     */
    'Wallet' : { 'subaccount' : [] | [Uint8Array | number[]] }
  };
/**
 * Where an operation's input came from; the account is in the event.
 */
export type SourceKind = { 'DexBalance' : null } |
  { 'Wallet' : null };
export interface SupportedStandard { 'url' : string, 'name' : string }
export interface SwapArgs {
  'to' : Destination,
  'from' : Source,
  /**
   * Nanoseconds since the Unix epoch.
   */
  'deadline' : [] | [bigint],
  'route' : SwapRoute,
}
export type SwapError = {
    /**
     * Your deposit arrived but the swap could not run; it was sent back (an amount at or
     * below the ledger fee stays in your DEX balance).
     */
    'Refunded' : { 'error' : SwapFailure, 'refund' : Delivery }
  } |
  {
    /**
     * The ledger could not be called; nothing moved.
     */
    'LedgerCallFailed' : { 'message' : string }
  } |
  {
    /**
     * The ledger refused the deposit from your wallet, with its own error; nothing moved.
     */
    'DepositFailed' : LedgerErrorRecord
  } |
  {
    /**
     * Nothing moved.
     */
    'Rejected' : SwapFailure
  } |
  {
    /**
     * Your deposit landed at `block_index`, or may land when `block_index` is null (the
     * ledger's answer was lost), but the DEX could not save it or its refund; no swap. The
     * settle timer sends it back to your wallet when it settles it.
     */
    'DepositNotSaved' : {
      'token' : Principal,
      'block_index' : [] | [bigint],
      'message' : string,
    }
  } |
  {
    /**
     * The ledger's answer was lost, or the settle timer took the deposit over; no swap. If
     * the deposit went through, it goes back to your wallet when it settles. `error` is why
     * the swap failed when it ran after the deposit landed; null when it never ran.
     */
    'DepositPending' : { 'transfer_id' : bigint, 'error' : [] | [SwapFailure] }
  };
/**
 * Why a swap or a quote cannot run: every `CommonError` case, then the route's and the
 * engine's own. Nothing moved.
 */
export type SwapFailure = {
    'InsufficientDexBalance' : {
      'token' : Principal,
      'balance' : bigint,
      'required' : bigint,
    }
  } |
  {
    /**
     * The route would take more than `amount_in_maximum`.
     */
    'TooMuchRequested' : { 'amount_in_maximum' : bigint, 'amount_in' : bigint }
  } |
  { 'PathTooLong' : { 'len' : bigint, 'max' : number } } |
  { 'TooManyInFlight' : null } |
  { 'Paused' : PauseSwitch } |
  {
    /**
     * To a wallet: nothing would land after the ledger fee.
     */
    'AmountOutBelowFee' : { 'fee' : bigint, 'amount_out' : bigint }
  } |
  { 'PoolNotInitialized' : { 'pool' : PoolKey } } |
  { 'EventLogNearlyFull' : null } |
  { 'DeadlinePassed' : { 'now' : bigint, 'deadline' : bigint } } |
  {
    /**
     * `quote_many` only: the route is past the most routes one call prices.
     */
    'TooManyRoutes' : { 'len' : bigint, 'max' : number }
  } |
  {
    /**
     * The trade crosses too many ticks; try a smaller amount.
     */
    'TooManySteps' : { 'limit' : number }
  } |
  { 'TokenBusy' : { 'token' : Principal } } |
  {
    /**
     * `quote_many` only: the routes before this one used up the steps one call prices
     * (`limit`, the `max_quote_steps` limit). A swap of this route may still run; quote it
     * alone.
     */
    'QuoteStepsUsedUp' : { 'limit' : number }
  } |
  { 'InvalidSubaccount' : null } |
  { 'TokenPaused' : { 'token' : Principal } } |
  { 'RepeatedToken' : { 'token' : Principal } } |
  { 'AmountZero' : null } |
  { 'ZeroOutput' : { 'pool' : PoolKey } } |
  { 'LedgerDown' : { 'token' : Principal } } |
  { 'RecipientNotAllowed' : { 'recipient' : Account } } |
  {
    /**
     * The recipient would get less than `amount_out_minimum`.
     */
    'TooLittleReceived' : {
      'amount_out' : bigint,
      'amount_out_minimum' : bigint,
    }
  } |
  {
    /**
     * Also the reply of the reserve check, which should never fire.
     */
    'NotEnoughLiquidity' : { 'pool' : PoolKey }
  } |
  { 'EmptyPath' : null } |
  { 'FeeTierNotFound' : { 'fee' : number } } |
  { 'TokenNotApproved' : { 'token' : Principal } } |
  { 'InternalError' : { 'message' : string } } |
  { 'TooManyStuckTransfers' : { 'max' : number, 'token' : Principal } } |
  { 'AmountTooLarge' : null } |
  { 'AnonymousCaller' : null };
export type SwapMode = { 'ExactOutput' : null } |
  { 'ExactInput' : null };
export interface SwapOk {
  'hops' : Array<HopResult>,
  /**
   * What lands where you asked.
   */
  'amount_out' : bigint,
  /**
   * Where the output went.
   */
  'delivery' : Delivery,
  /**
   * What entered the route.
   */
  'amount_in' : bigint,
  'event_id' : bigint,
  /**
   * Exact output paid from a wallet: the unused input, sent back.
   */
  'refund' : [] | [Delivery],
}
export type SwapRoute = { 'ExactOutput' : ExactOutputParams } |
  { 'ExactInput' : ExactInputParams };
export interface SwappedRecord {
  'token_in' : Principal,
  'source' : SourceKind,
  'from' : Account,
  'hops' : Array<HopRecord>,
  'mode' : SwapMode,
  'leftover' : [] | [DeliveryRecord],
  /**
   * The wallet deposit that paid, credited by this event; none for a DEX balance source.
   */
  'deposit' : [] | [DepositReceiptRecord],
  /**
   * The minimum out for exact input, the maximum in for exact output.
   */
  'amount_limit' : bigint,
  'amount_out' : bigint,
  'delivery' : DeliveryRecord,
  'amount_in' : bigint,
  'token_out' : Principal,
}
/**
 * One initialized tick of a pool.
 */
export interface TickView {
  'liquidity_gross' : bigint,
  'tick' : number,
  'liquidity_net' : bigint,
  'fee_growth_outside0_x128' : bigint,
  'fee_growth_outside1_x128' : bigint,
}
/**
 * Who stored a token's new fee.
 */
export type TokenFeeBy = {
    /**
     * The DEX: after a withdrawal of the token was refused with BadFee it reads the fee from
     * the ledger again; after a deposit was refused with BadFee it stores the fee the ledger
     * named.
     */
    'Dex' : null
  } |
  {
    /**
     * An SNS proposal: RefreshTokenFee, or the unpause of the token.
     */
    'Sns' : null
  };
/**
 * Who paused or resumed a token.
 */
export type TokenPauseBy = {
    /**
     * The DEX itself, because this withdrawal of the token was refused for lack of funds.
     */
    'Dex' : { 'transfer' : bigint }
  } |
  { 'Sns' : null } |
  {
    /**
     * The event's caller is the guardian key.
     */
    'Guardian' : null
  };
/**
 * One approved token.
 */
export interface TokenView {
  /**
   * The ledger fee on top of every withdrawal, as last read from the ledger.
   */
  'fee' : bigint,
  'decimals' : number,
  /**
   * As read at approval.
   */
  'ledger_module_hash' : [] | [Uint8Array | number[]],
  'minting_account' : [] | [Account],
  'approved_event' : bigint,
  /**
   * Who paused the token, while it is paused: a vote, a guardian key or the DEX itself.
   */
  'paused_by' : [] | [TokenPauseBy],
  /**
   * Protocol fees of this token held for the SNS.
   */
  'protocol_fees' : bigint,
  /**
   * As read at approval.
   */
  'ledger_controllers' : Array<Principal>,
  'ledger' : Principal,
  'ledger_kind' : LedgerKind,
  'symbol' : string,
  'paused' : boolean,
}
/**
 * Errors defined for the
 * [ICRC-1 `transfer`](https://github.com/dfinity/ICRC-1/blob/main/standards/ICRC-1/README.md#icrc1_transfer-)
 * endpoint.
 */
export type TransferError = {
    'GenericError' : { 'message' : string, 'error_code' : bigint }
  } |
  { 'TemporarilyUnavailable' : null } |
  { 'BadBurn' : { 'min_burn_amount' : bigint } } |
  { 'Duplicate' : { 'duplicate_of' : bigint } } |
  { 'BadFee' : { 'expected_fee' : bigint } } |
  { 'CreatedInFuture' : { 'ledger_time' : bigint } } |
  { 'TooOld' : null } |
  { 'InsufficientFunds' : { 'balance' : bigint } };
/**
 * The error return type for the
 * [ICRC-2 `transfer_from`](https://github.com/dfinity/ICRC-1/blob/main/standards/ICRC-2/README.md#icrc2_transfer_from)
 * endpoint.
 */
export type TransferFromError = {
    'GenericError' : { 'message' : string, 'error_code' : bigint }
  } |
  { 'TemporarilyUnavailable' : null } |
  { 'InsufficientAllowance' : { 'allowance' : bigint } } |
  { 'BadBurn' : { 'min_burn_amount' : bigint } } |
  { 'Duplicate' : { 'duplicate_of' : bigint } } |
  { 'BadFee' : { 'expected_fee' : bigint } } |
  { 'CreatedInFuture' : { 'ledger_time' : bigint } } |
  { 'TooOld' : null } |
  { 'InsufficientFunds' : { 'balance' : bigint } };
/**
 * The direction of an open transfer.
 */
export type TransferKind = {
    /**
     * From this wallet account into the DEX.
     */
    'Deposit' : { 'from' : Account }
  } |
  {
    /**
     * From the DEX to this wallet account.
     */
    'Withdrawal' : { 'to' : Account }
  };
/**
 * Whose books take the result of an open transfer.
 */
export type TransferOwner = { 'Account' : Account } |
  {
    /**
     * The protocol fees of the token.
     */
    'Protocol' : null
  };
/**
 * The call a transfer belongs to.
 */
export type TransferPurpose = { 'Withdraw' : null } |
  { 'AddLiquidity' : null } |
  { 'CollectFees' : null } |
  { 'Deposit' : null } |
  {
    /**
     * Deposited tokens going back to the wallet they came from.
     */
    'Refund' : null
  } |
  { 'Swap' : null } |
  { 'ProtocolFees' : null } |
  { 'RemoveLiquidity' : null };
/**
 * Whether the ledger executed a Stuck transfer.
 */
export interface TransferResolution {
  /**
   * Required when `executed`.
   */
  'block_index' : [] | [bigint],
  'transfer_id' : bigint,
  'executed' : boolean,
}
/**
 * An open ledger transfer of the DEX's journal.
 */
export interface TransferView {
  'id' : bigint,
  /**
   * The fee the ledger call names. Withdrawals: the ledger fee on top of `amount`. Deposits:
   * the token's fee when the first call went out, named again by every resend. The wallet
   * pays a deposit's fee.
   */
  'fee' : [] | [bigint],
  'last_error' : [] | [string],
  'status' : OpenTransferStatus,
  'token' : Principal,
  'owner' : TransferOwner,
  'kind' : TransferKind,
  'memo' : Uint8Array | number[],
  'attempts' : number,
  /**
   * The event of the commit that wrote it: the operation it belongs to.
   */
  'event_id' : bigint,
  'created_at_time' : bigint,
  /**
   * What lands.
   */
  'amount' : bigint,
  'purpose' : TransferPurpose,
}
/**
 * Actions of the treasury vote.
 */
export type TreasuryAction = {
    /**
     * `amount` lands at `to`; the token's protocol fees pay `amount` plus the ledger fee. A
     * missing amount takes all of the token's protocol fees, so what lands is that less the fee.
     */
    'CollectProtocolFees' : {
      'to' : Account,
      'token' : Principal,
      'amount' : [] | [bigint],
    }
  };
/**
 * The argument of every upgrade.
 */
export interface UpgradeArgs {
  /**
   * The outcome of Stuck transfers, as voters checked them on the ledger. At most 97.
   */
  'resolve_transfers' : [] | [Array<TransferResolution>],
  'version' : BuildVersion,
  'commit_hash' : string,
}
export type Value = { 'Text' : { 'content' : string } } |
  {
    'TokenAmount' : {
      'decimals' : number,
      'amount' : bigint,
      'symbol' : string,
    }
  } |
  { 'TimestampSeconds' : { 'amount' : bigint } } |
  { 'DurationSeconds' : { 'amount' : bigint } };
export interface WithdrawArgs {
  'to' : [] | [Account],
  'token' : Principal,
  'subaccount' : [] | [Uint8Array | number[]],
  'amount' : bigint,
}
export type WithdrawError = {
    /**
     * The DEX balance must cover `required`, which is `amount + fee`; nothing moved. To
     * withdraw everything, send `balance - fee`.
     */
    'InsufficientDexBalance' : {
      'token' : Principal,
      'balance' : bigint,
      'required' : bigint,
    }
  } |
  {
    /**
     * The ledger refused, with its own error; the balance is unchanged.
     */
    'WithdrawFailed' : TransferError
  } |
  {
    /**
     * The ledger could not be called; the balance is unchanged.
     */
    'LedgerCallFailed' : { 'message' : string }
  } |
  {
    /**
     * Nothing moved.
     */
    'Rejected' : CommonError
  } |
  {
    /**
     * Nothing sent and the balance is unchanged: the ledger fee changed. Retry with the new
     * fee; `new_fee` is `None` when the DEX could not read it.
     */
    'FeeChanged' : { 'new_fee' : [] | [bigint], 'old_fee' : bigint }
  };
/**
 * A Pending withdrawal is still an `Ok`: the DEX has committed to send it.
 */
export interface WithdrawOk {
  'balance_after' : bigint,
  'withdrawal' : Withdrawal,
  'event_id' : bigint,
}
/**
 * Tokens sent from the DEX to a wallet.
 */
export interface Withdrawal {
  'to' : Account,
  /**
   * The ledger fee, on top of `amount`.
   */
  'fee' : bigint,
  'status' : WithdrawalStatus,
  'token' : Principal,
  'transfer_id' : bigint,
  /**
   * What lands in the wallet.
   */
  'amount' : bigint,
}
/**
 * Where a withdrawal stands when the call replies.
 */
export type WithdrawalStatus = {
    /**
     * Not sent: the ledger's own error. The tokens are in your DEX balance.
     */
    'Failed' : TransferError
  } |
  {
    /**
     * Not sent: the ledger could not be called. The tokens are in your DEX balance.
     */
    'LedgerCallFailed' : { 'message' : string }
  } |
  { 'Completed' : { 'block_index' : bigint } } |
  {
    /**
     * Not sent: the ledger fee changed, and the tokens are in your DEX balance. `new_fee` is
     * `None` when the DEX could not read it.
     */
    'FeeChanged' : { 'new_fee' : [] | [bigint], 'old_fee' : bigint }
  } |
  {
    /**
     * The ledger's answer was lost; the DEX checks until it knows.
     */
    'Pending' : null
  };
export interface _SERVICE {
  /**
   * Adds liquidity to a position of the caller's principal; its earned fees stay on it.
   */
  'add_liquidity' : ActorMethod<[AddLiquidityArgs], Result>,
  /**
   * Delivers every fee a position earned.
   */
  'collect_fees' : ActorMethod<[CollectFeesArgs], Result_1>,
  /**
   * Creates a pool between two approved tokens at a starting price.
   */
  'create_pool' : ActorMethod<[CreatePoolArgs], Result_2>,
  /**
   * Your wallet pays `amount` plus the ledger fee; your DEX balance gets exactly `amount`.
   */
  'deposit' : ActorMethod<[DepositArgs], Result_3>,
  'get_balances' : ActorMethod<[GetBalancesArgs], Array<BalanceView>>,
  'get_config' : ActorMethod<[], ConfigView>,
  'get_event_bytes' : ActorMethod<[GetEventsArgs], GetEventBytesResult>,
  'get_events' : ActorMethod<[GetEventsArgs], GetEventsResult>,
  /**
   * The pool with this key.
   */
  'get_pool' : ActorMethod<[PoolKey], [] | [PoolView]>,
  /**
   * Pools in id order.
   */
  'get_pools' : ActorMethod<[GetPoolsArgs], Array<PoolView>>,
  /**
   * One position by its number, with its unclaimed fees and value computed now.
   */
  'get_position' : ActorMethod<[bigint], [] | [PositionView]>,
  /**
   * The positions of one account, in opening order.
   */
  'get_positions' : ActorMethod<[GetPositionsArgs], Array<PositionView>>,
  'get_ticks' : ActorMethod<[GetTicksArgs], Array<TickView>>,
  'get_tokens' : ActorMethod<[GetTokensArgs], Array<TokenView>>,
  'get_transfer' : ActorMethod<[bigint], [] | [TransferView]>,
  'get_transfers' : ActorMethod<[GetTransfersArgs], Array<TransferView>>,
  /**
   * A guardian key pauses switches or tokens. It can never unpause or do anything else.
   */
  'guardian_pause' : ActorMethod<[Array<PauseTarget>], Result_4>,
  'icrc10_supported_standards' : ActorMethod<[], Array<SupportedStandard>>,
  /**
   * ICRC-21: the text a wallet shows before the user signs a call to the DEX. Any caller may
   * ask, the anonymous principal included; asking changes nothing.
   */
  'icrc21_canister_call_consent_message' : ActorMethod<
    [ConsentMessageRequest],
    Result_5
  >,
  /**
   * Opens a new position; it gets the next number, never used before.
   */
  'open_position' : ActorMethod<[OpenPositionArgs], Result>,
  /**
   * What a swap of one route would take and give, without ledger fees.
   */
  'quote' : ActorMethod<[QuoteArgs], Result_6>,
  /**
   * `quote` for several routes at once, one answer per route.
   */
  'quote_many' : ActorMethod<[Array<QuoteArgs>], Array<Result_6>>,
  /**
   * Removes liquidity from a position and delivers each token with its earned fees.
   */
  'remove_liquidity' : ActorMethod<[RemoveLiquidityArgs], Result_7>,
  /**
   * SNS governance only: runs an adopted safety proposal. A refused check rejects the call
   * before anything is written, so the proposal shows as failed.
   */
  'safety_actions' : ActorMethod<[Array<SafetyAction>], undefined>,
  /**
   * SNS governance only: runs an adopted settings proposal. A refused check rejects the call
   * before anything is written, so the proposal shows as failed.
   */
  'settings_actions' : ActorMethod<[Array<SettingsAction>], undefined>,
  /**
   * Swaps along a route of one to four pools. What you set is what lands: a wallet receives
   * at least the minimum after the ledger fee.
   */
  'swap' : ActorMethod<[SwapArgs], Result_8>,
  /**
   * SNS governance only: runs an adopted treasury proposal. A refused check rejects the call
   * before anything is written, so the proposal shows as failed. Once committed, the
   * withdrawals are sent; one the ledger refuses goes back into the protocol fees.
   */
  'treasury_actions' : ActorMethod<[Array<TreasuryAction>], undefined>,
  /**
   * SNS governance only: checks a safety proposal and returns the text voters read.
   */
  'validate_safety_actions' : ActorMethod<[Array<SafetyAction>], Result_9>,
  /**
   * SNS governance only: checks a settings proposal and returns the text voters read.
   */
  'validate_settings_actions' : ActorMethod<[Array<SettingsAction>], Result_9>,
  /**
   * SNS governance only: checks a treasury proposal and returns the text voters read.
   */
  'validate_treasury_actions' : ActorMethod<[Array<TreasuryAction>], Result_9>,
  /**
   * The recipient receives exactly `amount`; your DEX balance pays `amount` plus the ledger fee.
   */
  'withdraw' : ActorMethod<[WithdrawArgs], Result_10>,
}
export declare const idlFactory: IDL.InterfaceFactory;
export declare const init: (args: { IDL: typeof IDL }) => IDL.Type[];
