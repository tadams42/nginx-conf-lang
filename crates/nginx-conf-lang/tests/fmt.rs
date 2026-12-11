//! The formatter (`formatter.md`): fixtures for its rules, the invariants over the corpus, and a
//! property test over generated configurations.
//!
//! Each `tests/fmt/<name>.in.conf` must format to `<name>.out.conf`, byte for byte. The name
//! starts with the number of the rule in `formatter.md` it checks. Each output must also be a
//! fixed point: formatting it again changes nothing.
#![expect(clippy::unwrap_used, clippy::panic, reason = "tests")]

use std::fs;
use std::path::{Path, PathBuf};

use nginx_conf_lang::fmt::{FormatError, format};
use nginx_conf_lang::syntax::{SyntaxKind, lex, parse};
use proptest::prelude::*;
use unicode_width::UnicodeWidthStr;

fn fixture_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fmt") }

fn corpus_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus") }

#[test]
fn fixtures() {
    let mut inputs: Vec<PathBuf> = fs::read_dir(fixture_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".in.conf"))
        .collect();
    inputs.sort();
    assert!(inputs.len() >= 25, "only {} fixtures", inputs.len());
    let mut failures = Vec::new();
    for input_path in &inputs {
        let name = input_path.file_name().unwrap().to_string_lossy();
        let stem = name.trim_end_matches(".in.conf");
        let input = fs::read_to_string(input_path).unwrap();
        let expected = fs::read_to_string(fixture_dir().join(format!("{stem}.out.conf"))).unwrap();
        match format(&input) {
            Ok(output) if output == expected => {}
            Ok(output) => {
                failures.push(format!("{stem}: got\n{output}\n--- expected\n{expected}\n---"));
            }
            Err(error) => failures.push(format!("{stem}: {error}")),
        }
        for line in unjustified_long_lines(&expected) {
            failures.push(format!("{stem}: too long: {line}"));
        }
        match format(&expected) {
            Ok(again) if again == expected => {}
            Ok(again) => failures.push(format!("{stem}: output is not a fixed point:\n{again}")),
            Err(error) => failures.push(format!("{stem}: output doesn't format: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn line_endings_follow_the_first_line_break() {
    // Rule 24: CRLF everywhere when the first line break is CRLF, LF otherwise.
    assert_eq!(
        format("http {\r\nsendfile on;\n}").unwrap(),
        "http {\r\n  sendfile on;\r\n}\r\n"
    );
    assert_eq!(
        format("http {\nsendfile on;\r\n}\r\n").unwrap(),
        "http {\n  sendfile on;\n}\n"
    );
    // A line break inside a token belongs to the token and is kept, and doesn't count.
    assert_eq!(format("\r\nset $a \"x\ny\";").unwrap(), "set $a \"x\ny\";\r\n");
    assert_eq!(format("set $a \"x\ny\";\r\n").unwrap(), "set $a \"x\ny\";\r\n");
    assert_eq!(
        format("http {\r\nreturn 200 \"a\nb\";\n}").unwrap(),
        "http {\r\n  return 200 \"a\nb\";\r\n}\r\n"
    );
}

#[test]
fn whitespace_inside_tokens_and_lua_bodies_is_kept() {
    // Rules 23 and 24 are for the lines the formatter lays out: inside a quoted string or a Lua
    // body, trailing spaces and LF-only line breaks in a CRLF file are part of the value.
    let input = "http {\r\ncontent_by_lua_block {\r\n  a = 1  \r\n  b = 2\n  }\r\n\
                 return 200 \"x  \ny\";  \r\n}\r\n";
    let output = "http {\r\n  content_by_lua_block {\r\n  a = 1  \r\n  b = 2\n  }\r\n  \
                  return 200 \"x  \ny\";\r\n}\r\n";
    assert_eq!(format(input).unwrap(), output);
    assert_eq!(format(output).unwrap(), output);
}

#[test]
fn byte_order_mark_is_kept() {
    // Rule 25.
    assert_eq!(
        format("\u{feff}\n\nworker_processes  1;").unwrap(),
        "\u{feff}worker_processes 1;\n"
    );
    // Not at the start of the file, U+FEFF is part of a word, and has to stay away from the start.
    assert_eq!(format("\n\n\u{feff}daemon off;").unwrap(), "\n\u{feff}daemon off;\n");
}

#[test]
fn empty_input_stays_empty() {
    assert_eq!(format("").unwrap(), "");
    assert_eq!(format(" \n\n\t\n").unwrap(), "");
    assert_eq!(format("\u{feff}").unwrap(), "\u{feff}");
    assert_eq!(format("\n  # only a comment\n\n").unwrap(), "# only a comment\n");
}

#[test]
fn syntax_errors_are_refused() {
    for input in ["http {", "listen 80", "}", "a \"b", "a \"b\"c;", "{ }"] {
        match format(input) {
            Err(FormatError::Syntax(errors)) => assert!(!errors.is_empty(), "{input:?}"),
            other => panic!("{input:?}: {other:?}"),
        }
    }
}

/// Every configuration file under `dir`, as in `tests/corpus.rs`.
fn configs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            configs(&path, out);
        } else if !(name.starts_with("LICENSE")
            || name.starts_with("README")
            || name.ends_with(".py"))
        {
            out.push(path);
        }
    }
}

/// The lines of `output` longer than 100 columns that nothing justifies. A line may overflow when
/// it holds a comment, a block header (`{`), a raw body or part of a multi-line token, or at most
/// two arguments (a directive's name and first argument, or one argument of a wrapped
/// directive), since those can't be broken (rules 17, 18, 28, 38 and A30).
fn unjustified_long_lines(output: &str) -> Vec<String> {
    let lexed = lex(output);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(output.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |offset: usize| starts.partition_point(|&start| start <= offset) - 1;
    // Per line: whether something on it justifies a long line, and how many arguments it holds.
    let mut lines = vec![(false, 0_usize); starts.len()];
    for token in &lexed.tokens {
        let first = line_of(token.range.start);
        let last = line_of(token.range.end - 1);
        let justified = match token.kind {
            SyntaxKind::Comment | SyntaxKind::LBrace | SyntaxKind::RawBody => true,
            _ => first != last,
        };
        for line in &mut lines[first..=last] {
            line.0 |= justified;
            if matches!(token.kind, SyntaxKind::Word | SyntaxKind::QuotedString) {
                line.1 += 1;
            }
        }
    }
    output
        .lines()
        .zip(&lines)
        .filter(|(text, (justified, words))| text.width() > 100 && !justified && *words > 2)
        .map(|(text, _)| text.to_owned())
        .collect()
}

#[test]
fn corpus_formats_idempotently_within_the_width() {
    let mut paths = Vec::new();
    configs(&corpus_dir(), &mut paths);
    paths.sort();
    assert!(paths.len() > 700, "only {} corpus files", paths.len());
    let mut problems = Vec::new();
    let mut changed = 0;
    for path in &paths {
        let input = fs::read_to_string(path).unwrap();
        let output = match format(&input) {
            Ok(output) => output,
            Err(error) => {
                problems.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        changed += usize::from(output != input);
        match format(&output) {
            Ok(again) if again == output => {}
            Ok(_) => problems.push(format!("{}: not idempotent", path.display())),
            Err(error) => problems.push(format!("{}: output refused: {error}", path.display())),
        }
        if !parse(&output).errors().is_empty() {
            problems.push(format!("{}: output has syntax errors", path.display()));
        }
        for line in unjustified_long_lines(&output) {
            problems.push(format!("{}: too long: {line}", path.display()));
        }
    }
    assert!(changed > 100, "only {changed} corpus files changed");
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

/// Configurations that parse without errors, with every kind of statement, comment, blank line
/// and spacing the formatter has to handle.
fn config() -> impl Strategy<Value = String> {
    let space = prop_oneof![
        Just(" "),
        Just("  "),
        Just("\t"),
        Just("\n"),
        Just("\n\n"),
        Just(" \n  "),
        Just("\r\n"),
    ];
    let word = prop_oneof![
        Just("a".to_owned()),
        Just("listen".to_owned()),
        Just("proxy_next_upstream_timeout".to_owned()),
        Just("$host".to_owned()),
        Just("foo#bar".to_owned()),
        Just("ok}".to_owned()),
        Just("\u{4e2d}\u{6587}".to_owned()),
        "[a-z/._]{1,40}",
        Just("\"a b\"".to_owned()),
        Just("'x\ny'".to_owned()),
        Just("\"x\")".to_owned()),
        Just("b\\\nc".to_owned()),
    ];
    let comment = prop_oneof![
        Just("# c"),
        Just("#x y  "),
        Just("#"),
        Just("# a long comment")
    ];
    let piece = prop_oneof![
        4 => (word.clone(), space.clone()).prop_map(|(w, s)| format!("{w}{s}")),
        1 => (comment, space.clone()).prop_map(|(c, s)| format!("{c}\n{s}")),
    ];
    let simple = (word.clone(), prop::collection::vec(piece, 0..8), space.clone())
        .prop_map(|(name, pieces, s)| format!("{name} {}{s};{s}", pieces.concat()));
    let raw = prop_oneof![
        Just("content_by_lua_block { ngx.say(1) }\n"),
        Just("access_by_lua_block {\n    local s = [[\n]]\n  }\n"),
        Just("set_by_lua_block $v {   \n return 1\n}  # t\n"),
        Just("header_filter_by_lua_block {}"),
    ]
    .prop_map(str::to_owned);
    let leaf = prop_oneof![
        6 => simple,
        1 => raw,
        1 => Just("# own line\n".to_owned()),
        1 => Just("\n\n".to_owned()),
        1 => Just("a; # trailing\n".to_owned()),
    ];
    let statements = leaf.prop_recursive(3, 40, 8, move |inner| {
        (
            word.clone(),
            prop::collection::vec(inner, 0..6),
            space.clone(),
            prop::bool::ANY,
        )
            .prop_map(|(name, body, s, comment)| {
                let comment = if comment { "# after {\n" } else { "" };
                format!("{name} {s}{{{comment}{}}}{s}", body.concat())
            })
    });
    prop::collection::vec(statements, 0..8).prop_map(|parts| parts.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn generated_configs_format_idempotently(input in config()) {
        prop_assume!(parse(&input).errors().is_empty());
        let output = format(&input).unwrap();
        prop_assert_eq!(format(&output).unwrap(), output.clone());
        prop_assert!(unjustified_long_lines(&output).is_empty(), "{}", output);
    }
}
