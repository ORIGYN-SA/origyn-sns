//! Every Uniswap v3 and v4 test (core and periphery) is listed in `tests/uniswap/inventory.tsv`.
//!
//! Each row's status is one of:
//! - `TODO`: not ported yet;
//! - `rust:<file from the repo root>::<fn>`, several separated by `,`: the Rust tests that port it;
//! - `na:<reason>`: why it does not apply to Swapic DEX (hooks, EVM plumbing, oracle, NFTs...).
//!
//! A row's area says which part of the build ports it. When a part is finished, its area goes
//! into `COMPLETE_AREAS`, and from then on none of its rows may stay `TODO`. Every area is
//! finished now, so no row anywhere may be `TODO`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Areas whose porting is finished.
const COMPLETE_AREAS: &[&str] = &["na", "math", "pool", "route", "ops", "impl"];

/// Every area a row may have.
const AREAS: &[&str] = &["math", "pool", "route", "ops", "impl", "na"];

struct Row {
    id: String,
    area: String,
    status: String,
    line_no: usize,
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The repository root: `backend/canisters/swapic_dex/core` is four levels down.
fn repo_root() -> PathBuf {
    crate_dir().join("../../../..")
}

fn rows() -> Vec<Row> {
    let path = crate_dir().join("tests/uniswap/inventory.tsv");
    let text = fs::read_to_string(&path).expect("read tests/uniswap/inventory.tsv");
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') || line.starts_with("id\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            cols.len(),
            8,
            "inventory line {}: expected 8 tab-separated columns",
            index + 1
        );
        rows.push(Row {
            id: cols[0].to_string(),
            area: cols[6].to_string(),
            status: cols[7].to_string(),
            line_no: index + 1,
        });
    }
    rows
}

/// True when `text` defines a function named exactly `name`.
fn defines_fn(text: &str, name: &str) -> bool {
    let pattern = format!("fn {name}");
    text.match_indices(&pattern).any(|(start, _)| {
        let rest = &text[start + pattern.len()..];
        rest.starts_with('(') || rest.starts_with('<')
    })
}

fn is_valid_rust_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[test]
fn inventory_rows_are_well_formed() {
    let rows = rows();
    assert!(rows.len() > 2500, "the inventory lost rows: {}", rows.len());
    let mut files: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut errors = Vec::new();
    for row in &rows {
        if !ids.insert(row.id.clone()) {
            errors.push(format!("{}: duplicate id", row.id));
        }
        if !AREAS.contains(&row.area.as_str()) {
            errors.push(format!("{}: unknown area {}", row.id, row.area));
        }
        if row.status == "TODO" {
            continue;
        }
        if let Some(reason) = row.status.strip_prefix("na:") {
            if reason.trim().len() < 10 {
                errors.push(format!("{}: `na:` needs a real reason", row.id));
            }
            continue;
        }
        let Some(refs) = row.status.strip_prefix("rust:") else {
            errors.push(format!(
                "{} (line {}): status must be TODO, rust:<file>::<fn> or na:<reason>",
                row.id, row.line_no
            ));
            continue;
        };
        for reference in refs.split(',') {
            let Some((file, name)) = reference.trim().rsplit_once("::") else {
                errors.push(format!("{}: `{reference}` is not <file>::<fn>", row.id));
                continue;
            };
            if !is_valid_rust_name(name) || file.is_empty() || Path::new(file).is_absolute() {
                errors.push(format!("{}: `{reference}` is not <file>::<fn>", row.id));
                continue;
            }
            let path = repo_root().join(file);
            let text = files
                .entry(path.clone())
                .or_insert_with(|| fs::read_to_string(&path).ok());
            match text {
                None => errors.push(format!("{}: file {file} does not exist", row.id)),
                Some(text) if !defines_fn(text, name) => {
                    errors.push(format!("{}: no fn {name} in {file}", row.id))
                }
                Some(_) => {}
            }
        }
    }
    assert!(
        errors.is_empty(),
        "{} inventory errors:\n{}",
        errors.len(),
        errors.join("\n")
    );
}

#[test]
fn finished_areas_have_no_todo() {
    for area in COMPLETE_AREAS {
        assert!(
            AREAS.contains(area),
            "unknown area {area} in COMPLETE_AREAS"
        );
    }
    let todo: Vec<String> = rows()
        .into_iter()
        .filter(|row| COMPLETE_AREAS.contains(&row.area.as_str()) && row.status == "TODO")
        .map(|row| format!("{} ({})", row.id, row.area))
        .collect();
    assert!(
        todo.is_empty(),
        "{} rows still TODO in finished areas:\n{}",
        todo.len(),
        todo.join("\n")
    );
}

#[test]
fn every_area_is_finished_and_no_row_is_todo() {
    let unfinished: Vec<&str> = AREAS
        .iter()
        .copied()
        .filter(|area| !COMPLETE_AREAS.contains(area))
        .collect();
    assert!(unfinished.is_empty(), "unfinished areas: {unfinished:?}");
    let todo: Vec<String> = rows()
        .into_iter()
        .filter(|row| row.status == "TODO")
        .map(|row| format!("{} ({}, line {})", row.id, row.area, row.line_no))
        .collect();
    assert!(
        todo.is_empty(),
        "{} rows still TODO:\n{}",
        todo.len(),
        todo.join("\n")
    );
}

#[test]
fn defines_fn_matches_whole_names_only() {
    let text = "#[test]\nfn swap_exact_in() {}\nfn generic<T>() {}\n";
    assert!(defines_fn(text, "swap_exact_in"));
    assert!(defines_fn(text, "generic"));
    assert!(!defines_fn(text, "swap_exact"));
    assert!(!defines_fn(text, "exact_in"));
}
