//! Pools and positions through the DEX: the rules of `create_pool`; `open_position`,
//! `add_liquidity`, `remove_liquidity` and `collect_fees` by number, from a DEX balance or a
//! wallet to a DEX balance or a wallet; positions of one owner, pool and range stay apart;
//! only the owner's principal changes a position; a closed position is deleted and its number
//! never used again; minimums; one of two deposits failing sends the other back; earned fees
//! stay through adds; a paused token stops the liquidity calls of its pools only.

use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::add_liquidity::{AddLiquidityError, AddLiquidityOk};
use swapic_dex_api_canister::create_pool::CreatePoolError;
use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;
use swapic_dex_api_canister::{
    open_position, Delivery, Destination, LiquidityAmounts, LiquidityFailure, PoolKey, Source,
    WithdrawalStatus,
};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::types::PositionId;

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, sub, user, wire, with_custody, CustodyEnv, Token,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;
use crate::swapic_dex_suite::setup::trading::{
    add_args, amounts, collect_args, from_dex, from_wallet, nat, open_args, price_one, raw,
    remove_args, to_dex, to_wallet, Pool, FEE_MEDIUM,
};

/// What one account holds of a pool's two tokens, in its wallet and in its DEX balance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Holdings {
    wallet: [u128; 2],
    balance: [u128; 2],
}

fn holdings(c: &CustodyEnv, pool: &Pool, account: Account) -> Holdings {
    let tokens = [pool.token0, pool.token1];
    Holdings {
        wallet: tokens.map(|token| c.wallet(token, account)),
        balance: tokens.map(|token| c.balance(account, token)),
    }
}

fn reserves(c: &CustodyEnv, pool: &Pool) -> [u128; 2] {
    let view = c.pool_view(pool);
    [raw(&view.reserve0), raw(&view.reserve1)]
}

/// Where an amount of one token lands, by the delivery rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lands {
    Nothing,
    /// In full, in this account's DEX balance.
    Credit(Account, u128),
    /// In this wallet, after the ledger fee.
    Wallet(Account, u128),
}

/// Where `total` of `token` lands: in full in `to`'s DEX balance; in `to`'s wallet less the
/// ledger fee when above the fee, otherwise in full in `owner`'s DEX balance.
fn lands(token: Token, total: u128, to: Account, to_wallet: bool, owner: Account) -> Lands {
    match () {
        _ if total == 0 => Lands::Nothing,
        _ if !to_wallet => Lands::Credit(to, total),
        _ if total > token.fee => Lands::Wallet(to, total - token.fee),
        _ => Lands::Credit(owner, total),
    }
}

/// Checks that `deliveries` are `landings` (token0's, then token1's), all to one account, and
/// returns what that account holds after them, from `before`.
fn delivered(
    pool: &Pool,
    deliveries: &[Delivery],
    landings: [Lands; 2],
    before: Holdings,
) -> Holdings {
    let mut after = before;
    let mut rest = deliveries.iter();
    for (i, (token, landing)) in [pool.token0, pool.token1]
        .into_iter()
        .zip(landings)
        .enumerate()
    {
        match landing {
            Lands::Nothing => {}
            Lands::Credit(account, amount) => {
                after.balance[i] += amount;
                let Some(Delivery::DexBalance(credit)) = rest.next() else {
                    panic!("no credit of {amount} in {deliveries:?}");
                };
                assert_eq!(credit.account, wire(account));
                assert_eq!((credit.token, raw(&credit.amount)), (token.ledger, amount));
            }
            Lands::Wallet(account, amount) => {
                after.wallet[i] += amount;
                let Some(Delivery::Wallet(withdrawal)) = rest.next() else {
                    panic!("no withdrawal of {amount} in {deliveries:?}");
                };
                assert_eq!(withdrawal.to, wire(account));
                assert_eq!(
                    (withdrawal.token, raw(&withdrawal.amount)),
                    (token.ledger, amount)
                );
                assert_eq!(raw(&withdrawal.fee), token.fee);
                assert!(
                    matches!(withdrawal.status, WithdrawalStatus::Completed { .. }),
                    "{withdrawal:?}"
                );
            }
        }
    }
    assert!(rest.next().is_none(), "more deliveries: {deliveries:?}");
    after
}

/// Puts `desired` of the pool's tokens where `owner` pays from: its DEX balance, or its wallet
/// with the DEX allowed to take them.
fn fund(c: &CustodyEnv, pool: &Pool, owner: Account, wallet_source: bool, desired: [u128; 2]) {
    for (token, amount) in [(pool.token0, desired[0]), (pool.token1, desired[1])] {
        if wallet_source {
            c.ready_to_deposit(token, owner, amount);
        } else {
            c.deposit_ok(token, owner, amount);
        }
    }
}

/// Funds `owner` with `desired`, runs `add` (an open or an add) from that source, and checks
/// what moved: the pool took the amounts the reply names; a DEX balance paid just those, a
/// wallet paid the desired amounts and their fees and got the unused back by the delivery rule.
fn add_from(
    c: &CustodyEnv,
    pool: &Pool,
    owner: Account,
    wallet_source: bool,
    desired: [u128; 2],
    add: impl FnOnce(Source) -> open_position::Response,
) -> AddLiquidityOk {
    fund(c, pool, owner, wallet_source, desired);
    let (before, reserves_before) = (holdings(c, pool, owner), reserves(c, pool));
    let source = match wallet_source {
        true => from_wallet(owner),
        false => from_dex(owner),
    };
    let ok = add(source).unwrap_or_else(|error| panic!("the add failed: {error:?}"));
    let used = [raw(&ok.amount0), raw(&ok.amount1)];
    let tokens = [pool.token0, pool.token1];
    let mut paid = before;
    let expected = if wallet_source {
        for i in 0..2 {
            paid.wallet[i] -= desired[i] + tokens[i].fee;
        }
        let unused = [0, 1].map(|i| lands(tokens[i], desired[i] - used[i], owner, true, owner));
        delivered(pool, &ok.refunds, unused, paid)
    } else {
        assert_eq!(ok.refunds, vec![]);
        for i in 0..2 {
            paid.balance[i] -= used[i];
        }
        paid
    };
    assert_eq!(holdings(c, pool, owner), expected);
    let taken = [0, 1].map(|i| reserves_before[i] + used[i]);
    assert_eq!(reserves(c, pool), taken);
    ok
}

/// Checks that a removal or a collection delivered `totals` to `owner` by the delivery rule,
/// from `before`, and that the pool gave exactly that.
fn took_out(
    c: &CustodyEnv,
    pool: &Pool,
    owner: Account,
    to_wallet: bool,
    totals: [u128; 2],
    deliveries: &[Delivery],
    (before, reserves_before): (Holdings, [u128; 2]),
) {
    let tokens = [pool.token0, pool.token1];
    let landings = [0, 1].map(|i| lands(tokens[i], totals[i], owner, to_wallet, owner));
    assert_eq!(
        holdings(c, pool, owner),
        delivered(pool, deliveries, landings, before)
    );
    let given = [0, 1].map(|i| reserves_before[i] - totals[i]);
    assert_eq!(reserves(c, pool), given);
}

fn destination(owner: Account, wallet: bool) -> Destination {
    match wallet {
        true => to_wallet(owner),
        false => to_dex(owner),
    }
}

/// The kind of event `id`.
fn kind_of(c: &CustodyEnv, id: u64) -> EventKind {
    c.events_since(id).remove(0).kind
}

#[test]
fn create_pool_follows_its_rules_and_shows_the_new_pool() {
    with_custody(|c| {
        let pool = Pool::new(c.fake, c.fake_other, FEE_MEDIUM);
        let creator = bob().owner;
        let refused = |caller: Principal, key: PoolKey, price: Nat| {
            let reply = c.moves_nothing(|| c.create_pool_as(caller, key, price));
            reply.expect_err("the pool was created")
        };
        let PoolKey {
            token0,
            token1,
            fee,
        } = pool.key;
        let unsorted = PoolKey {
            token0: token1,
            token1: token0,
            fee,
        };
        assert_eq!(
            refused(creator, unsorted, price_one()),
            CreatePoolError::TokensOutOfOrderOrEqual {
                token0: token1,
                token1: token0
            }
        );
        let equal = PoolKey {
            token1: token0,
            ..pool.key
        };
        assert_eq!(
            refused(creator, equal, price_one()),
            CreatePoolError::TokensOutOfOrderOrEqual {
                token0,
                token1: token0
            }
        );
        let tier = PoolKey {
            fee: 2_500,
            ..pool.key
        };
        assert_eq!(
            refused(creator, tier, price_one()),
            CreatePoolError::FeeTierNotFound { fee: 2_500 }
        );
        let unapproved = user(77);
        let (low, high) = match unapproved > token0 {
            true => (token0, unapproved),
            false => (unapproved, token0),
        };
        let stranger = PoolKey {
            token0: low,
            token1: high,
            fee,
        };
        assert_eq!(
            refused(creator, stranger, price_one()),
            CreatePoolError::TokenNotApproved { token: unapproved }
        );
        // The price range of the engine: [MIN_SQRT_PRICE, MAX_SQRT_PRICE).
        let min = 4_295_128_739u128;
        let max: Nat = "1461446703485210103287273052203988822378723970342"
            .parse()
            .unwrap();
        let huge = nat(u128::MAX) * nat(u128::MAX) * nat(u128::MAX);
        for price in [nat(0), nat(min - 1), max, huge] {
            assert_eq!(
                refused(creator, pool.key, price.clone()),
                CreatePoolError::InvalidSqrtPrice {
                    sqrt_price_x96: price
                }
            );
        }
        assert_eq!(
            refused(Principal::anonymous(), pool.key, price_one()),
            CreatePoolError::AnonymousCaller
        );

        // Price 4: the square root is 2.
        let start = c.event_count();
        let view = c
            .create_pool_as(creator, pool.key, nat(2 << 96))
            .expect("the pool was not created");
        assert_eq!((view.pool_id, view.pool), (0, pool.key));
        assert_eq!(
            (view.sqrt_price_x96.clone(), view.tick),
            (nat(2 << 96), 13_863)
        );
        assert_eq!(view.tick_spacing, 60);
        assert_eq!((raw(&view.liquidity), raw(&view.reserve0)), (0, 0));
        assert_eq!(view.created_event, start);
        assert_eq!(c.pool_view(&pool), view);
        assert_eq!(c.pools(), vec![view.clone()]);
        let created = c.events_since(start);
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].caller, creator);
        let EventKind::PoolCreated {
            pool: id,
            token0: id0,
            token1: id1,
            fee: tier,
            tick_spacing,
            tick,
            ..
        } = created[0].kind.clone()
        else {
            panic!("not PoolCreated: {:?}", created[0].kind);
        };
        assert_eq!(id.0, 0);
        assert_eq!(
            (id0, id1),
            (c.token_id(pool.token0), c.token_id(pool.token1))
        );
        assert_eq!(
            (tier.pips(), tick_spacing.get(), tick),
            (FEE_MEDIUM, 60, 13_863)
        );

        assert_eq!(
            refused(creator, pool.key, price_one()),
            CreatePoolError::PoolAlreadyInitialized { pool_id: 0 }
        );
        // The same pair on another tier is another pool.
        let other = Pool::new(c.fake, c.fake_other, 500);
        let second = c.create_pool_as(creator, other.key, price_one()).unwrap();
        assert_eq!(second.pool_id, 1);
        assert_eq!(c.pools(), vec![view, second]);
    });
}

#[test]
fn a_position_opens_adds_collects_and_removes_by_number_in_every_mode() {
    with_custody(|c| {
        // The real ICRC ledger and a fake one, so the two fees differ. The position of each
        // mode is the pool's only liquidity, so it earns every fee.
        let pool = c.create_pool(c.icrc, c.fake, FEE_MEDIUM);
        let modes = [(false, false), (false, true), (true, false), (true, true)];
        for (n, (wallet_source, wallet_destination)) in (1..).zip(modes) {
            let owner = sub(user(1), n);
            let ticks = (-600, 1_200);
            let opened = add_from(c, &pool, owner, wallet_source, [100_000_000; 2], |from| {
                let args = open_args(&pool, ticks, amounts(100_000_000, 100_000_000), from);
                c.open_position(owner.owner, &args)
            });
            let id = opened.position_id;
            assert_eq!(opened.liquidity, opened.liquidity_added);
            assert_eq!(
                (raw(&opened.tokens_owed0), raw(&opened.tokens_owed1)),
                (0, 0)
            );
            assert!(matches!(
                kind_of(c, opened.event_id),
                EventKind::LiquidityAdded(_)
            ));
            let view = c.position(id).expect("the position is open");
            assert_eq!((view.owner, view.pool), (wire(owner), pool.key));
            assert_eq!((view.tick_lower, view.tick_upper), ticks);
            assert_eq!(view.liquidity, opened.liquidity);

            let added = add_from(c, &pool, owner, wallet_source, [50_000_000; 2], |from| {
                let args = add_args(id, amounts(50_000_000, 50_000_000), from);
                c.add_liquidity(owner.owner, &args)
            });
            assert_eq!(added.position_id, id);
            let liquidity = raw(&opened.liquidity) + raw(&added.liquidity_added);
            assert_eq!(raw(&added.liquidity), liquidity);

            // Swaps both ways: 0.3% of 10,000,000 is above either ledger fee.
            c.move_price(&pool, pool.token0, 10_000_000);
            c.move_price(&pool, pool.token1, 10_000_000);
            let earned = c.position(id).unwrap();
            let owed = [raw(&earned.tokens_owed0), raw(&earned.tokens_owed1)];
            assert!(owed.iter().all(|fees| *fees > 10_000), "{owed:?}");

            let to = destination(owner, wallet_destination);
            let before = (holdings(c, &pool, owner), reserves(c, &pool));
            let collected = c.collect_fees(owner.owner, &collect_args(id, to.clone()));
            let collected = collected.expect("the collection failed");
            assert_eq!([raw(&collected.fees0), raw(&collected.fees1)], owed);
            took_out(
                c,
                &pool,
                owner,
                wallet_destination,
                owed,
                &collected.deliveries,
                before,
            );
            assert!(matches!(
                kind_of(c, collected.event_id),
                EventKind::FeesCollected(_)
            ));
            let view = c.position(id).unwrap();
            assert_eq!((raw(&view.tokens_owed0), raw(&view.tokens_owed1)), (0, 0));

            let half = liquidity / 2;
            let before = (holdings(c, &pool, owner), reserves(c, &pool));
            let removed = c.remove_liquidity(owner.owner, &remove_args(id, Some(half), to.clone()));
            let removed = removed.expect("the removal failed");
            assert_eq!(raw(&removed.liquidity_removed), half);
            assert_eq!(raw(&removed.liquidity), liquidity - half);
            assert!(!removed.closed);
            let totals = [
                raw(&removed.amount0) + raw(&removed.fees0),
                raw(&removed.amount1) + raw(&removed.fees1),
            ];
            took_out(
                c,
                &pool,
                owner,
                wallet_destination,
                totals,
                &removed.deliveries,
                before,
            );
            assert!(matches!(
                kind_of(c, removed.event_id),
                EventKind::LiquidityRemoved(_)
            ));

            // The rest closes it; the view's value is what the removal pays.
            let view = c.position(id).unwrap();
            let before = (holdings(c, &pool, owner), reserves(c, &pool));
            let removed = c.remove_liquidity(owner.owner, &remove_args(id, None, to));
            let removed = removed.expect("the removal failed");
            assert!(removed.closed);
            assert_eq!(raw(&removed.liquidity), 0);
            assert_eq!(raw(&removed.liquidity_removed), liquidity - half);
            assert_eq!(
                (&removed.amount0, &removed.amount1),
                (&view.amount0, &view.amount1)
            );
            let totals = [raw(&removed.amount0), raw(&removed.amount1)];
            took_out(
                c,
                &pool,
                owner,
                wallet_destination,
                totals,
                &removed.deliveries,
                before,
            );
            assert_eq!(c.position(id), None);
            assert_eq!(c.positions_of(owner), vec![]);
        }
    });
}

/// Opens a position of `owner` over `ticks` with `amount` of each token from its DEX balance.
fn open_from_dex(
    c: &CustodyEnv,
    pool: &Pool,
    owner: Account,
    ticks: (i32, i32),
    amount: u128,
) -> AddLiquidityOk {
    c.deposit_ok(pool.token0, owner, amount);
    c.deposit_ok(pool.token1, owner, amount);
    let args = open_args(pool, ticks, amounts(amount, amount), from_dex(owner));
    c.open_position(owner.owner, &args)
        .expect("the position did not open")
}

fn ids(views: &[swapic_dex_api_canister::PositionView]) -> Vec<u64> {
    views.iter().map(|view| view.position_id).collect()
}

#[test]
fn two_positions_of_one_owner_pool_and_range_stay_separate() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let first = open_from_dex(c, &pool, owner, (-600, 600), 10_000_000);
        let second = open_from_dex(c, &pool, owner, (-600, 600), 30_000_000);
        assert_eq!(second.position_id, first.position_id + 1);
        assert_eq!(raw(&second.liquidity), raw(&second.liquidity_added));
        assert!(raw(&second.liquidity) > 2 * raw(&first.liquidity));
        assert_eq!(
            ids(&c.positions_of(owner)),
            vec![first.position_id, second.position_id]
        );

        c.move_price(&pool, pool.token0, 1_000_000);
        c.move_price(&pool, pool.token1, 1_000_000);
        let [a, b] = [first.position_id, second.position_id].map(|id| c.position(id).unwrap());
        // Each earned by its own liquidity: the second about three times the first.
        let (owed_a, owed_b) = (raw(&a.tokens_owed0), raw(&b.tokens_owed0));
        assert!(owed_a > 0 && owed_b > 2 * owed_a, "{owed_a} and {owed_b}");
        assert_eq!(
            (a.liquidity.clone(), b.liquidity.clone()),
            (first.liquidity, second.liquidity)
        );

        // Collecting one leaves the other as it was.
        let collected = c
            .collect_fees(owner.owner, &collect_args(a.position_id, to_dex(owner)))
            .unwrap();
        assert_eq!(
            (&collected.fees0, &collected.fees1),
            (&a.tokens_owed0, &a.tokens_owed1)
        );
        assert_eq!(c.position(b.position_id).as_ref(), Some(&b));
        // Removing the other closes only it.
        let removed = c
            .remove_liquidity(
                owner.owner,
                &remove_args(b.position_id, None, to_dex(owner)),
            )
            .unwrap();
        assert!(removed.closed);
        assert_eq!(
            (&removed.fees0, &removed.fees1),
            (&b.tokens_owed0, &b.tokens_owed1)
        );
        assert_eq!(ids(&c.positions_of(owner)), vec![a.position_id]);
        assert_eq!(c.position(a.position_id).unwrap().liquidity, a.liquidity);
    });
}

#[test]
fn only_the_owners_principal_changes_a_position() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = sub(alice().owner, 1);
        let id = open_from_dex(c, &pool, owner, (-600, 600), 1_000_000).position_id;
        c.deposit_ok(pool.token0, bob(), 1_000);
        c.deposit_ok(pool.token1, bob(), 1_000);
        let not_owner = LiquidityFailure::NotOwner {
            position_id: id,
            owner: wire(owner),
        };
        let add = add_args(id, amounts(1_000, 1_000), from_dex(bob()));
        assert_eq!(
            c.moves_nothing(|| c.add_liquidity(bob().owner, &add)),
            Err(AddLiquidityError::Rejected(not_owner.clone()))
        );
        let remove = remove_args(id, None, to_dex(bob()));
        assert_eq!(
            c.moves_nothing(|| c.remove_liquidity(bob().owner, &remove)),
            Err(not_owner.clone())
        );
        let collect = collect_args(id, to_dex(bob()));
        assert_eq!(
            c.moves_nothing(|| c.collect_fees(bob().owner, &collect)),
            Err(not_owner)
        );
        let unknown = collect_args(id + 1, to_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.collect_fees(owner.owner, &unknown)),
            Err(LiquidityFailure::PositionNotFound {
                position_id: id + 1
            })
        );

        // The owner's principal adds from another subaccount; the owner stays.
        let other = sub(alice().owner, 2);
        c.deposit_ok(pool.token0, other, 1_000);
        c.deposit_ok(pool.token1, other, 1_000);
        let add = add_args(id, amounts(1_000, 1_000), from_dex(other));
        let added = c
            .add_liquidity(other.owner, &add)
            .expect("the owner's add failed");
        assert_eq!(added.position_id, id);
        assert_eq!(c.position(id).unwrap().owner, wire(owner));
        assert_eq!(c.balance(other, pool.token0), 1_000 - raw(&added.amount0));
        // And removes it all to another account's DEX balance.
        let removed = c
            .remove_liquidity(owner.owner, &remove_args(id, None, to_dex(bob())))
            .expect("the owner's removal failed");
        assert_eq!(
            c.balance(bob(), pool.token0),
            1_000 + raw(&removed.amount0) + raw(&removed.fees0)
        );
        assert_eq!(c.positions_of(owner), vec![]);
    });
}

#[test]
fn a_closed_position_is_deleted_and_its_number_never_used_again() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let id = open_from_dex(c, &pool, owner, (-600, 600), 1_000_000).position_id;
        let removed = c
            .remove_liquidity(owner.owner, &remove_args(id, None, to_dex(owner)))
            .unwrap();
        assert!(removed.closed);
        assert_eq!(c.position(id), None);
        let rows = c.snapshot().positions;
        assert!(
            rows.iter().all(|(row, _)| *row != PositionId(id)),
            "{rows:?}"
        );

        let gone = LiquidityFailure::PositionNotFound { position_id: id };
        let add = add_args(id, amounts(1_000, 1_000), from_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.add_liquidity(owner.owner, &add)),
            Err(AddLiquidityError::Rejected(gone.clone()))
        );
        let remove = remove_args(id, None, to_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.remove_liquidity(owner.owner, &remove)),
            Err(gone.clone())
        );
        let collect = collect_args(id, to_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.collect_fees(owner.owner, &collect)),
            Err(gone)
        );
        // The same owner, pool and range get a new number.
        let again = open_from_dex(c, &pool, owner, (-600, 600), 1_000_000);
        assert_eq!(again.position_id, id + 1);
        assert_eq!(ids(&c.positions_of(owner)), vec![id + 1]);
    });
}

#[test]
fn minimums_refuse_before_any_deposit_and_count_what_lands() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let ticks = (-600, 1_200);
        fund(c, &pool, owner, true, [1_000_000; 2]);
        let wanted = LiquidityAmounts {
            amount1_min: nat(1_000_000),
            ..amounts(1_000_000, 1_000_000)
        };
        let args = open_args(&pool, ticks, wanted, from_wallet(owner));
        let reply = c.moves_nothing(|| c.open_position(owner.owner, &args));
        let Err(AddLiquidityError::Rejected(LiquidityFailure::PriceSlippageCheck {
            amount0,
            amount1,
            amount0_min,
            amount1_min,
        })) = reply
        else {
            panic!("not refused on its minimum: {reply:?}");
        };
        assert!(raw(&amount1) < 1_000_000);
        assert_eq!((amount0_min, amount1_min), (nat(0), nat(1_000_000)));
        // Minimums at the amounts it uses pass.
        let exact = LiquidityAmounts {
            amount0_min: amount0.clone(),
            amount1_min: amount1.clone(),
            ..amounts(1_000_000, 1_000_000)
        };
        let args = open_args(&pool, ticks, exact, from_wallet(owner));
        let opened = c
            .open_position(owner.owner, &args)
            .expect("the open failed");
        assert_eq!((opened.amount0, opened.amount1), (amount0, amount1));

        // A removal to a wallet counts what lands there, after the fee.
        let id = opened.position_id;
        let view = c.position(id).unwrap();
        let landing = [
            raw(&view.amount0) - pool.token0.fee,
            raw(&view.amount1) - pool.token1.fee,
        ];
        for extra in [[1, 0], [0, 1]] {
            let args = RemoveLiquidityArgs {
                amount0_min: nat(landing[0] + extra[0]),
                amount1_min: nat(landing[1] + extra[1]),
                ..remove_args(id, None, to_wallet(owner))
            };
            let reply = c.moves_nothing(|| c.remove_liquidity(owner.owner, &args));
            assert!(
                matches!(reply, Err(LiquidityFailure::PriceSlippageCheck { .. })),
                "{reply:?}"
            );
        }
        let wallets = [c.wallet(pool.token0, owner), c.wallet(pool.token1, owner)];
        let args = RemoveLiquidityArgs {
            amount0_min: nat(landing[0]),
            amount1_min: nat(landing[1]),
            ..remove_args(id, None, to_wallet(owner))
        };
        let removed = c
            .remove_liquidity(owner.owner, &args)
            .expect("the removal failed");
        assert!(removed.closed);
        assert_eq!(c.wallet(pool.token0, owner), wallets[0] + landing[0]);
        assert_eq!(c.wallet(pool.token1, owner), wallets[1] + landing[1]);
    });
}

/// The one refund of `refunds`: `token`'s deposit back to `owner`'s wallet, less the fee.
fn sent_back(refunds: &[Delivery], token: Token, owner: Account, amount: u128) {
    let [Delivery::Wallet(withdrawal)] = refunds else {
        panic!("not one withdrawal: {refunds:?}");
    };
    assert_eq!(
        (withdrawal.token, withdrawal.to.clone()),
        (token.ledger, wire(owner))
    );
    assert_eq!(raw(&withdrawal.amount), amount - token.fee);
    assert!(
        matches!(withdrawal.status, WithdrawalStatus::Completed { .. }),
        "{withdrawal:?}"
    );
}

#[test]
fn one_of_two_deposits_failing_sends_the_other_back() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let (first, second) = (pool.token0, pool.token1);
        let owner = alice();
        let amount = 1_000_000;
        let args = open_args(
            &pool,
            (-600, 600),
            amounts(amount, amount),
            from_wallet(owner),
        );
        let wallets = || [c.wallet(first, owner), c.wallet(second, owner)];

        // The ledger refuses the second deposit.
        fund(c, &pool, owner, true, [amount; 2]);
        let before = wallets();
        let refusal = TransferFromError::InsufficientFunds { balance: nat(0) };
        c.fake_ledger(second)
            .fail_next(Method::TransferFrom, refusal.clone(), 1);
        let reply = c.open_position(owner.owner, &args);
        let Err(AddLiquidityError::DepositFailed {
            token,
            error,
            refunds,
        }) = reply
        else {
            panic!("not DepositFailed: {reply:?}");
        };
        assert_eq!((token, error), (second.ledger, refusal));
        sent_back(&refunds, first, owner, amount);
        assert_eq!(wallets(), [before[0] - 2 * first.fee, before[1]]);

        // The DFINITY ledger is stopped: its deposit surely did not run, and the other one
        // goes back.
        fund(c, &pool, owner, true, [amount; 2]);
        let before = wallets();
        let (stopped, other) = (c.fake, pool.other(c.fake));
        c.stop_ledger(stopped);
        let reply = c.open_position(owner.owner, &args);
        c.start_ledger(stopped);
        let Err(AddLiquidityError::LedgerCallFailed { token, refunds, .. }) = reply else {
            panic!("not LedgerCallFailed: {reply:?}");
        };
        assert_eq!(token, stopped.ledger);
        sent_back(&refunds, other, owner, amount);
        let paid = |token: Token| if token == other { 2 * token.fee } else { 0 };
        assert_eq!(
            wallets(),
            [before[0] - paid(first), before[1] - paid(second)]
        );

        // One answer is lost after its ledger took the deposit: the other deposit goes back at
        // once, the lost one when the settle timer finds it.
        fund(c, &pool, owner, true, [amount; 2]);
        let before = wallets();
        c.lose_next_ledger_reply(1);
        let reply = c.open_position(owner.owner, &args);
        let Err(AddLiquidityError::DepositPending {
            transfer_ids,
            refunds,
        }) = reply
        else {
            panic!("not DepositPending: {reply:?}");
        };
        let [lost] = transfer_ids[..] else {
            panic!("not one lost deposit: {transfer_ids:?}");
        };
        let lost_token = c.transfer(lost).expect("the lost deposit is open").token;
        let other = if lost_token == first.ledger {
            second
        } else {
            first
        };
        sent_back(&refunds, other, owner, amount);
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(
            wallets(),
            [before[0] - 2 * first.fee, before[1] - 2 * second.fee]
        );

        assert_eq!(c.positions_of(owner), vec![]);
        assert_eq!(reserves(c, &pool), [0, 0]);
        assert_eq!([c.balance(owner, first), c.balance(owner, second)], [0, 0]);
    });
}

#[test]
fn earned_fees_stay_on_the_position_through_adds_and_collect_or_remove_pays_them() {
    with_custody(|c| {
        let pool = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let owner = alice();
        let id = open_from_dex(c, &pool, owner, (-600, 600), 10_000_000).position_id;
        c.move_price(&pool, pool.token0, 1_000_000);
        c.move_price(&pool, pool.token1, 1_000_000);
        let earned = c.position(id).unwrap();
        let owed = (earned.tokens_owed0.clone(), earned.tokens_owed1.clone());
        assert!(raw(&owed.0) > 0 && raw(&owed.1) > 0, "{owed:?}");

        c.deposit_ok(pool.token0, owner, 1_000_000);
        c.deposit_ok(pool.token1, owner, 1_000_000);
        let add = add_args(id, amounts(1_000_000, 1_000_000), from_dex(owner));
        let added = c.add_liquidity(owner.owner, &add).expect("the add failed");
        assert_eq!((added.tokens_owed0, added.tokens_owed1), owed.clone());
        let kept = c.position(id).unwrap();
        assert_eq!((kept.tokens_owed0, kept.tokens_owed1), owed.clone());

        let before = [c.balance(owner, pool.token0), c.balance(owner, pool.token1)];
        let collected = c
            .collect_fees(owner.owner, &collect_args(id, to_dex(owner)))
            .unwrap();
        assert_eq!((collected.fees0, collected.fees1), owed.clone());
        assert_eq!(
            [c.balance(owner, pool.token0), c.balance(owner, pool.token1)],
            [before[0] + raw(&owed.0), before[1] + raw(&owed.1)]
        );

        c.move_price(&pool, pool.token0, 1_000_000);
        c.move_price(&pool, pool.token1, 1_000_000);
        let view = c.position(id).unwrap();
        assert!(raw(&view.tokens_owed0) > 0 && raw(&view.tokens_owed1) > 0);
        let removed = c
            .remove_liquidity(owner.owner, &remove_args(id, None, to_dex(owner)))
            .unwrap();
        assert_eq!(
            (&removed.fees0, &removed.fees1),
            (&view.tokens_owed0, &view.tokens_owed1)
        );
        assert_eq!(
            (&removed.amount0, &removed.amount1),
            (&view.amount0, &view.amount1)
        );
    });
}

#[test]
fn a_paused_token_stops_every_liquidity_call_in_its_pools_only() {
    with_custody(|c| {
        let stopped = c.create_pool(c.fake, c.fake_other, FEE_MEDIUM);
        let free = c.create_pool(c.fake, c.icrc, FEE_MEDIUM);
        let owner = alice();
        let held = open_from_dex(c, &stopped, owner, (-600, 600), 1_000_000).position_id;
        let other = open_from_dex(c, &free, owner, (-600, 600), 1_000_000).position_id;
        for token in [c.fake, c.fake_other, c.icrc] {
            c.deposit_ok(token, owner, 1_000_000);
        }

        c.pause_token(c.fake_other, true);
        let paused = LiquidityFailure::TokenPaused {
            token: c.fake_other.ledger,
        };
        let open = open_args(
            &stopped,
            (-600, 600),
            amounts(1_000, 1_000),
            from_dex(owner),
        );
        assert_eq!(
            c.moves_nothing(|| c.open_position(owner.owner, &open)),
            Err(AddLiquidityError::Rejected(paused.clone()))
        );
        let add = add_args(held, amounts(1_000, 1_000), from_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.add_liquidity(owner.owner, &add)),
            Err(AddLiquidityError::Rejected(paused.clone()))
        );
        let collect = collect_args(held, to_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.collect_fees(owner.owner, &collect)),
            Err(paused.clone())
        );
        let remove = remove_args(held, None, to_dex(owner));
        assert_eq!(
            c.moves_nothing(|| c.remove_liquidity(owner.owner, &remove)),
            Err(paused)
        );

        // The other pool works.
        let open = open_args(&free, (-600, 600), amounts(1_000, 1_000), from_dex(owner));
        assert!(c.open_position(owner.owner, &open).is_ok());
        let add = add_args(other, amounts(1_000, 1_000), from_dex(owner));
        assert!(c.add_liquidity(owner.owner, &add).is_ok());
        let collect = collect_args(other, to_dex(owner));
        assert!(c.collect_fees(owner.owner, &collect).is_ok());
        let remove = remove_args(other, None, to_dex(owner));
        assert!(c.remove_liquidity(owner.owner, &remove).is_ok());

        c.pause_token(c.fake_other, false);
        let remove = remove_args(held, None, to_dex(owner));
        assert!(c.remove_liquidity(owner.owner, &remove).is_ok());
    });
}
