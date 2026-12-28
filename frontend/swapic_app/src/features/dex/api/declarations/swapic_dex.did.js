export const idlFactory = ({ IDL }) => {
  const TransferResolution = IDL.Record({
    'block_index' : IDL.Opt(IDL.Nat),
    'transfer_id' : IDL.Nat64,
    'executed' : IDL.Bool,
  });
  const BuildVersion = IDL.Record({
    'major' : IDL.Nat32,
    'minor' : IDL.Nat32,
    'patch' : IDL.Nat32,
  });
  const UpgradeArgs = IDL.Record({
    'resolve_transfers' : IDL.Opt(IDL.Vec(TransferResolution)),
    'version' : BuildVersion,
    'commit_hash' : IDL.Text,
  });
  const FeeTier = IDL.Record({ 'fee' : IDL.Nat32, 'tick_spacing' : IDL.Int32 });
  const Limits = IDL.Record({
    'max_quote_routes' : IDL.Nat32,
    'ledger_call_timeout_seconds' : IDL.Nat32,
    'settle_batch' : IDL.Nat32,
    'max_quote_steps' : IDL.Nat32,
    'max_page_size' : IDL.Nat32,
    'max_in_flight_total' : IDL.Nat32,
    'max_events_per_page' : IDL.Nat32,
    'max_swap_steps' : IDL.Nat32,
    'max_open_transfers_per_token' : IDL.Nat32,
    'max_in_flight_per_caller' : IDL.Nat32,
    'settle_interval_seconds' : IDL.Nat32,
  });
  const InitArgs = IDL.Record({
    'fee_tiers' : IDL.Vec(FeeTier),
    'test_mode' : IDL.Bool,
    'guardians' : IDL.Vec(IDL.Principal),
    'version' : BuildVersion,
    'sns_governance' : IDL.Principal,
    'commit_hash' : IDL.Text,
    'limits' : IDL.Opt(Limits),
  });
  const Args = IDL.Variant({ 'Upgrade' : UpgradeArgs, 'Init' : InitArgs });
  const Source = IDL.Variant({
    'DexBalance' : IDL.Record({ 'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)) }),
    'Wallet' : IDL.Record({ 'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)) }),
  });
  const LiquidityAmounts = IDL.Record({
    'amount1_min' : IDL.Nat,
    'amount0_desired' : IDL.Nat,
    'amount0_min' : IDL.Nat,
    'amount1_desired' : IDL.Nat,
  });
  const AddLiquidityArgs = IDL.Record({
    'from' : Source,
    'deadline' : IDL.Opt(IDL.Nat64),
    'amounts' : LiquidityAmounts,
    'position_id' : IDL.Nat64,
  });
  const Account = IDL.Record({
    'owner' : IDL.Principal,
    'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)),
  });
  const Credit = IDL.Record({
    'token' : IDL.Principal,
    'balance_after' : IDL.Nat,
    'account' : Account,
    'amount' : IDL.Nat,
  });
  const TransferError = IDL.Variant({
    'GenericError' : IDL.Record({
      'message' : IDL.Text,
      'error_code' : IDL.Nat,
    }),
    'TemporarilyUnavailable' : IDL.Null,
    'BadBurn' : IDL.Record({ 'min_burn_amount' : IDL.Nat }),
    'Duplicate' : IDL.Record({ 'duplicate_of' : IDL.Nat }),
    'BadFee' : IDL.Record({ 'expected_fee' : IDL.Nat }),
    'CreatedInFuture' : IDL.Record({ 'ledger_time' : IDL.Nat64 }),
    'TooOld' : IDL.Null,
    'InsufficientFunds' : IDL.Record({ 'balance' : IDL.Nat }),
  });
  const WithdrawalStatus = IDL.Variant({
    'Failed' : TransferError,
    'LedgerCallFailed' : IDL.Record({ 'message' : IDL.Text }),
    'Completed' : IDL.Record({ 'block_index' : IDL.Nat }),
    'FeeChanged' : IDL.Record({
      'new_fee' : IDL.Opt(IDL.Nat),
      'old_fee' : IDL.Nat,
    }),
    'Pending' : IDL.Null,
  });
  const Withdrawal = IDL.Record({
    'to' : Account,
    'fee' : IDL.Nat,
    'status' : WithdrawalStatus,
    'token' : IDL.Principal,
    'transfer_id' : IDL.Nat64,
    'amount' : IDL.Nat,
  });
  const Delivery = IDL.Variant({
    'DexBalance' : Credit,
    'Wallet' : Withdrawal,
  });
  const AddLiquidityOk = IDL.Record({
    'liquidity' : IDL.Nat,
    'amount0' : IDL.Nat,
    'amount1' : IDL.Nat,
    'liquidity_added' : IDL.Nat,
    'tokens_owed0' : IDL.Nat,
    'tokens_owed1' : IDL.Nat,
    'event_id' : IDL.Nat64,
    'refunds' : IDL.Vec(Delivery),
    'position_id' : IDL.Nat64,
  });
  const PauseSwitch = IDL.Variant({
    'AddLiquidity' : IDL.Null,
    'Swaps' : IDL.Null,
    'Withdrawals' : IDL.Null,
    'Deposits' : IDL.Null,
    'RemoveLiquidity' : IDL.Null,
  });
  const PoolKey = IDL.Record({
    'fee' : IDL.Nat32,
    'token0' : IDL.Principal,
    'token1' : IDL.Principal,
  });
  const LiquidityFailure = IDL.Variant({
    'PositionNotFound' : IDL.Record({ 'position_id' : IDL.Nat64 }),
    'InsufficientDexBalance' : IDL.Record({
      'token' : IDL.Principal,
      'balance' : IDL.Nat,
      'required' : IDL.Nat,
    }),
    'LiquidityAboveOwned' : IDL.Record({
      'owned' : IDL.Nat,
      'liquidity' : IDL.Nat,
    }),
    'TooManyInFlight' : IDL.Null,
    'Paused' : PauseSwitch,
    'ZeroLiquidity' : IDL.Null,
    'PoolNotInitialized' : IDL.Record({ 'pool' : PoolKey }),
    'EventLogNearlyFull' : IDL.Null,
    'DeadlinePassed' : IDL.Record({
      'now' : IDL.Nat64,
      'deadline' : IDL.Nat64,
    }),
    'TokenBusy' : IDL.Record({ 'token' : IDL.Principal }),
    'NothingToCollect' : IDL.Record({ 'position_id' : IDL.Nat64 }),
    'TickLiquidityOverflow' : IDL.Record({ 'tick' : IDL.Int32 }),
    'InvalidSubaccount' : IDL.Null,
    'TokenPaused' : IDL.Record({ 'token' : IDL.Principal }),
    'PriceSlippageCheck' : IDL.Record({
      'amount1_min' : IDL.Nat,
      'amount0_min' : IDL.Nat,
      'amount0' : IDL.Nat,
      'amount1' : IDL.Nat,
    }),
    'AmountZero' : IDL.Null,
    'TickMisaligned' : IDL.Record({
      'tick' : IDL.Int32,
      'tick_spacing' : IDL.Int32,
    }),
    'TicksMisordered' : IDL.Record({
      'tick_lower' : IDL.Int32,
      'tick_upper' : IDL.Int32,
    }),
    'LedgerDown' : IDL.Record({ 'token' : IDL.Principal }),
    'RecipientNotAllowed' : IDL.Record({ 'recipient' : Account }),
    'TickLowerOutOfBounds' : IDL.Record({ 'tick_lower' : IDL.Int32 }),
    'NotOwner' : IDL.Record({ 'owner' : Account, 'position_id' : IDL.Nat64 }),
    'NotEnoughLiquidity' : IDL.Record({ 'pool' : PoolKey }),
    'TokenNotApproved' : IDL.Record({ 'token' : IDL.Principal }),
    'TickUpperOutOfBounds' : IDL.Record({ 'tick_upper' : IDL.Int32 }),
    'InternalError' : IDL.Record({ 'message' : IDL.Text }),
    'TooManyStuckTransfers' : IDL.Record({
      'max' : IDL.Nat32,
      'token' : IDL.Principal,
    }),
    'AmountTooLarge' : IDL.Null,
    'AnonymousCaller' : IDL.Null,
  });
  const LedgerErrorRecord = IDL.Variant({
    'GenericError' : IDL.Record({
      'message' : IDL.Text,
      'error_code' : IDL.Nat,
    }),
    'TemporarilyUnavailable' : IDL.Null,
    'InsufficientAllowance' : IDL.Record({ 'allowance' : IDL.Nat }),
    'BadBurn' : IDL.Record({ 'min_burn_amount' : IDL.Nat }),
    'Duplicate' : IDL.Record({ 'duplicate_of' : IDL.Nat }),
    'BadFee' : IDL.Record({ 'expected_fee' : IDL.Nat }),
    'CreatedInFuture' : IDL.Record({ 'ledger_time' : IDL.Nat64 }),
    'TooOld' : IDL.Null,
    'InsufficientFunds' : IDL.Record({ 'balance' : IDL.Nat }),
  });
  const DepositBlock = IDL.Record({
    'token' : IDL.Principal,
    'block_index' : IDL.Nat,
  });
  const AddLiquidityError = IDL.Variant({
    'Refunded' : IDL.Record({
      'error' : LiquidityFailure,
      'refunds' : IDL.Vec(Delivery),
    }),
    'LedgerCallFailed' : IDL.Record({
      'token' : IDL.Principal,
      'message' : IDL.Text,
      'refunds' : IDL.Vec(Delivery),
    }),
    'DepositFailed' : IDL.Record({
      'token' : IDL.Principal,
      'error' : LedgerErrorRecord,
      'refunds' : IDL.Vec(Delivery),
    }),
    'Rejected' : LiquidityFailure,
    'DepositNotSaved' : IDL.Record({
      'landed' : IDL.Vec(DepositBlock),
      'message' : IDL.Text,
      'pending_transfer_ids' : IDL.Vec(IDL.Nat64),
    }),
    'DepositPending' : IDL.Record({
      'transfer_ids' : IDL.Vec(IDL.Nat64),
      'error' : IDL.Opt(LiquidityFailure),
      'refunds' : IDL.Vec(Delivery),
    }),
  });
  const Result = IDL.Variant({
    'Ok' : AddLiquidityOk,
    'Err' : AddLiquidityError,
  });
  const Destination = IDL.Variant({
    'DexBalance' : IDL.Record({ 'account' : IDL.Opt(Account) }),
    'Wallet' : IDL.Record({ 'account' : IDL.Opt(Account) }),
  });
  const CollectFeesArgs = IDL.Record({
    'to' : Destination,
    'position_id' : IDL.Nat64,
  });
  const CollectFeesOk = IDL.Record({
    'deliveries' : IDL.Vec(Delivery),
    'event_id' : IDL.Nat64,
    'fees0' : IDL.Nat,
    'fees1' : IDL.Nat,
    'position_id' : IDL.Nat64,
  });
  const Result_1 = IDL.Variant({
    'Ok' : CollectFeesOk,
    'Err' : LiquidityFailure,
  });
  const CreatePoolArgs = IDL.Record({
    'sqrt_price_x96' : IDL.Nat,
    'pool' : PoolKey,
  });
  const PoolView = IDL.Record({
    'fee_growth_global0_x128' : IDL.Nat,
    'sqrt_price_x96' : IDL.Nat,
    'pool' : PoolKey,
    'tick' : IDL.Int32,
    'liquidity' : IDL.Nat,
    'reserve0' : IDL.Nat,
    'reserve1' : IDL.Nat,
    'fee_growth_global1_x128' : IDL.Nat,
    'pool_id' : IDL.Nat32,
    'created_event' : IDL.Nat64,
    'max_liquidity_per_tick' : IDL.Nat,
    'tick_spacing' : IDL.Int32,
  });
  const CreatePoolError = IDL.Variant({
    'TokensOutOfOrderOrEqual' : IDL.Record({
      'token0' : IDL.Principal,
      'token1' : IDL.Principal,
    }),
    'TooManyInFlight' : IDL.Null,
    'Paused' : PauseSwitch,
    'EventLogNearlyFull' : IDL.Null,
    'DeadlinePassed' : IDL.Record({
      'now' : IDL.Nat64,
      'deadline' : IDL.Nat64,
    }),
    'TokenBusy' : IDL.Record({ 'token' : IDL.Principal }),
    'InvalidSubaccount' : IDL.Null,
    'TokenPaused' : IDL.Record({ 'token' : IDL.Principal }),
    'AmountZero' : IDL.Null,
    'InvalidSqrtPrice' : IDL.Record({ 'sqrt_price_x96' : IDL.Nat }),
    'LedgerDown' : IDL.Record({ 'token' : IDL.Principal }),
    'RecipientNotAllowed' : IDL.Record({ 'recipient' : Account }),
    'FeeTierNotFound' : IDL.Record({ 'fee' : IDL.Nat32 }),
    'TokenNotApproved' : IDL.Record({ 'token' : IDL.Principal }),
    'InternalError' : IDL.Record({ 'message' : IDL.Text }),
    'TooManyStuckTransfers' : IDL.Record({
      'max' : IDL.Nat32,
      'token' : IDL.Principal,
    }),
    'AmountTooLarge' : IDL.Null,
    'AnonymousCaller' : IDL.Null,
    'PoolAlreadyInitialized' : IDL.Record({ 'pool_id' : IDL.Nat32 }),
  });
  const Result_2 = IDL.Variant({ 'Ok' : PoolView, 'Err' : CreatePoolError });
  const DepositArgs = IDL.Record({
    'token' : IDL.Principal,
    'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)),
    'amount' : IDL.Nat,
  });
  const DepositOk = IDL.Record({
    'block_index' : IDL.Nat,
    'credit' : Credit,
    'event_id' : IDL.Nat64,
  });
  const TransferFromError = IDL.Variant({
    'GenericError' : IDL.Record({
      'message' : IDL.Text,
      'error_code' : IDL.Nat,
    }),
    'TemporarilyUnavailable' : IDL.Null,
    'InsufficientAllowance' : IDL.Record({ 'allowance' : IDL.Nat }),
    'BadBurn' : IDL.Record({ 'min_burn_amount' : IDL.Nat }),
    'Duplicate' : IDL.Record({ 'duplicate_of' : IDL.Nat }),
    'BadFee' : IDL.Record({ 'expected_fee' : IDL.Nat }),
    'CreatedInFuture' : IDL.Record({ 'ledger_time' : IDL.Nat64 }),
    'TooOld' : IDL.Null,
    'InsufficientFunds' : IDL.Record({ 'balance' : IDL.Nat }),
  });
  const CommonError = IDL.Variant({
    'TooManyInFlight' : IDL.Null,
    'Paused' : PauseSwitch,
    'EventLogNearlyFull' : IDL.Null,
    'DeadlinePassed' : IDL.Record({
      'now' : IDL.Nat64,
      'deadline' : IDL.Nat64,
    }),
    'TokenBusy' : IDL.Record({ 'token' : IDL.Principal }),
    'InvalidSubaccount' : IDL.Null,
    'TokenPaused' : IDL.Record({ 'token' : IDL.Principal }),
    'AmountZero' : IDL.Null,
    'LedgerDown' : IDL.Record({ 'token' : IDL.Principal }),
    'RecipientNotAllowed' : IDL.Record({ 'recipient' : Account }),
    'TokenNotApproved' : IDL.Record({ 'token' : IDL.Principal }),
    'InternalError' : IDL.Record({ 'message' : IDL.Text }),
    'TooManyStuckTransfers' : IDL.Record({
      'max' : IDL.Nat32,
      'token' : IDL.Principal,
    }),
    'AmountTooLarge' : IDL.Null,
    'AnonymousCaller' : IDL.Null,
  });
  const DepositError = IDL.Variant({
    'LedgerCallFailed' : IDL.Record({ 'message' : IDL.Text }),
    'DepositFailed' : TransferFromError,
    'Rejected' : CommonError,
    'DepositNotSaved' : IDL.Record({
      'token' : IDL.Principal,
      'block_index' : IDL.Opt(IDL.Nat),
      'message' : IDL.Text,
    }),
    'DepositPending' : IDL.Record({ 'transfer_id' : IDL.Nat64 }),
  });
  const Result_3 = IDL.Variant({ 'Ok' : DepositOk, 'Err' : DepositError });
  const BalanceCursor = IDL.Record({
    'token' : IDL.Principal,
    'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)),
  });
  const GetBalancesArgs = IDL.Record({
    'owner' : IDL.Principal,
    'start_after' : IDL.Opt(BalanceCursor),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const BalanceView = IDL.Record({
    'token' : IDL.Principal,
    'account' : Account,
    'amount' : IDL.Nat,
  });
  const PauseState = IDL.Record({
    'add_liquidity' : IDL.Bool,
    'remove_liquidity' : IDL.Bool,
    'swaps' : IDL.Bool,
    'withdrawals' : IDL.Bool,
    'deposits' : IDL.Bool,
  });
  const ConfigView = IDL.Record({
    'fee_tiers' : IDL.Vec(FeeTier),
    'guardians' : IDL.Vec(IDL.Principal),
    'pool_count' : IDL.Nat32,
    'event_count' : IDL.Nat64,
    'version' : BuildVersion,
    'sns_governance' : IDL.Principal,
    'token_count' : IDL.Nat32,
    'protocol_fee_divisor' : IDL.Nat8,
    'commit_hash' : IDL.Text,
    'open_transfers' : IDL.Nat64,
    'limits' : Limits,
    'paused' : PauseState,
  });
  const GetEventsArgs = IDL.Record({
    'start' : IDL.Nat64,
    'length' : IDL.Nat32,
  });
  const GetEventBytesResult = IDL.Record({
    'certificate' : IDL.Opt(IDL.Vec(IDL.Nat8)),
    'start' : IDL.Nat64,
    'log_length' : IDL.Nat64,
    'blocks' : IDL.Vec(IDL.Vec(IDL.Nat8)),
    'tip_hash' : IDL.Vec(IDL.Nat8),
  });
  const PauseBy = IDL.Variant({ 'Sns' : IDL.Null, 'Guardian' : IDL.Null });
  const LedgerKind = IDL.Variant({ 'Dfinity' : IDL.Null, 'Other' : IDL.Null });
  const SourceKind = IDL.Variant({
    'DexBalance' : IDL.Null,
    'Wallet' : IDL.Null,
  });
  const HopRecord = IDL.Record({
    'sqrt_price_after' : IDL.Nat,
    'initialized_ticks_crossed' : IDL.Nat32,
    'tick_after' : IDL.Int32,
    'pool' : PoolKey,
    'zero_for_one' : IDL.Bool,
    'amount_out' : IDL.Nat,
    'steps' : IDL.Nat32,
    'liquidity_after' : IDL.Nat,
    'amount_in' : IDL.Nat,
    'protocol_fee' : IDL.Nat,
    'lp_fee' : IDL.Nat,
  });
  const SwapMode = IDL.Variant({
    'ExactOutput' : IDL.Null,
    'ExactInput' : IDL.Null,
  });
  const DeliveryRecord = IDL.Variant({
    'DexBalance' : BalanceView,
    'Wallet' : IDL.Record({
      'to' : Account,
      'fee' : IDL.Nat,
      'token' : IDL.Principal,
      'amount' : IDL.Nat,
      'transfer' : IDL.Nat64,
    }),
  });
  const DepositReceiptRecord = IDL.Record({
    'token' : IDL.Principal,
    'block_index' : IDL.Nat,
    'from' : Account,
    'memo' : IDL.Vec(IDL.Nat8),
    'amount' : IDL.Nat,
  });
  const SwappedRecord = IDL.Record({
    'token_in' : IDL.Principal,
    'source' : SourceKind,
    'from' : Account,
    'hops' : IDL.Vec(HopRecord),
    'mode' : SwapMode,
    'leftover' : IDL.Opt(DeliveryRecord),
    'deposit' : IDL.Opt(DepositReceiptRecord),
    'amount_limit' : IDL.Nat,
    'amount_out' : IDL.Nat,
    'delivery' : DeliveryRecord,
    'amount_in' : IDL.Nat,
    'token_out' : IDL.Principal,
  });
  const RetryReasonRecord = IDL.Variant({
    'CreatedInFuture' : IDL.Null,
    'TooOld' : IDL.Null,
  });
  const FeesCollectedRecord = IDL.Record({
    'deliveries' : IDL.Vec(DeliveryRecord),
    'owner' : Account,
    'pool' : PoolKey,
    'tick_lower' : IDL.Int32,
    'tick_upper' : IDL.Int32,
    'position' : IDL.Nat64,
    'fees0' : IDL.Nat,
    'fees1' : IDL.Nat,
  });
  const LedgerReplyRecord = IDL.Variant({
    'Rejected' : IDL.Record({ 'message' : IDL.Text }),
    'Executed' : IDL.Record({ 'block_index' : IDL.Nat }),
    'Unknown' : IDL.Record({ 'message' : IDL.Text }),
    'Refused' : LedgerErrorRecord,
  });
  const TokenFeeBy = IDL.Variant({ 'Dex' : IDL.Null, 'Sns' : IDL.Null });
  const TokenPauseBy = IDL.Variant({
    'Dex' : IDL.Record({ 'transfer' : IDL.Nat64 }),
    'Sns' : IDL.Null,
    'Guardian' : IDL.Null,
  });
  const Minimums = IDL.Record({ 'amount0' : IDL.Nat, 'amount1' : IDL.Nat });
  const LiquidityRemovedRecord = IDL.Record({
    'closed' : IDL.Bool,
    'minimums' : Minimums,
    'deliveries' : IDL.Vec(DeliveryRecord),
    'owner' : Account,
    'pool' : PoolKey,
    'amount0' : IDL.Nat,
    'amount1' : IDL.Nat,
    'tick_lower' : IDL.Int32,
    'liquidity_after' : IDL.Nat,
    'tick_upper' : IDL.Int32,
    'position' : IDL.Nat64,
    'liquidity_removed' : IDL.Nat,
    'fees0' : IDL.Nat,
    'fees1' : IDL.Nat,
  });
  const TransferPurpose = IDL.Variant({
    'Withdraw' : IDL.Null,
    'AddLiquidity' : IDL.Null,
    'CollectFees' : IDL.Null,
    'Deposit' : IDL.Null,
    'Refund' : IDL.Null,
    'Swap' : IDL.Null,
    'ProtocolFees' : IDL.Null,
    'RemoveLiquidity' : IDL.Null,
  });
  const FailCauseRecord = IDL.Variant({
    'Reply' : LedgerReplyRecord,
    'FeeChanged' : IDL.Record({
      'new_fee' : IDL.Opt(IDL.Nat),
      'old_fee' : IDL.Nat,
    }),
  });
  const RefundReasonRecord = IDL.Variant({
    'OperationFailed' : IDL.Record({ 'error' : IDL.Text }),
    'OtherDepositFailed' : IDL.Record({
      'token' : IDL.Principal,
      'transfer' : IDL.Opt(IDL.Nat64),
    }),
    'LateSettle' : IDL.Record({
      'block_index' : IDL.Nat,
      'duplicate' : IDL.Bool,
      'transfer' : IDL.Nat64,
    }),
  });
  const ConfigRecord = IDL.Record({
    'fee_tiers' : IDL.Vec(FeeTier),
    'test_mode' : IDL.Bool,
    'guardians' : IDL.Vec(IDL.Principal),
    'version' : BuildVersion,
    'sns_governance' : IDL.Principal,
    'protocol_fee_divisor' : IDL.Nat8,
    'layout_version' : IDL.Nat32,
    'commit_hash' : IDL.Text,
    'limits' : Limits,
    'paused' : PauseState,
  });
  const LiquidityAddedRecord = IDL.Record({
    'desired' : Minimums,
    'minimums' : Minimums,
    'opened' : IDL.Bool,
    'source' : SourceKind,
    'owner' : Account,
    'from' : Account,
    'fees_owed0' : IDL.Nat,
    'fees_owed1' : IDL.Nat,
    'pool' : PoolKey,
    'amount0' : IDL.Nat,
    'amount1' : IDL.Nat,
    'tick_lower' : IDL.Int32,
    'liquidity_added' : IDL.Nat,
    'liquidity_after' : IDL.Nat,
    'deposits' : IDL.Vec(DepositReceiptRecord),
    'tick_upper' : IDL.Int32,
    'position' : IDL.Nat64,
    'returned' : IDL.Vec(DeliveryRecord),
  });
  const EventKindView = IDL.Variant({
    'TransferResolved' : IDL.Record({
      'block_index' : IDL.Opt(IDL.Nat),
      'version' : BuildVersion,
      'executed' : IDL.Bool,
      'transfer' : IDL.Nat64,
    }),
    'FeeTierAdded' : FeeTier,
    'PoolCreated' : IDL.Record({
      'sqrt_price_x96' : IDL.Nat,
      'pool' : PoolKey,
      'tick' : IDL.Int32,
      'pool_id' : IDL.Nat32,
      'tick_spacing' : IDL.Int32,
    }),
    'PauseChanged' : IDL.Record({ 'by' : PauseBy, 'paused' : PauseState }),
    'TokenApproved' : IDL.Record({
      'fee' : IDL.Nat,
      'decimals' : IDL.Nat8,
      'ledger_module_hash' : IDL.Opt(IDL.Vec(IDL.Nat8)),
      'minting_account' : IDL.Opt(Account),
      'ledger_controllers' : IDL.Vec(IDL.Principal),
      'ledger' : IDL.Principal,
      'ledger_kind' : LedgerKind,
      'symbol' : IDL.Text,
    }),
    'Swapped' : SwappedRecord,
    'TransferStuck' : IDL.Record({ 'transfer' : IDL.Nat64 }),
    'TransferRetried' : IDL.Record({
      'created_at_time' : IDL.Nat64,
      'transfer' : IDL.Nat64,
      'reason' : RetryReasonRecord,
    }),
    'Upgraded' : IDL.Record({
      'version' : BuildVersion,
      'commit_hash' : IDL.Text,
    }),
    'WithdrawStarted' : IDL.Record({
      'to' : Account,
      'fee' : IDL.Nat,
      'token' : IDL.Principal,
      'from' : Account,
      'amount' : IDL.Nat,
      'transfer' : IDL.Nat64,
    }),
    'FeesCollected' : FeesCollectedRecord,
    'TransferSettled' : IDL.Record({
      'block_index' : IDL.Nat,
      'duplicate' : IDL.Bool,
      'transfer' : IDL.Nat64,
    }),
    'TransferPending' : IDL.Record({
      'attempt' : IDL.Nat32,
      'transfer' : IDL.Nat64,
      'reply' : LedgerReplyRecord,
    }),
    'GuardiansChanged' : IDL.Record({ 'guardians' : IDL.Vec(IDL.Principal) }),
    'ProtocolFeeSet' : IDL.Record({ 'divisor' : IDL.Nat8 }),
    'TokenFeeUpdated' : IDL.Record({
      'by' : TokenFeeBy,
      'new_fee' : IDL.Nat,
      'old_fee' : IDL.Nat,
      'token' : IDL.Principal,
    }),
    'ProtocolFeesCollected' : IDL.Record({
      'to' : Account,
      'fee' : IDL.Nat,
      'token' : IDL.Principal,
      'amount' : IDL.Nat,
      'transfer' : IDL.Nat64,
    }),
    'TokenPauseChanged' : IDL.Record({
      'by' : TokenPauseBy,
      'token' : IDL.Principal,
      'paused' : IDL.Bool,
    }),
    'LiquidityRemoved' : LiquidityRemovedRecord,
    'Deposited' : DepositReceiptRecord,
    'DepositStarted' : IDL.Record({
      'token' : IDL.Principal,
      'from' : Account,
      'memo' : IDL.Vec(IDL.Nat8),
      'created_at_time' : IDL.Nat64,
      'amount' : IDL.Nat,
      'transfer' : IDL.Nat64,
      'reply' : LedgerReplyRecord,
      'purpose' : TransferPurpose,
    }),
    'TransferFailed' : IDL.Record({
      'cause' : FailCauseRecord,
      'transfer' : IDL.Nat64,
    }),
    'LimitsSet' : IDL.Record({ 'limits' : Limits }),
    'DepositRefunded' : IDL.Record({
      'deposits' : IDL.Vec(DepositReceiptRecord),
      'purpose' : TransferPurpose,
      'refunds' : IDL.Vec(DeliveryRecord),
      'reason' : RefundReasonRecord,
    }),
    'Installed' : IDL.Record({ 'config' : ConfigRecord }),
    'LiquidityAdded' : LiquidityAddedRecord,
  });
  const EventView = IDL.Record({
    'id' : IDL.Nat64,
    'kind' : IDL.Opt(EventKindView),
    'time' : IDL.Nat64,
    'caller' : IDL.Principal,
  });
  const GetEventsResult = IDL.Record({
    'events' : IDL.Vec(EventView),
    'log_length' : IDL.Nat64,
  });
  const GetPoolsArgs = IDL.Record({
    'start_after' : IDL.Opt(IDL.Nat32),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const PositionView = IDL.Record({
    'fee_growth_inside0_last_x128' : IDL.Nat,
    'owner' : Account,
    'pool' : PoolKey,
    'liquidity' : IDL.Nat,
    'amount0' : IDL.Nat,
    'amount1' : IDL.Nat,
    'fee_growth_inside1_last_x128' : IDL.Nat,
    'tick_lower' : IDL.Int32,
    'tokens_owed0' : IDL.Nat,
    'tokens_owed1' : IDL.Nat,
    'tick_upper' : IDL.Int32,
    'position_id' : IDL.Nat64,
  });
  const GetPositionsArgs = IDL.Record({
    'owner' : Account,
    'start_after' : IDL.Opt(IDL.Nat64),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const GetTicksArgs = IDL.Record({
    'pool' : PoolKey,
    'start_after' : IDL.Opt(IDL.Int32),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const TickView = IDL.Record({
    'liquidity_gross' : IDL.Nat,
    'tick' : IDL.Int32,
    'liquidity_net' : IDL.Int,
    'fee_growth_outside0_x128' : IDL.Nat,
    'fee_growth_outside1_x128' : IDL.Nat,
  });
  const GetTokensArgs = IDL.Record({
    'start_after' : IDL.Opt(IDL.Principal),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const TokenView = IDL.Record({
    'fee' : IDL.Nat,
    'decimals' : IDL.Nat8,
    'ledger_module_hash' : IDL.Opt(IDL.Vec(IDL.Nat8)),
    'minting_account' : IDL.Opt(Account),
    'approved_event' : IDL.Nat64,
    'paused_by' : IDL.Opt(TokenPauseBy),
    'protocol_fees' : IDL.Nat,
    'ledger_controllers' : IDL.Vec(IDL.Principal),
    'ledger' : IDL.Principal,
    'ledger_kind' : LedgerKind,
    'symbol' : IDL.Text,
    'paused' : IDL.Bool,
  });
  const OpenTransferStatus = IDL.Variant({
    'Stuck' : IDL.Record({ 'since' : IDL.Nat64 }),
    'InFlight' : IDL.Record({ 'since' : IDL.Nat64 }),
    'Pending' : IDL.Record({ 'since' : IDL.Nat64 }),
  });
  const TransferOwner = IDL.Variant({
    'Account' : Account,
    'Protocol' : IDL.Null,
  });
  const TransferKind = IDL.Variant({
    'Deposit' : IDL.Record({ 'from' : Account }),
    'Withdrawal' : IDL.Record({ 'to' : Account }),
  });
  const TransferView = IDL.Record({
    'id' : IDL.Nat64,
    'fee' : IDL.Opt(IDL.Nat),
    'last_error' : IDL.Opt(IDL.Text),
    'status' : OpenTransferStatus,
    'token' : IDL.Principal,
    'owner' : TransferOwner,
    'kind' : TransferKind,
    'memo' : IDL.Vec(IDL.Nat8),
    'attempts' : IDL.Nat32,
    'event_id' : IDL.Nat64,
    'created_at_time' : IDL.Nat64,
    'amount' : IDL.Nat,
    'purpose' : TransferPurpose,
  });
  const GetTransfersArgs = IDL.Record({
    'owner' : IDL.Opt(IDL.Principal),
    'start_after' : IDL.Opt(IDL.Nat64),
    'limit' : IDL.Opt(IDL.Nat32),
  });
  const PauseTarget = IDL.Variant({
    'Token' : IDL.Principal,
    'Switch' : PauseSwitch,
  });
  const GuardianError = IDL.Variant({
    'EmptyRequest' : IDL.Null,
    'TokenNotApproved' : IDL.Record({ 'token' : IDL.Principal }),
    'NotGuardian' : IDL.Null,
  });
  const Result_4 = IDL.Variant({ 'Ok' : PauseState, 'Err' : GuardianError });
  const SupportedStandard = IDL.Record({ 'url' : IDL.Text, 'name' : IDL.Text });
  const ConsentMessageMetadata = IDL.Record({
    'utc_offset_minutes' : IDL.Opt(IDL.Int16),
    'language' : IDL.Text,
  });
  const DisplayMessageType = IDL.Variant({
    'GenericDisplay' : IDL.Null,
    'FieldsDisplay' : IDL.Null,
  });
  const ConsentMessageSpec = IDL.Record({
    'metadata' : ConsentMessageMetadata,
    'device_spec' : IDL.Opt(DisplayMessageType),
  });
  const ConsentMessageRequest = IDL.Record({
    'arg' : IDL.Vec(IDL.Nat8),
    'method' : IDL.Text,
    'user_preferences' : ConsentMessageSpec,
  });
  const Value = IDL.Variant({
    'Text' : IDL.Record({ 'content' : IDL.Text }),
    'TokenAmount' : IDL.Record({
      'decimals' : IDL.Nat8,
      'amount' : IDL.Nat64,
      'symbol' : IDL.Text,
    }),
    'TimestampSeconds' : IDL.Record({ 'amount' : IDL.Nat64 }),
    'DurationSeconds' : IDL.Record({ 'amount' : IDL.Nat64 }),
  });
  const FieldsDisplay = IDL.Record({
    'fields' : IDL.Vec(IDL.Tuple(IDL.Text, Value)),
    'intent' : IDL.Text,
  });
  const ConsentMessage = IDL.Variant({
    'FieldsDisplayMessage' : FieldsDisplay,
    'GenericDisplayMessage' : IDL.Text,
  });
  const ConsentInfo = IDL.Record({
    'metadata' : ConsentMessageMetadata,
    'consent_message' : ConsentMessage,
  });
  const ErrorInfo = IDL.Record({ 'description' : IDL.Text });
  const Icrc21Error = IDL.Variant({
    'GenericError' : IDL.Record({
      'description' : IDL.Text,
      'error_code' : IDL.Nat,
    }),
    'InsufficientPayment' : ErrorInfo,
    'UnsupportedCanisterCall' : ErrorInfo,
    'ConsentMessageUnavailable' : ErrorInfo,
  });
  const Result_5 = IDL.Variant({ 'Ok' : ConsentInfo, 'Err' : Icrc21Error });
  const OpenPositionArgs = IDL.Record({
    'from' : Source,
    'pool' : PoolKey,
    'deadline' : IDL.Opt(IDL.Nat64),
    'amounts' : LiquidityAmounts,
    'tick_lower' : IDL.Int32,
    'tick_upper' : IDL.Int32,
  });
  const PathKey = IDL.Record({
    'fee' : IDL.Nat32,
    'intermediary_token' : IDL.Principal,
  });
  const QuoteArgs = IDL.Variant({
    'ExactOutput' : IDL.Record({
      'path' : IDL.Vec(PathKey),
      'amount_out' : IDL.Nat,
      'token_out' : IDL.Principal,
    }),
    'ExactInput' : IDL.Record({
      'token_in' : IDL.Principal,
      'path' : IDL.Vec(PathKey),
      'amount_in' : IDL.Nat,
    }),
  });
  const HopResult = IDL.Record({
    'initialized_ticks_crossed' : IDL.Nat32,
    'token_in' : IDL.Principal,
    'tick_after' : IDL.Int32,
    'sqrt_price_x96_after' : IDL.Nat,
    'pool' : PoolKey,
    'amount_out' : IDL.Nat,
    'steps' : IDL.Nat32,
    'liquidity_after' : IDL.Nat,
    'amount_in' : IDL.Nat,
    'token_out' : IDL.Principal,
    'protocol_fee' : IDL.Nat,
    'lp_fee' : IDL.Nat,
  });
  const QuoteOk = IDL.Record({
    'hops' : IDL.Vec(HopResult),
    'amount_out' : IDL.Nat,
    'amount_in' : IDL.Nat,
  });
  const SwapFailure = IDL.Variant({
    'InsufficientDexBalance' : IDL.Record({
      'token' : IDL.Principal,
      'balance' : IDL.Nat,
      'required' : IDL.Nat,
    }),
    'TooMuchRequested' : IDL.Record({
      'amount_in_maximum' : IDL.Nat,
      'amount_in' : IDL.Nat,
    }),
    'PathTooLong' : IDL.Record({ 'len' : IDL.Nat64, 'max' : IDL.Nat32 }),
    'TooManyInFlight' : IDL.Null,
    'Paused' : PauseSwitch,
    'AmountOutBelowFee' : IDL.Record({
      'fee' : IDL.Nat,
      'amount_out' : IDL.Nat,
    }),
    'PoolNotInitialized' : IDL.Record({ 'pool' : PoolKey }),
    'EventLogNearlyFull' : IDL.Null,
    'DeadlinePassed' : IDL.Record({
      'now' : IDL.Nat64,
      'deadline' : IDL.Nat64,
    }),
    'TooManyRoutes' : IDL.Record({ 'len' : IDL.Nat64, 'max' : IDL.Nat32 }),
    'TooManySteps' : IDL.Record({ 'limit' : IDL.Nat32 }),
    'TokenBusy' : IDL.Record({ 'token' : IDL.Principal }),
    'QuoteStepsUsedUp' : IDL.Record({ 'limit' : IDL.Nat32 }),
    'InvalidSubaccount' : IDL.Null,
    'TokenPaused' : IDL.Record({ 'token' : IDL.Principal }),
    'RepeatedToken' : IDL.Record({ 'token' : IDL.Principal }),
    'AmountZero' : IDL.Null,
    'ZeroOutput' : IDL.Record({ 'pool' : PoolKey }),
    'LedgerDown' : IDL.Record({ 'token' : IDL.Principal }),
    'RecipientNotAllowed' : IDL.Record({ 'recipient' : Account }),
    'TooLittleReceived' : IDL.Record({
      'amount_out' : IDL.Nat,
      'amount_out_minimum' : IDL.Nat,
    }),
    'NotEnoughLiquidity' : IDL.Record({ 'pool' : PoolKey }),
    'EmptyPath' : IDL.Null,
    'FeeTierNotFound' : IDL.Record({ 'fee' : IDL.Nat32 }),
    'TokenNotApproved' : IDL.Record({ 'token' : IDL.Principal }),
    'InternalError' : IDL.Record({ 'message' : IDL.Text }),
    'TooManyStuckTransfers' : IDL.Record({
      'max' : IDL.Nat32,
      'token' : IDL.Principal,
    }),
    'AmountTooLarge' : IDL.Null,
    'AnonymousCaller' : IDL.Null,
  });
  const Result_6 = IDL.Variant({ 'Ok' : QuoteOk, 'Err' : SwapFailure });
  const RemoveLiquidityArgs = IDL.Record({
    'to' : Destination,
    'amount1_min' : IDL.Nat,
    'liquidity' : IDL.Opt(IDL.Nat),
    'deadline' : IDL.Opt(IDL.Nat64),
    'amount0_min' : IDL.Nat,
    'position_id' : IDL.Nat64,
  });
  const RemoveLiquidityOk = IDL.Record({
    'closed' : IDL.Bool,
    'deliveries' : IDL.Vec(Delivery),
    'liquidity' : IDL.Nat,
    'amount0' : IDL.Nat,
    'amount1' : IDL.Nat,
    'event_id' : IDL.Nat64,
    'liquidity_removed' : IDL.Nat,
    'fees0' : IDL.Nat,
    'fees1' : IDL.Nat,
    'position_id' : IDL.Nat64,
  });
  const Result_7 = IDL.Variant({
    'Ok' : RemoveLiquidityOk,
    'Err' : LiquidityFailure,
  });
  const SafetyAction = IDL.Variant({
    'SetGuardians' : IDL.Record({ 'guardians' : IDL.Vec(IDL.Principal) }),
    'SetTokenPaused' : IDL.Record({
      'ledger' : IDL.Principal,
      'paused' : IDL.Bool,
    }),
    'SetPaused' : IDL.Record({
      'add_liquidity' : IDL.Opt(IDL.Bool),
      'remove_liquidity' : IDL.Opt(IDL.Bool),
      'swaps' : IDL.Opt(IDL.Bool),
      'withdrawals' : IDL.Opt(IDL.Bool),
      'deposits' : IDL.Opt(IDL.Bool),
    }),
  });
  const LimitsUpdate = IDL.Record({
    'max_quote_routes' : IDL.Opt(IDL.Nat32),
    'ledger_call_timeout_seconds' : IDL.Opt(IDL.Nat32),
    'settle_batch' : IDL.Opt(IDL.Nat32),
    'max_quote_steps' : IDL.Opt(IDL.Nat32),
    'max_page_size' : IDL.Opt(IDL.Nat32),
    'max_in_flight_total' : IDL.Opt(IDL.Nat32),
    'max_events_per_page' : IDL.Opt(IDL.Nat32),
    'max_swap_steps' : IDL.Opt(IDL.Nat32),
    'max_open_transfers_per_token' : IDL.Opt(IDL.Nat32),
    'max_in_flight_per_caller' : IDL.Opt(IDL.Nat32),
    'settle_interval_seconds' : IDL.Opt(IDL.Nat32),
  });
  const SettingsAction = IDL.Variant({
    'ApproveToken' : IDL.Record({
      'fee' : IDL.Nat,
      'decimals' : IDL.Nat8,
      'ledger_module_hash' : IDL.Vec(IDL.Nat8),
      'ledger_controllers' : IDL.Vec(IDL.Principal),
      'ledger' : IDL.Principal,
      'ledger_kind' : LedgerKind,
      'symbol' : IDL.Text,
    }),
    'SetProtocolFee' : IDL.Record({ 'divisor' : IDL.Nat8 }),
    'RefreshTokenFee' : IDL.Record({ 'ledger' : IDL.Principal }),
    'AddFeeTier' : FeeTier,
    'SetLimits' : LimitsUpdate,
  });
  const ExactOutputParams = IDL.Record({
    'amount_in_maximum' : IDL.Nat,
    'path' : IDL.Vec(PathKey),
    'amount_out' : IDL.Nat,
    'token_out' : IDL.Principal,
  });
  const ExactInputParams = IDL.Record({
    'token_in' : IDL.Principal,
    'path' : IDL.Vec(PathKey),
    'amount_out_minimum' : IDL.Nat,
    'amount_in' : IDL.Nat,
  });
  const SwapRoute = IDL.Variant({
    'ExactOutput' : ExactOutputParams,
    'ExactInput' : ExactInputParams,
  });
  const SwapArgs = IDL.Record({
    'to' : Destination,
    'from' : Source,
    'deadline' : IDL.Opt(IDL.Nat64),
    'route' : SwapRoute,
  });
  const SwapOk = IDL.Record({
    'hops' : IDL.Vec(HopResult),
    'amount_out' : IDL.Nat,
    'delivery' : Delivery,
    'amount_in' : IDL.Nat,
    'event_id' : IDL.Nat64,
    'refund' : IDL.Opt(Delivery),
  });
  const SwapError = IDL.Variant({
    'Refunded' : IDL.Record({ 'error' : SwapFailure, 'refund' : Delivery }),
    'LedgerCallFailed' : IDL.Record({ 'message' : IDL.Text }),
    'DepositFailed' : LedgerErrorRecord,
    'Rejected' : SwapFailure,
    'DepositNotSaved' : IDL.Record({
      'token' : IDL.Principal,
      'block_index' : IDL.Opt(IDL.Nat),
      'message' : IDL.Text,
    }),
    'DepositPending' : IDL.Record({
      'transfer_id' : IDL.Nat64,
      'error' : IDL.Opt(SwapFailure),
    }),
  });
  const Result_8 = IDL.Variant({ 'Ok' : SwapOk, 'Err' : SwapError });
  const TreasuryAction = IDL.Variant({
    'CollectProtocolFees' : IDL.Record({
      'to' : Account,
      'token' : IDL.Principal,
      'amount' : IDL.Opt(IDL.Nat),
    }),
  });
  const Result_9 = IDL.Variant({ 'Ok' : IDL.Text, 'Err' : IDL.Text });
  const WithdrawArgs = IDL.Record({
    'to' : IDL.Opt(Account),
    'token' : IDL.Principal,
    'subaccount' : IDL.Opt(IDL.Vec(IDL.Nat8)),
    'amount' : IDL.Nat,
  });
  const WithdrawOk = IDL.Record({
    'balance_after' : IDL.Nat,
    'withdrawal' : Withdrawal,
    'event_id' : IDL.Nat64,
  });
  const WithdrawError = IDL.Variant({
    'InsufficientDexBalance' : IDL.Record({
      'token' : IDL.Principal,
      'balance' : IDL.Nat,
      'required' : IDL.Nat,
    }),
    'WithdrawFailed' : TransferError,
    'LedgerCallFailed' : IDL.Record({ 'message' : IDL.Text }),
    'Rejected' : CommonError,
    'FeeChanged' : IDL.Record({
      'new_fee' : IDL.Opt(IDL.Nat),
      'old_fee' : IDL.Nat,
    }),
  });
  const Result_10 = IDL.Variant({ 'Ok' : WithdrawOk, 'Err' : WithdrawError });
  return IDL.Service({
    'add_liquidity' : IDL.Func([AddLiquidityArgs], [Result], []),
    'collect_fees' : IDL.Func([CollectFeesArgs], [Result_1], []),
    'create_pool' : IDL.Func([CreatePoolArgs], [Result_2], []),
    'deposit' : IDL.Func([DepositArgs], [Result_3], []),
    'get_balances' : IDL.Func(
        [GetBalancesArgs],
        [IDL.Vec(BalanceView)],
        ['query'],
      ),
    'get_config' : IDL.Func([], [ConfigView], ['query']),
    'get_event_bytes' : IDL.Func(
        [GetEventsArgs],
        [GetEventBytesResult],
        ['query'],
      ),
    'get_events' : IDL.Func([GetEventsArgs], [GetEventsResult], ['query']),
    'get_pool' : IDL.Func([PoolKey], [IDL.Opt(PoolView)], ['query']),
    'get_pools' : IDL.Func([GetPoolsArgs], [IDL.Vec(PoolView)], ['query']),
    'get_position' : IDL.Func([IDL.Nat64], [IDL.Opt(PositionView)], ['query']),
    'get_positions' : IDL.Func(
        [GetPositionsArgs],
        [IDL.Vec(PositionView)],
        ['query'],
      ),
    'get_ticks' : IDL.Func([GetTicksArgs], [IDL.Vec(TickView)], ['query']),
    'get_tokens' : IDL.Func([GetTokensArgs], [IDL.Vec(TokenView)], ['query']),
    'get_transfer' : IDL.Func([IDL.Nat64], [IDL.Opt(TransferView)], ['query']),
    'get_transfers' : IDL.Func(
        [GetTransfersArgs],
        [IDL.Vec(TransferView)],
        ['query'],
      ),
    'guardian_pause' : IDL.Func([IDL.Vec(PauseTarget)], [Result_4], []),
    'icrc10_supported_standards' : IDL.Func(
        [],
        [IDL.Vec(SupportedStandard)],
        ['query'],
      ),
    'icrc21_canister_call_consent_message' : IDL.Func(
        [ConsentMessageRequest],
        [Result_5],
        [],
      ),
    'open_position' : IDL.Func([OpenPositionArgs], [Result], []),
    'quote' : IDL.Func([QuoteArgs], [Result_6], ['query']),
    'quote_many' : IDL.Func(
        [IDL.Vec(QuoteArgs)],
        [IDL.Vec(Result_6)],
        ['query'],
      ),
    'remove_liquidity' : IDL.Func([RemoveLiquidityArgs], [Result_7], []),
    'safety_actions' : IDL.Func([IDL.Vec(SafetyAction)], [], []),
    'settings_actions' : IDL.Func([IDL.Vec(SettingsAction)], [], []),
    'swap' : IDL.Func([SwapArgs], [Result_8], []),
    'treasury_actions' : IDL.Func([IDL.Vec(TreasuryAction)], [], []),
    'validate_safety_actions' : IDL.Func(
        [IDL.Vec(SafetyAction)],
        [Result_9],
        [],
      ),
    'validate_settings_actions' : IDL.Func(
        [IDL.Vec(SettingsAction)],
        [Result_9],
        [],
      ),
    'validate_treasury_actions' : IDL.Func(
        [IDL.Vec(TreasuryAction)],
        [Result_9],
        [],
      ),
    'withdraw' : IDL.Func([WithdrawArgs], [Result_10], []),
  });
};
export const init = ({ IDL }) => {
  const TransferResolution = IDL.Record({
    'block_index' : IDL.Opt(IDL.Nat),
    'transfer_id' : IDL.Nat64,
    'executed' : IDL.Bool,
  });
  const BuildVersion = IDL.Record({
    'major' : IDL.Nat32,
    'minor' : IDL.Nat32,
    'patch' : IDL.Nat32,
  });
  const UpgradeArgs = IDL.Record({
    'resolve_transfers' : IDL.Opt(IDL.Vec(TransferResolution)),
    'version' : BuildVersion,
    'commit_hash' : IDL.Text,
  });
  const FeeTier = IDL.Record({ 'fee' : IDL.Nat32, 'tick_spacing' : IDL.Int32 });
  const Limits = IDL.Record({
    'max_quote_routes' : IDL.Nat32,
    'ledger_call_timeout_seconds' : IDL.Nat32,
    'settle_batch' : IDL.Nat32,
    'max_quote_steps' : IDL.Nat32,
    'max_page_size' : IDL.Nat32,
    'max_in_flight_total' : IDL.Nat32,
    'max_events_per_page' : IDL.Nat32,
    'max_swap_steps' : IDL.Nat32,
    'max_open_transfers_per_token' : IDL.Nat32,
    'max_in_flight_per_caller' : IDL.Nat32,
    'settle_interval_seconds' : IDL.Nat32,
  });
  const InitArgs = IDL.Record({
    'fee_tiers' : IDL.Vec(FeeTier),
    'test_mode' : IDL.Bool,
    'guardians' : IDL.Vec(IDL.Principal),
    'version' : BuildVersion,
    'sns_governance' : IDL.Principal,
    'commit_hash' : IDL.Text,
    'limits' : IDL.Opt(Limits),
  });
  const Args = IDL.Variant({ 'Upgrade' : UpgradeArgs, 'Init' : InitArgs });
  return [Args];
};
