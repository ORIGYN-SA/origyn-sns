use candid::Principal;
use proptest::prelude::*;

use super::*;

fn principal(len: usize, byte: u8) -> Principal {
    Principal::from_slice(&vec![byte; len])
}

fn fee(pips: u32) -> Fee {
    Fee::new(pips).unwrap()
}

const TICK_EDGES: [i32; 7] = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
const WORD_EDGES: [i16; 7] = [i16::MIN, i16::MIN + 1, -1, 0, 1, i16::MAX - 1, i16::MAX];
const POOL_EDGES: [u32; 4] = [0, 1, u32::MAX - 1, u32::MAX];
const U64_EDGES: [u64; 4] = [0, 1, u64::MAX - 1, u64::MAX];

/// Accounts in increasing order: by principal length, principal bytes, then subaccount.
fn edge_accounts() -> Vec<Account> {
    let mut one = [0u8; 32];
    one[31] = 1;
    vec![
        Account::new(principal(0, 0), None),
        Account::new(principal(0, 0), Some(one)),
        Account::new(principal(0, 0), Some([0xFF; 32])),
        Account::new(principal(1, 0), None),
        Account::new(Principal::anonymous(), None),
        Account::new(principal(1, 0xFF), Some([0xFF; 32])),
        Account::new(principal(28, 0xFF), None),
        Account::new(principal(29, 0), None),
        Account::new(principal(29, 0xFF), None),
        Account::new(principal(29, 0xFF), Some([0xFF; 32])),
    ]
}

fn assert_strictly_increasing<T: Ord + std::fmt::Debug>(values: &[T]) {
    for pair in values.windows(2) {
        assert!(pair[0] < pair[1], "{:?} !< {:?}", pair[0], pair[1]);
    }
}

#[test]
fn tick_minus_60_in_pool_7() {
    let key = TickKey::new(PoolId(7), -60);
    assert_eq!(key.0, [0x00, 0x00, 0x00, 0x07, 0x7F, 0xFF, 0xFF, 0xC4]);
    assert_eq!(key.decode(), (PoolId(7), -60));
}

#[test]
fn tick_keys_round_trip_and_sort_at_the_edges() {
    let mut keys = Vec::new();
    for pool in POOL_EDGES {
        for tick in TICK_EDGES {
            let key = TickKey::new(PoolId(pool), tick);
            assert_eq!(key.decode(), (PoolId(pool), tick));
            keys.push(key);
        }
    }
    assert_strictly_increasing(&keys);
    assert_eq!(TickKey::new(PoolId(0), i32::MIN).0, [0; 8]);
    assert_eq!(TickKey::new(PoolId(u32::MAX), i32::MAX).0, [0xFF; 8]);
    assert_eq!(TickKey::new(PoolId(0), 0).0, [0, 0, 0, 0, 0x80, 0, 0, 0]);
}

#[test]
fn word_keys_round_trip_and_sort_at_the_edges() {
    let mut keys = Vec::new();
    for pool in POOL_EDGES {
        for word in WORD_EDGES {
            let key = WordKey::new(PoolId(pool), word);
            assert_eq!(key.decode(), (PoolId(pool), word));
            keys.push(key);
        }
    }
    assert_strictly_increasing(&keys);
    assert_eq!(WordKey::new(PoolId(7), -1).0, [0, 0, 0, 7, 0x7F, 0xFF]);
    assert_eq!(WordKey::new(PoolId(0), i16::MIN).0, [0; 6]);
}

#[test]
fn principal_keys_round_trip_and_sort_like_principals() {
    let principals = [
        principal(0, 0),
        principal(1, 0),
        Principal::anonymous(),
        principal(1, 0xFF),
        principal(10, 0),
        principal(28, 0xFF),
        principal(29, 0),
        principal(29, 0xFF),
    ];
    let keys: Vec<_> = principals.iter().map(PrincipalKey::new).collect();
    for (key, p) in keys.iter().zip(&principals) {
        assert_eq!(key.decode().unwrap(), *p);
    }
    assert_strictly_increasing(&principals);
    assert_strictly_increasing(&keys);
    assert_eq!(PrincipalKey::new(&Principal::anonymous()).0[..3], [1, 4, 0]);
    assert_eq!(PrincipalKey::new(&principal(29, 0xFF)).0, {
        let mut bytes = [0xFF; 30];
        bytes[0] = 29;
        bytes
    });
}

#[test]
fn principal_key_with_a_length_above_29_is_refused() {
    for len in [30u8, 31, 200, 255] {
        let mut bytes = [0u8; 30];
        bytes[0] = len;
        assert_eq!(
            PrincipalKey(bytes).decode(),
            Err(KeyError::PrincipalTooLong { len })
        );
    }
}

#[test]
fn principal_key_with_bytes_after_the_principal_is_refused() {
    let mut key = PrincipalKey::new(&principal(3, 1));
    key.0[4] = 9;
    assert_eq!(key.decode(), Err(KeyError::PaddingNotZero));
    let mut key = PrincipalKey::new(&principal(28, 1));
    key.0[29] = 1;
    assert_eq!(key.decode(), Err(KeyError::PaddingNotZero));
}

#[test]
fn account_and_balance_keys_round_trip_and_sort_at_the_edges() {
    let accounts = edge_accounts();
    assert_strictly_increasing(&accounts);
    let keys: Vec<_> = accounts.iter().map(AccountKey::new).collect();
    assert_strictly_increasing(&keys);
    let mut balance_keys = Vec::new();
    for (account, key) in accounts.iter().zip(&keys) {
        assert_eq!(key.decode().unwrap(), *account);
        for token in POOL_EDGES {
            let balance = BalanceKey::new(account, TokenId(token));
            assert_eq!(balance.decode().unwrap(), (*account, TokenId(token)));
            balance_keys.push(balance);
        }
    }
    assert_strictly_increasing(&balance_keys);
}

#[test]
fn owner_index_keys_round_trip_and_sort_at_the_edges() {
    let mut positions = Vec::new();
    let mut transfers = Vec::new();
    for account in edge_accounts() {
        for id in U64_EDGES {
            let position = PositionOwnerKey::new(&account, PositionId(id));
            assert_eq!(position.decode().unwrap(), (account, PositionId(id)));
            positions.push(position);
            let transfer = TransferOwnerKey::new(&account, TransferId(id));
            assert_eq!(transfer.decode().unwrap(), (account, TransferId(id)));
            transfers.push(transfer);
        }
    }
    assert_strictly_increasing(&positions);
    assert_strictly_increasing(&transfers);
}

#[test]
fn account_based_keys_refuse_a_bad_principal() {
    let mut bad = [0u8; 70];
    bad[0] = 30;
    assert!(AccountKey(bad[..62].try_into().unwrap()).decode().is_err());
    assert!(BalanceKey(bad[..66].try_into().unwrap()).decode().is_err());
    assert!(PositionOwnerKey(bad).decode().is_err());
    assert!(TransferOwnerKey(bad).decode().is_err());
}

#[test]
fn pool_keys_round_trip_and_sort_at_the_edges() {
    let mut keys = Vec::new();
    for token0 in POOL_EDGES {
        for token1 in POOL_EDGES.iter().rev() {
            for pips in [0, 1, 999_998, 999_999] {
                let key = PoolKey {
                    token0: TokenId(token0),
                    token1: TokenId(*token1),
                    fee: fee(pips),
                };
                let bytes = PoolKeyBytes::new(&key);
                if token0 == *token1 {
                    assert_eq!(bytes.decode(), Err(KeyError::SameToken));
                    continue;
                }
                assert_eq!(bytes.decode().unwrap(), key);
                keys.push((key, bytes));
            }
        }
    }
    let mut by_value = keys.clone();
    by_value.sort_by_key(|(key, _)| *key);
    let mut by_bytes = keys;
    by_bytes.sort_by_key(|(_, bytes)| *bytes);
    assert_eq!(by_value, by_bytes);
}

#[test]
fn pool_key_with_a_fee_of_one_million_is_refused() {
    let mut bytes = [0u8; 12];
    bytes[3] = 1;
    bytes[8..].copy_from_slice(&1_000_000u32.to_be_bytes());
    assert_eq!(
        PoolKeyBytes(bytes).decode(),
        Err(KeyError::InvalidFee { pips: 1_000_000 })
    );
    bytes[8..].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        PoolKeyBytes(bytes).decode(),
        Err(KeyError::InvalidFee { pips: u32::MAX })
    );
}

/// All keys of one principal's accounts sit between two bounds that no other principal's
/// key falls between, so a query for one owner reads only that owner's rows.
#[test]
fn finding_16_one_principal_is_one_key_range() {
    let owner = principal(10, 7);
    let low = PositionOwnerKey(concat(&[&PrincipalKey::new(&owner).0, &[0x00; 40]]));
    let high = PositionOwnerKey(concat(&[&PrincipalKey::new(&owner).0, &[0xFF; 40]]));
    let mine = [
        Account::new(owner, None),
        Account::new(owner, Some([0xFF; 32])),
        Account::new(owner, Some([1; 32])),
    ];
    for account in mine {
        for id in U64_EDGES {
            let key = PositionOwnerKey::new(&account, PositionId(id));
            assert!(low <= key && key <= high);
        }
    }
    let others = [
        principal(10, 6),
        principal(10, 8),
        principal(9, 7),
        principal(11, 7),
        principal(0, 0),
    ];
    for other in others {
        for sub in [None, Some([0xFF; 32])] {
            for id in U64_EDGES {
                let key = PositionOwnerKey::new(&Account::new(other, sub), PositionId(id));
                assert!(key < low || key > high, "{other}");
            }
        }
    }
}

fn any_principal() -> impl Strategy<Value = Principal> {
    prop::collection::vec(any::<u8>(), 0..=29).prop_map(|bytes| Principal::from_slice(&bytes))
}

fn any_account() -> impl Strategy<Value = Account> {
    (any_principal(), any::<Option<[u8; 32]>>()).prop_map(|(owner, sub)| Account::new(owner, sub))
}

/// Bytes that are a valid principal length but may carry junk after the principal.
fn any_principal_key_bytes() -> impl Strategy<Value = [u8; 30]> {
    (0u8..=40, any::<[u8; 29]>()).prop_map(|(len, rest)| concat(&[&[len], &rest]))
}

proptest! {
    #[test]
    fn tick_key_order_is_value_order(a in any::<(u32, i32)>(), b in any::<(u32, i32)>()) {
        let ka = TickKey::new(PoolId(a.0), a.1);
        let kb = TickKey::new(PoolId(b.0), b.1);
        prop_assert_eq!(ka.cmp(&kb), a.cmp(&b));
        prop_assert_eq!(ka.decode(), (PoolId(a.0), a.1));
    }

    #[test]
    fn word_key_order_is_value_order(a in any::<(u32, i16)>(), b in any::<(u32, i16)>()) {
        let ka = WordKey::new(PoolId(a.0), a.1);
        let kb = WordKey::new(PoolId(b.0), b.1);
        prop_assert_eq!(ka.cmp(&kb), a.cmp(&b));
        prop_assert_eq!(kb.decode(), (PoolId(b.0), b.1));
    }

    #[test]
    fn account_key_order_is_value_order(a in any_account(), b in any_account()) {
        let ka = AccountKey::new(&a);
        let kb = AccountKey::new(&b);
        prop_assert_eq!(ka.cmp(&kb), a.cmp(&b));
        prop_assert_eq!(ka.decode().unwrap(), a);
    }

    #[test]
    fn balance_key_order_is_value_order(a in any_account(), b in any_account(), ta in any::<u32>(), tb in any::<u32>()) {
        let ka = BalanceKey::new(&a, TokenId(ta));
        let kb = BalanceKey::new(&b, TokenId(tb));
        prop_assert_eq!(ka.cmp(&kb), (a, ta).cmp(&(b, tb)));
        prop_assert_eq!(kb.decode().unwrap(), (b, TokenId(tb)));
    }

    #[test]
    fn owner_key_order_is_value_order(a in any_account(), b in any_account(), ia in any::<u64>(), ib in any::<u64>()) {
        let pa = PositionOwnerKey::new(&a, PositionId(ia));
        let pb = PositionOwnerKey::new(&b, PositionId(ib));
        prop_assert_eq!(pa.cmp(&pb), (a, ia).cmp(&(b, ib)));
        let ta = TransferOwnerKey::new(&a, TransferId(ia));
        let tb = TransferOwnerKey::new(&b, TransferId(ib));
        prop_assert_eq!(ta.cmp(&tb), (a, ia).cmp(&(b, ib)));
    }

    #[test]
    fn principal_key_decode_never_panics(bytes in any_principal_key_bytes()) {
        let key = PrincipalKey(bytes);
        if let Ok(p) = key.decode() {
            // Whatever decodes encodes back to the same bytes.
            prop_assert_eq!(PrincipalKey::new(&p), key);
        }
    }
}
