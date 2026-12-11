use swapic_dex_core::types::TokenId;
use swapic_dex_core::types::TransferId;

use super::*;
use crate::flows::testkit::*;
use crate::state::read_state;
use crate::testing::ledger;

fn credit_of(market: &Market, amount: u128) -> Delivery {
    Delivery::DexBalance {
        account: alice(),
        token: market.tokens[0],
        amount,
    }
}

#[test]
fn a_slot_holds_what_its_view_needs() {
    let market = market();
    fund(&market.env, alice(), market.tokens[0], 1_000);
    let held = market.icrc.hold_transfer();
    let args = exact_input(&[1, 2], 500, 0, dex_balance(), to_wallet());
    let mut call = {
        let custody = market.custody.clone();
        start(async move { crate::flows::swap(&custody, &args).await })
    };
    let [record] = &records()[..] else {
        panic!("the withdrawal is committed before it is sent");
    };
    let token = read_state(|state| state.store.token(market.tokens[1])).unwrap();
    let withdrawal = Delivery::Wallet {
        transfer: record.id,
        to: alice(),
        token: market.tokens[1],
        amount: record.amount,
        fee: 10,
    };
    let credit = credit_of(&market, 300);
    let read = read_state(|state| slots([&credit, &withdrawal], &state.store)).unwrap();
    let expected = [
        Slot::Credit {
            account: alice(),
            token: market.tokens[0],
            ledger: ledger(1),
            amount: 300,
            balance_after: 500,
        },
        Slot::Withdrawal {
            record: Box::new(record.clone()),
            token: Box::new(token),
        },
    ];
    assert_eq!(read, expected);
    let opening = Opening::Withdrawal {
        token: market.tokens[1],
        ledger: ledger(2),
    };
    assert_eq!(withdrawn(&read), [opening]);
    // A withdrawal with no outcome shows as pending; a credit shows the balance its slot
    // read before the commit, whatever another call changed since.
    fund(&market.env, alice(), market.tokens[0], 7);
    let mut unsent = Sent {
        withdrawals: Vec::new().into_iter(),
    };
    assert_eq!(
        unsent.views(read),
        [
            WireDelivery::DexBalance(credit_view(&alice(), ledger(1), 300, 500)),
            WireDelivery::Wallet(withdrawal_view(
                record,
                ledger(2),
                WithdrawalStatus::Pending
            )),
        ]
    );
    held.send(executed_at(9)).unwrap();
    assert!(call.poll().unwrap().is_ok());
    assert_books();
}

#[test]
fn a_slot_of_a_missing_row_is_none() {
    let market = market();
    let unknown_token = Delivery::DexBalance {
        account: alice(),
        token: TokenId(99),
        amount: 1,
    };
    let unknown_transfer = Delivery::Wallet {
        transfer: TransferId(99),
        to: alice(),
        token: market.tokens[0],
        amount: 1,
        fee: 10,
    };
    let credit = credit_of(&market, 1);
    for missing in [&unknown_token, &unknown_transfer] {
        assert_eq!(read_state(|state| Slot::of(missing, &state.store)), None);
        assert_eq!(
            read_state(|state| slots([&credit, missing], &state.store)),
            None
        );
    }
}
