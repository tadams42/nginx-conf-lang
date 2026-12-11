//! Checks of the generated directive database `data/nginx.json` (written by `cargo xtask gen-db`,
//! design in `docs/design/directive-db.md`).
//!
//! The facts the generator derives from the C sources are held against real nginx: the cases in
//! `tests/oracle/directive-db.toml` are named "repeat <directive>" or "context <directive> in
//! <context>", and their recorded `nginx -t` verdicts must match what `nginx.json` says.
//! `tests/oracle.rs` already checks that those recordings are current.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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

/// The `nginx.json` context for an oracle wrapper context (`tests/oracle/README.md`).
fn db_context(oracle_context: &str) -> Option<&'static str> {
    Some(match oracle_context {
        "main" => "main",
        "events" => "events",
        "http" => "http",
        "server" => "http-server",
        "location" => "http-location",
        "if" => "http-if-in-location",
        "upstream" => "http-upstream",
        "stream" => "stream",
        "stream-server" => "stream-server",
        _ => return None,
    })
}

/// `(name, context, recorded status)` of every case in `directive-db.toml`.
#[expect(clippy::expect_used, reason = "test helper")]
fn oracle_cases() -> Vec<(String, String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/oracle/directive-db.toml");
    let text = fs::read_to_string(path).expect("tests/oracle/directive-db.toml exists");
    let file: toml::Table = toml::from_str(&text).expect("valid TOML");
    file.get("case")
        .and_then(toml::Value::as_array)
        .expect("cases")
        .iter()
        .map(|case| {
            let field = |v: Option<&toml::Value>| {
                v.and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let status = case.get("recorded").and_then(|r| r.get("status"));
            (field(case.get("name")), field(case.get("context")), field(status))
        })
        .collect()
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
fn agrees_with_the_oracle() {
    let db = database();
    let cases = oracle_cases();
    assert!(!cases.is_empty());
    let mut problems = Vec::new();
    for (name, oracle_context, status) in &cases {
        let Some(context) = db_context(oracle_context) else {
            problems.push(format!("{name:?}: no nginx.json context for {oracle_context:?}"));
            continue;
        };
        let ok = status == "ok";
        if let Some(directive) = name.strip_prefix("repeat ") {
            match usable(&db, directive, context).as_slice() {
                [d] => {
                    if d["repeatable"].as_bool() != Some(ok) {
                        problems.push(format!(
                            "{name:?}: nginx says {status}, nginx.json repeatable is {}",
                            d["repeatable"]
                        ));
                    }
                }
                found => {
                    problems.push(format!(
                        "{name:?}: {} entries for {directive} in {context}",
                        found.len()
                    ));
                }
            }
        } else if let Some(rest) = name.strip_prefix("context ") {
            let directive = rest.split(" in ").next().unwrap_or_default();
            let listed = !usable(&db, directive, context).is_empty();
            if listed != ok {
                problems.push(format!(
                    "{name:?}: nginx says {status}, nginx.json lists {context}: {listed}"
                ));
            }
        } else {
            problems.push(format!("{name:?}: neither \"repeat ...\" nor \"context ...\""));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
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
