//! Offline side of the nginx oracle: reads the cases and the results `cargo xtask oracle` recorded
//! in `tests/oracle/*.toml` (format: `tests/oracle/README.md`). Needs no Docker.
//!
//! Today this checks that every recording is current and agrees with the case's `expect`. The
//! lexer and parser sessions add tests here that run each case's snippet through the library and
//! compare with the recorded verdict.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    nginx:     Option<String>,
    openresty: Option<String>,
    #[serde(default)]
    case:      Vec<Case>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name:      String,
    context:   String,
    snippet:   String,
    expect:    Expect,
    /// Substring that one of the recorded messages must contain.
    message:   Option<String>,
    nginx:     Option<String>,
    openresty: Option<String>,
    recorded:  Option<Recorded>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Expect {
    Ok,
    Error,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recorded {
    input:    String,
    version:  String,
    status:   Expect,
    messages: Vec<String>,
}

fn oracle_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/oracle") }

/// Every case file, parsed, with its path.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
fn case_files() -> Vec<(PathBuf, CaseFile)> {
    let mut paths: Vec<_> = fs::read_dir(oracle_dir())
        .expect("tests/oracle exists")
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).expect("readable case file");
            let file =
                toml::from_str(&text).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
            (path, file)
        })
        .collect()
}

/// The Docker image a case runs in, resolved the way `cargo xtask oracle` does it.
#[expect(clippy::panic, reason = "test helper")]
fn image(case: &Case, file: &CaseFile) -> String {
    let (nginx, openresty) = if case.nginx.is_some() || case.openresty.is_some() {
        (&case.nginx, &case.openresty)
    } else {
        (&file.nginx, &file.openresty)
    };
    match (nginx, openresty) {
        (Some(version), None) => format!("nginx:{version}-alpine"),
        (None, Some(version)) => format!("openresty/openresty:{version}-alpine"),
        _ => panic!("case {:?} needs exactly one of `nginx` and `openresty`", case.name),
    }
}

/// Must match `input_hash` in `crates/xtask/src/oracle.rs`.
fn input_hash(image: &str, context: &str, snippet: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in [image, context, snippet].join("\n").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[test]
fn there_are_cases() {
    let count: usize = case_files().iter().map(|(_, file)| file.case.len()).sum();
    assert!(count > 0, "no oracle cases in {}", oracle_dir().display());
}

#[test]
fn recordings_are_current_and_agree_with_expectations() {
    let mut problems = Vec::new();
    for (path, file) in case_files() {
        for case in &file.case {
            let what = format!("{}: {:?}", path.display(), case.name);
            let Some(recorded) = &case.recorded else {
                problems.push(format!("{what}: not recorded, run `cargo xtask oracle`"));
                continue;
            };
            let hash = input_hash(&image(case, &file), &case.context, &case.snippet);
            if recorded.input != hash {
                problems.push(format!("{what}: recording is stale, run `cargo xtask oracle`"));
                continue;
            }
            if recorded.status != case.expect {
                problems.push(format!(
                    "{what}: expects {:?}, {} says {:?}: {:?}",
                    case.expect, recorded.version, recorded.status, recorded.messages
                ));
            }
            if let Some(message) = &case.message
                && !recorded
                    .messages
                    .iter()
                    .any(|m| m.contains(message.as_str()))
            {
                problems.push(format!(
                    "{what}: no recorded message contains {message:?}: {:?}",
                    recorded.messages
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn input_hash_matches_xtask() {
    // Same value as the test in `crates/xtask/src/oracle.rs`.
    assert_eq!(input_hash("nginx:1.30-alpine", "http", "a;"), "9be7d4657a206d8d");
}
