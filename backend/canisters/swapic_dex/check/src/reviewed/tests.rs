use std::ffi::OsString;

use super::*;
use crate::testkit::{hash, ledger, user, TempDir};

fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| OsString::from(value))
    }
}

#[test]
fn the_default_path_is_in_the_config_directory_of_each_os() {
    let home = vars(&[
        ("HOME", "/home/a"),
        ("APPDATA", "C:\\Users\\a\\AppData\\Roaming"),
    ]);
    assert_eq!(
        default_path(Os::MacOs, &home),
        Some(PathBuf::from(
            "/home/a/Library/Application Support/swapic_dex_check/reviewed-ledgers.json"
        ))
    );
    assert_eq!(
        default_path(Os::Windows, &home),
        Some(
            PathBuf::from("C:\\Users\\a\\AppData\\Roaming")
                .join("swapic_dex_check")
                .join("reviewed-ledgers.json")
        )
    );
    assert_eq!(
        default_path(Os::Unix, &home),
        Some(PathBuf::from(
            "/home/a/.config/swapic_dex_check/reviewed-ledgers.json"
        ))
    );
    let xdg = vars(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/xdg")]);
    assert_eq!(
        default_path(Os::Unix, &xdg),
        Some(PathBuf::from("/xdg/swapic_dex_check/reviewed-ledgers.json"))
    );
}

#[test]
fn no_default_path_without_the_variables() {
    let none = vars(&[]);
    let empty = vars(&[("HOME", ""), ("APPDATA", ""), ("XDG_CONFIG_HOME", "")]);
    for os in [Os::MacOs, Os::Windows, Os::Unix] {
        assert_eq!(default_path(os, &none), None, "{os:?}");
        assert_eq!(default_path(os, &empty), None, "{os:?}");
    }
}

#[test]
fn the_current_os_is_known() {
    let expected = if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Unix
    };
    assert_eq!(Os::current(), expected);
}

#[test]
fn a_missing_file_holds_no_reviews() {
    let dir = TempDir::new("reviewed_missing");
    assert_eq!(load(&dir.path.join("none.json")), Ok(Reviewed::default()));
}

#[test]
fn saved_reviews_load_again_and_read_plainly() {
    let dir = TempDir::new("reviewed_roundtrip");
    let path = dir.path.join("deeper").join("reviewed.json");
    let mut reviewed = Reviewed::default();
    reviewed.ledgers.insert(
        ledger(1),
        LedgerValues::new(Some(hash(0x77)), vec![user(2), user(1)]),
    );
    reviewed
        .ledgers
        .insert(ledger(2), LedgerValues::new(None, Vec::new()));
    save(&path, &reviewed).unwrap();
    assert_eq!(load(&path), Ok(reviewed));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("}\n"));
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        json["ledgers"][ledger(1).to_text()],
        serde_json::json!({
            "module_hash": hash(0x77).to_string(),
            "controllers": [user(1).to_text(), user(2).to_text()],
        })
    );
    assert_eq!(
        json["ledgers"][ledger(2).to_text()]["module_hash"],
        serde_json::Value::Null
    );
}

#[test]
fn a_path_without_a_folder_creates_none() {
    let dir = TempDir::new("reviewed_existing_folder");
    let path = dir.path.join("reviewed.json");
    save(&path, &Reviewed::default()).unwrap();
    assert_eq!(load(&path), Ok(Reviewed::default()));
    // The empty path has no parent: no folder is made, and the write itself fails.
    assert_eq!(
        save(Path::new(""), &Reviewed::default()),
        Err(ReviewedError::Write {
            path: PathBuf::new(),
            message: std::fs::write("", "").unwrap_err().to_string(),
        })
    );
}

fn write(dir: &TempDir, text: &str) -> PathBuf {
    let path = dir.path.join("reviewed.json");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_file_that_is_not_json_is_refused() {
    let dir = TempDir::new("reviewed_not_json");
    let path = write(&dir, "{ not json");
    let error = load(&path).unwrap_err();
    assert!(matches!(&error, ReviewedError::Format { .. }));
    assert!(error.to_string().starts_with(&format!(
        "{} is not a file of reviewed ledgers: ",
        path.display()
    )));
}

#[test]
fn a_bad_principal_is_refused() {
    let dir = TempDir::new("reviewed_bad_principal");
    let path = write(
        &dir,
        r#"{ "ledgers": { "not-a-principal": { "module_hash": null, "controllers": [] } } }"#,
    );
    let error = load(&path).unwrap_err();
    assert_eq!(
        error,
        ReviewedError::Principal {
            path: path.clone(),
            text: "not-a-principal".to_owned()
        }
    );
    assert_eq!(
        error.to_string(),
        format!("{}: \"not-a-principal\" is not a principal", path.display())
    );

    let path = write(
        &dir,
        &format!(
            r#"{{ "ledgers": {{ "{}": {{ "module_hash": null, "controllers": ["x"] }} }} }}"#,
            ledger(1)
        ),
    );
    assert!(matches!(
        load(&path),
        Err(ReviewedError::Principal { text, .. }) if text == "x"
    ));
}

#[test]
fn a_bad_hash_is_refused() {
    let dir = TempDir::new("reviewed_bad_hash");
    let path = write(
        &dir,
        &format!(
            r#"{{ "ledgers": {{ "{}": {{ "module_hash": "abcd", "controllers": [] }} }} }}"#,
            ledger(1)
        ),
    );
    let error = load(&path).unwrap_err();
    assert_eq!(
        error,
        ReviewedError::Hash {
            path: path.clone(),
            error: HashError::Length { len: 2 }
        }
    );
    assert_eq!(
        error.to_string(),
        format!("{}: a hash has 32 bytes, not 2", path.display())
    );
}

#[test]
fn a_folder_in_place_of_the_file_cannot_be_read_or_written() {
    let dir = TempDir::new("reviewed_folder");
    let error = load(&dir.path).unwrap_err();
    assert!(matches!(&error, ReviewedError::Read { .. }));
    assert!(error
        .to_string()
        .starts_with(&format!("cannot read {}: ", dir.path.display())));

    let error = save(&dir.path, &Reviewed::default()).unwrap_err();
    assert!(matches!(&error, ReviewedError::Write { .. }));
    assert!(error
        .to_string()
        .starts_with(&format!("cannot write {}: ", dir.path.display())));
}

#[test]
fn a_file_in_place_of_the_folder_cannot_be_written() {
    let dir = TempDir::new("reviewed_file_as_folder");
    let file = write(&dir, "{}");
    let error = save(&file.join("reviewed.json"), &Reviewed::default()).unwrap_err();
    assert!(matches!(error, ReviewedError::Write { .. }));
}
