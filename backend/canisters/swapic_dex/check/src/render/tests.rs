use super::*;

fn owner() -> Principal {
    Principal::from_slice(&[0x55, 1])
}

#[test]
fn numbers_are_plain_decimal_digits() {
    assert_eq!(nat(&Nat::from(1_234_567u64)), "1234567");
    assert_eq!(int(&Int::from(-1_234_567i64)), "-1234567");
}

#[test]
fn text_is_quoted_and_escaped() {
    assert_eq!(text("a\"b\n"), "\"a\\\"b\\n\"");
}

#[test]
fn option_shows_none_or_the_value() {
    assert_eq!(option(None::<u8>, |value| value.to_string()), "none");
    assert_eq!(option(Some(7u8), |value| value.to_string()), "7");
}

#[test]
fn lists_are_bracketed() {
    assert_eq!(list(Vec::new()), "[]");
    assert_eq!(list(["a".to_owned(), "b".to_owned()]), "[a, b]");
    assert_eq!(principals(&[owner()]), format!("[{}]", owner()));
}

#[test]
fn a_default_subaccount_shows_as_the_owner_alone() {
    assert_eq!(account(owner(), None), owner().to_text());
    assert_eq!(account(owner(), Some(&[0; 32])), owner().to_text());
    assert_eq!(
        core_account(&Account::new(owner(), None)),
        owner().to_text()
    );
    let wire = WireAccount {
        owner: owner(),
        subaccount: None,
    };
    assert_eq!(wire_account(&wire), owner().to_text());
}

#[test]
fn another_subaccount_shows_in_hex_after_a_dot() {
    let expected = format!("{}.{}", owner(), "01".repeat(32));
    assert_eq!(account(owner(), Some(&[1; 32])), expected);
    assert_eq!(
        core_account(&Account::new(owner(), Some([1; 32]))),
        expected
    );
    let wire = WireAccount {
        owner: owner(),
        subaccount: Some(vec![1; 32]),
    };
    assert_eq!(wire_account(&wire), expected);
}
