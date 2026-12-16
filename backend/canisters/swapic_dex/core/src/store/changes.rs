use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::journal::TransferRecord;
use crate::types::{
    cbor, Account, Config, IdCounters, PoolId, PoolState, PositionId, PositionState, TickInfo,
    TokenId, TokenInfo, TransferId,
};

/// The exact rows one operation writes, each with its value after the operation. The same
/// value is written to the store by `apply` and stored in the operation's event, but for a
/// swap's crossed tick rows: its event leaves them out (`events::recorded_changes`), and the
/// swap run again writes them back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Changes {
    #[n(0)]
    pub config: Option<Config>,
    #[n(1)]
    pub counters: Option<IdCounters>,
    #[n(2)]
    pub tokens: Vec<(TokenId, TokenInfo)>,
    #[n(3)]
    pub pools: Vec<(PoolId, PoolState)>,
    /// `None` deletes the tick.
    #[n(4)]
    pub ticks: Vec<(PoolId, i32, Option<TickInfo>)>,
    /// `None` deletes the position.
    #[n(5)]
    pub positions: Vec<(PositionId, Option<PositionState>)>,
    /// The balance after; zero deletes the row.
    #[cbor(n(6), with = "balance_rows")]
    pub balances: Vec<(Account, TokenId, u128)>,
    /// The protocol fees after; zero deletes the row.
    #[cbor(n(7), with = "fee_rows")]
    pub protocol_fees: Vec<(TokenId, u128)>,
    /// `None` deletes the record.
    #[n(8)]
    pub transfers: Vec<(TransferId, Option<TransferRecord>)>,
}

/// One balance row as a CBOR array: account, token, amount.
#[derive(Encode, Decode)]
struct BalanceRow {
    #[n(0)]
    account: Account,
    #[n(1)]
    token: TokenId,
    #[cbor(n(2), with = "cbor::uint128")]
    amount: u128,
}

/// One protocol fee row as a CBOR array: token, amount.
#[derive(Encode, Decode)]
struct FeeRow {
    #[n(0)]
    token: TokenId,
    #[cbor(n(1), with = "cbor::uint128")]
    amount: u128,
}

pub(super) mod balance_rows {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        rows: &[(Account, TokenId, u128)],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        rows.iter()
            .map(|(account, token, amount)| BalanceRow {
                account: *account,
                token: *token,
                amount: *amount,
            })
            .collect::<Vec<_>>()
            .encode(e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<(Account, TokenId, u128)>, decode::Error> {
        let rows = Vec::<BalanceRow>::decode(d, ctx)?;
        Ok(rows
            .into_iter()
            .map(|row| (row.account, row.token, row.amount))
            .collect())
    }
}

pub(super) mod fee_rows {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        rows: &[(TokenId, u128)],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        rows.iter()
            .map(|(token, amount)| FeeRow {
                token: *token,
                amount: *amount,
            })
            .collect::<Vec<_>>()
            .encode(e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<(TokenId, u128)>, decode::Error> {
        let rows = Vec::<FeeRow>::decode(d, ctx)?;
        Ok(rows
            .into_iter()
            .map(|row| (row.token, row.amount))
            .collect())
    }
}
