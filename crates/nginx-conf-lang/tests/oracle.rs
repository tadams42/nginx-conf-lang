//! Offline side of the nginx oracle: reads the cases and the results `cargo xtask oracle` recorded
//! in `tests/oracle/*.toml` (format: `tests/oracle/README.md`). Needs no Docker.
//!
//! Checks that every recording is current and agrees with the case's `expect`, and runs each
//! case's snippet through the library: the lexer must produce the tokens and errors in the case's
//! `lex` and `lex_errors`, and neither it nor the parser may report an error for a snippet nginx
//! accepts.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use nginx_conf_lang::syntax::{SyntaxKind, lex, parse};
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
    name:       String,
    context:    String,
    snippet:    String,
    expect:     Expect,
    /// Substring that one of the recorded messages must contain.
    message:    Option<String>,
    nginx:      Option<String>,
    openresty:  Option<String>,
    /// The lexer's tokens for the snippet, without whitespace and newlines (see [`render`]).
    lex:        Option<Vec<String>>,
    /// The lexer's error messages for the snippet. Leaving it out means none.
    #[serde(default)]
    lex_errors: Vec<String>,
    /// More files next to the config, by path relative to its directory.
    #[serde(default)]
    files:      BTreeMap<String, String>,
    recorded:   Option<Recorded>,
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

/// Must match `hashed_input` in `crates/xtask/src/oracle.rs`.
fn hashed_input(snippet: &str, files: &BTreeMap<String, String>) -> String {
    let mut input = snippet.to_owned();
    for (path, text) in files {
        input.push_str("\n\0file ");
        input.push_str(path);
        input.push('\n');
        input.push_str(text);
    }
    input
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
            let input = hashed_input(&case.snippet, &case.files);
            let hash = input_hash(&image(case, &file), &case.context, &input);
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

/// The tokens of `snippet` the way `lex` in a case lists them: whitespace and newlines left out,
/// `{`, `}` and `;` as themselves, everything else as `Kind text`. A text longer than 60 bytes is
/// shortened to its first 20 and its length.
fn render(snippet: &str) -> Vec<String> {
    lex(snippet)
        .tokens
        .iter()
        .filter(|token| !matches!(token.kind, SyntaxKind::Whitespace | SyntaxKind::Newline))
        .map(|token| {
            let text = token.text(snippet);
            match token.kind {
                SyntaxKind::LBrace | SyntaxKind::RBrace | SyntaxKind::Semicolon => text.to_owned(),
                SyntaxKind::Bom => "Bom".to_owned(),
                kind if text.len() > 60 => {
                    let mut head = 20;
                    while !text.is_char_boundary(head) {
                        head -= 1;
                    }
                    format!("{kind:?} {}... ({} bytes)", &text[..head], text.len())
                }
                kind => format!("{kind:?} {text}"),
            }
        })
        .collect()
}

#[test]
fn lexer_agrees_with_cases() {
    let mut problems = Vec::new();
    for (path, file) in case_files() {
        let lexical = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("lexical"));
        for case in &file.case {
            let what = format!("{}: {:?}", path.display(), case.name);
            let errors: Vec<String> = lex(&case.snippet)
                .errors
                .into_iter()
                .map(|error| error.message)
                .collect();
            if let Some(recorded) = &case.recorded
                && recorded.status == Expect::Ok
                && !errors.is_empty()
            {
                problems.push(format!("{what}: nginx accepts it, the lexer says {errors:?}"));
            }
            let Some(expected) = &case.lex else {
                if lexical {
                    problems.push(format!("{what}: no `lex` (required in lexical*.toml)"));
                }
                continue;
            };
            let tokens = render(&case.snippet);
            if &tokens != expected {
                problems.push(format!("{what}:\n  lex = {expected:?}\n  got   {tokens:?}"));
            }
            if errors != case.lex_errors {
                problems.push(format!(
                    "{what}:\n  lex_errors = {:?}\n  got          {errors:?}",
                    case.lex_errors
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// Every snippet sits on lines of its own inside the wrapper, so one nginx accepts is a complete
/// sequence of directives and must parse without errors. One nginx rejects with a syntax error
/// (`unexpected ...`, `too long ...`, a Lua block error) must not: the wrapper's next token, which
/// nginx's message may be about, is the end of the snippet's own input. In `parser.toml`, one of
/// the parser's messages must be the case's `message`.
#[test]
fn parser_agrees_with_cases() {
    const SYNTAX_ERRORS: [&str; 3] = ["] unexpected ", "] too long ", "Lua code block"];
    // Errors that depend on where lua-nginx-module's buffer sits in the file, which the lexer
    // doesn't emulate (`syntax.md`, "Raw blocks").
    const NOT_EMULATED: [&str; 1] = ["a 4096-byte long comment can fail, depending on the buffer"];
    let mut problems = Vec::new();
    for (path, file) in case_files() {
        let parser_cases = path.file_name().is_some_and(|name| name == "parser.toml");
        for case in &file.case {
            let Some(recorded) = &case.recorded else {
                continue;
            };
            let what = format!("{}: {:?}", path.display(), case.name);
            let errors = parse(&case.snippet).errors().to_vec();
            // A message about one of the case's other files (`in <prefix>/a.conf:1`) is not
            // about the snippet.
            let syntax_error = recorded.messages.iter().any(|m| {
                SYNTAX_ERRORS.iter().any(|e| m.contains(e)) && !m.contains(" in <prefix>/")
            });
            if recorded.status == Expect::Ok && !errors.is_empty() {
                problems.push(format!("{what}: nginx accepts it, the parser says {errors:?}"));
            }
            if parser_cases
                && let Some(message) = &case.message
                && !errors.iter().any(|error| &error.message == message)
            {
                problems.push(format!("{what}: the parser doesn't say {message:?}: {errors:?}"));
            }
            if syntax_error && errors.is_empty() && !NOT_EMULATED.contains(&case.name.as_str()) {
                problems.push(format!(
                    "{what}: nginx says {:?}, the parser finds nothing",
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
