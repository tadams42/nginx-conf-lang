//! Checks of the raw generated directive database `data/nginx.json` (written by
//! `cargo xtask gen-db`, design in `docs/design/directive-db.md`). The loaded database, overlays
//! merged, is checked against the nginx oracle in `tests/db.rs`.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn crate_dir() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")) }

#[expect(clippy::expect_used, reason = "test helper")]
fn database() -> Value {
    let text =
        fs::read_to_string(crate_dir().join("data/nginx.json")).expect("data/nginx.json exists");
    serde_json::from_str(&text).expect("data/nginx.json is JSON")
}

fn directives(db: &Value) -> &[Value] { db["directives"].as_array().map_or(&[], Vec::as_slice) }

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).collect())
}

/// Current (not removed) directives named `name` that may appear in `context`.
fn usable<'a>(db: &'a Value, name: &str, context: &str) -> Vec<&'a Value> {
    directives(db)
        .iter()
        .filter(|d| d["name"] == name && d["removed"].is_null())
        .filter(|d| {
            let contexts = strings(&d["contexts"]);
            contexts.contains(&context) || contexts.contains(&"any")
        })
        .collect()
}

#[test]
fn records_its_sources() {
    let db = database();
    for source in ["nginx_org", "nginx", "njs"] {
        let commit = db["sources"][source]["commit"].as_str().unwrap_or_default();
        assert_eq!(commit.len(), 40, "sources.{source}.commit");
    }
    assert!(strings(&db["nginx_versions"]).len() > 500);
}

#[test]
fn entries_are_unique_and_sorted() {
    let db = database();
    let keys: Vec<(&str, &str)> = directives(&db)
        .iter()
        .map(|d| {
            (
                d["name"].as_str().unwrap_or_default(),
                d["module"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert!(keys.len() > 1000);
    assert!(keys.is_sorted(), "directives sorted by (name, module)");
    let unique: BTreeSet<_> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len(), "(name, module) is unique");
}

#[test]
fn versions_are_nginx_versions() {
    // `since` and friends are compared with the `version` setting, so they must never hold the
    // version numbers of separately distributed modules (njs, nginx-acme, nginx-otel).
    let db = database();
    for d in directives(&db) {
        if !d["package"].is_null() {
            assert!(
                d["since"].is_null(),
                "{} has `since` but is in {}",
                d["name"],
                d["package"]
            );
        }
    }
    let proxy_pass = usable(&db, "proxy_pass", "http-location");
    assert_eq!(proxy_pass.first().map(|d| &d["since"]), Some(&Value::from("0.1.0")));
}

/// Every handler kind `gen-db` records is in `data/handler-args.toml`, or is one of the few that
/// fit no argument kind. A new slot kind from a newer nginx fails here instead of silently getting
/// no argument kinds.
#[test]
fn every_handler_kind_has_argument_kinds() {
    const NO_KIND: [&str; 3] = ["string", "access", "mime-types"];
    let text = fs::read_to_string(crate_dir().join("data/handler-args.toml"))
        .expect("data/handler-args.toml exists");
    let table: toml::Table = toml::from_str(&text).expect("data/handler-args.toml is TOML");
    let db = database();
    let unknown: BTreeSet<&str> = directives(&db)
        .iter()
        .filter_map(|d| d["arg"].as_str())
        .filter(|arg| !table.contains_key(*arg) && !NO_KIND.contains(arg))
        .collect();
    assert!(unknown.is_empty(), "add to data/handler-args.toml: {unknown:?}");
}
