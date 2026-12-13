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

/// The lines `cargo xtask oracle` puts around a snippet for `context` (`wrapper` in
/// `crates/xtask/src/oracle.rs`, the table in `tests/oracle/README.md`).
fn wrapper(context: &str) -> Option<(&'static str, &'static str)> {
    const JS: &str =
        "load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so;";
    Some(match context {
        "main" => ("events {}", ""),
        "events" => ("events {", "}"),
        "http" => ("events {} http {", "}"),
        "server" => ("events {} http { server {", "} }"),
        "location" => ("events {} http { server { location / {", "} } }"),
        "if" => ("events {} http { server { location / { if ($uri) {", "} } } }"),
        "if-in-server" => ("events {} http { server { if ($uri) {", "} } }"),
        "limit-except" => ("events {} http { server { location / { limit_except GET {", "} } } }"),
        "upstream" => ("events {} http { upstream oracle { server 127.0.0.1:9;", "} }"),
        "stream" => ("events {} stream {", "}"),
        "stream-server" => ("events {} stream { server { listen 127.0.0.1:9;", "} }"),
        "mail" => ("events {} mail {", "}"),
        "js-main" => (const_format(JS, " events {}"), ""),
        "js-http" => (const_format(JS, " events {} http {"), "}"),
        "js-stream" => (const_format(JS, " events {} stream {"), "}"),
        "acme-issuer" => {
            (
                "load_module modules/ngx_http_acme_module.so; events {} http { resolver 127.0.0.1; \
                 acme_issuer oracle { uri https://127.0.0.1/;",
                "} }",
            )
        }
        "mail-server" => {
            (
                "events {} mail { server { listen 127.0.0.1:9; protocol smtp; auth_http 127.0.0.1:9;",
                "} }",
            )
        }
        _ => return None,
    })
}

/// `a` and `b` joined, leaked: the wrapper table hands out `&'static str`.
fn const_format(a: &str, b: &str) -> &'static str { String::leak(format!("{a}{b}")) }

/// The correctness code of an nginx message, if it has one.
fn code_of(message: &str) -> Option<&'static str> {
    [
        ("] unknown directive ", "unknown-directive"),
        (" is not allowed here", "wrong-context"),
        (" has no opening \"{\"", "block-shape"),
        (" is not terminated by \";\"", "block-shape"),
        ("] invalid number of arguments ", "arity"),
        (" directive is duplicate", "duplicate"),
        ("] invalid value ", "invalid-value"),
        (" directive invalid value", "invalid-value"),
        (" directive invalid number", "invalid-value"),
    ]
    .into_iter()
    .find(|(text, _)| message.contains(text))
    .map(|(_, code)| code)
}

/// The variable an nginx `unknown "name" variable` message names.
fn unknown_variable(message: &str) -> Option<&str> {
    message
        .strip_prefix("[emerg] unknown \"")?
        .strip_suffix("\" variable")
}

/// Where an nginx message points: the file relative to the prefix and the line, `None` for the
/// wrapper.
fn position_of(message: &str) -> Option<(String, usize)> {
    if let Some((_, rest)) = message.rsplit_once(" at snippet line ") {
        return Some(("nginx.conf".to_owned(), rest.trim().parse::<usize>().ok()? + 1));
    }
    let (_, rest) = message.rsplit_once(" in <prefix>/")?;
    let (file, line) = rest.rsplit_once(':')?;
    Some((file.to_owned(), line.trim().parse().ok()?))
}

/// The correctness errors the checks find in `config` as the root `nginx.conf` of a workspace of
/// its own, with `files` next to it: `(file, line nginx would name, code, message)`.
fn case_errors(
    config: &str, files: &BTreeMap<String, String>,
) -> Vec<(String, usize, &'static str, String)> {
    use nginx_conf_lang::config::check::Checks;
    use nginx_conf_lang::config::tree::ConfigTree;
    use nginx_conf_lang::db::database;
    use nginx_conf_lang::settings::{Settings, Severity};
    use nginx_conf_lang::workspace::fs::MemoryFs;
    use nginx_conf_lang::workspace::{Cache, Scope, Workspace};

    let mut fs = MemoryFs::new();
    fs.file("/oracle/nginx.conf", config);
    for (name, text) in files {
        fs.file(format!("/oracle/{name}"), text.as_str());
    }
    let scope = Scope {
        dir: PathBuf::from("/oracle"),
        roots: Some(vec![PathBuf::from("/oracle/nginx.conf")]),
        ..Scope::default()
    };
    let mut cache = Cache::default();
    let workspace = Workspace::build(&fs, &mut cache.sources(&fs), database(), &[scope], &[]);
    let mut checks = Checks::new();
    for graph in workspace.graphs() {
        let tree = ConfigTree::build(graph, &mut cache.sources(&fs), database());
        checks.add(&tree, database(), &Settings::default());
    }
    let mut errors = Vec::new();
    for (path, findings) in &checks.finish() {
        let name = path
            .strip_prefix("/oracle")
            .map_or_default(|p| p.display().to_string());
        let text = if name == "nginx.conf" {
            config.to_owned()
        } else {
            files.get(&name).cloned().unwrap_or_default()
        };
        for finding in findings
            .iter()
            .filter(|f| f.code.severity() == Severity::Error)
        {
            let line = header_end_line(&text, finding.range.start);
            errors.push((name.clone(), line, finding.code.name(), finding.message.clone()));
        }
    }
    errors
}

/// The line nginx names for a directive with something at byte `offset`: the line of its `;`,
/// `{` or end, where nginx is when it handles it.
fn header_end_line(text: &str, offset: usize) -> usize {
    use nginx_conf_lang::syntax::ast::{self, AstNode};
    let parse = parse(text);
    let directive = parse
        .syntax()
        .descendants()
        .filter_map(ast::Directive::cast)
        .filter(|d| {
            let range = d.syntax().text_range();
            usize::from(range.start()) <= offset && offset < usize::from(range.end())
        })
        .last();
    let end = directive.map_or(offset, |d| {
        let token = d
            .semicolon()
            .or_else(|| d.block().and_then(|b| b.l_brace()))
            .or_else(|| d.raw_block().and_then(|b| b.syntax().first_token()));
        token.map_or(offset, |t| usize::from(t.text_range().start()))
    });
    text.get(..end).unwrap_or_default().matches('\n').count() + 1
}

/// Every recorded case run through the correctness checks, as the root `nginx.conf` of a workspace
/// of its own: an error nginx reports with a correctness code must be found at its line, with
/// that code, and nothing before it in that file; an unknown variable must be found by name; a
/// configuration nginx accepts must get no correctness error.
#[test]
fn checks_agree_with_cases() {
    // Where the checks knowingly accept what nginx rejects: the database doesn't tell size from
    // offset slots, plain sizes from complex ones, or seconds from milliseconds; it knows no
    // value kind for handlers of their own (`worker_processes`); and a removed directive is the
    // `version` diagnostic's (M6), not an unknown one.
    const LENIENT: [&str; 8] = [
        "size: gigabytes",
        "size: a variable",
        "rule 6: a backslash before a newline does not continue the line",
        "msec: years",
        "msec: months",
        "sec: milliseconds",
        "context js_include in js-http",
        "context js_include in js-stream",
    ];
    let mut problems = Vec::new();
    let mut checked = 0_usize;
    for (path, file) in case_files() {
        for case in &file.case {
            let Some(recorded) = &case.recorded else {
                continue;
            };
            let what = format!("{}: {:?}", path.display(), case.name);
            let Some((prefix, suffix)) = wrapper(&case.context) else {
                problems.push(format!("{what}: unknown context {:?}", case.context));
                continue;
            };
            let snippet = case.snippet.strip_suffix('\n').unwrap_or(&case.snippet);
            let config = format!("{prefix}\n{snippet}\n{suffix}\n");
            if !parse(&config).errors().is_empty() {
                // A syntax error: the parser's tests cover it.
                continue;
            }
            let errors = case_errors(&config, &case.files);
            checked += 1_usize;
            let lenient = LENIENT.contains(&case.name.as_str());
            let emerg = recorded.messages.iter().find(|m| m.starts_with("[emerg]"));
            match emerg {
                None if !errors.is_empty() => {
                    problems.push(format!("{what}: nginx accepts it, the checks say {errors:?}"));
                }
                None => {}
                Some(message) => {
                    // nginx checks variables once the whole configuration is read, so its
                    // message names no line: the checks must name the same variable.
                    if let Some(variable) = unknown_variable(message) {
                        let quoted = format!("unknown \"{variable}\" variable");
                        let hit = errors
                            .iter()
                            .any(|(.., c, m)| *c == "unknown-variable" && m.starts_with(&quoted));
                        if !hit {
                            problems.push(format!(
                                "{what}: nginx says {message:?}, the checks say {errors:?}"
                            ));
                        }
                        continue;
                    }
                    let Some((file, line)) = position_of(message) else {
                        continue;
                    };
                    let before: Vec<_> = errors
                        .iter()
                        .filter(|(f, l, ..)| *f == file && *l < line)
                        .collect();
                    if !before.is_empty() {
                        problems.push(format!(
                            "{what}: nginx stops at {file}:{line} ({message}), the checks find \
                             {before:?} before it"
                        ));
                    }
                    let Some(code) = code_of(message) else {
                        continue;
                    };
                    // A directive nginx calls unknown in a block its module parses itself
                    // (`acme_issuer`) is one the checks know, just not there.
                    let same = |c: &str| {
                        c == code || (code == "unknown-directive" && c == "wrong-context")
                    };
                    let hit = errors
                        .iter()
                        .any(|(f, l, c, _)| *f == file && *l == line && same(c));
                    if !hit && !lenient {
                        problems.push(format!(
                            "{what}: nginx says {message:?}, the checks say {errors:?}"
                        ));
                    }
                    if hit && lenient {
                        problems.push(format!("{what}: is found now, drop it from LENIENT"));
                    }
                }
            }
        }
    }
    assert!(checked > 200_usize, "only {checked} cases checked");
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
