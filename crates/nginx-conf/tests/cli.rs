//! Command-line behaviour that `docs/design/cli.md` promises.

use std::process::{Command, Output};

#[expect(clippy::expect_used, reason = "test helper")]
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nginx-conf"))
        .args(args)
        .output()
        .expect("nginx-conf runs")
}

#[test]
fn bare_run_prints_help_and_exits_2() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(2_i32));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Usage: nginx-conf"), "{stderr}");
    for command in ["lsp", "fmt", "check", "simulate"] {
        assert!(stderr.contains(command), "help lists `{command}`: {stderr}");
    }
}

#[test]
#[expect(clippy::panic, reason = "test")]
fn version_exits_0() {
    let out = run(&["--version"]);
    assert_eq!(out.status.code(), Some(0_i32));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines();
    assert_eq!(lines.next(), Some(concat!("nginx-conf ", env!("NGINX_CONF_VERSION"))));
    // The second line is the nginx range of the embedded database (language-server.md, "Logging").
    let versions = nginx_conf_lang::db::database().nginx_versions();
    let (Some(first), Some(last)) = (versions.first(), versions.last()) else {
        panic!("the database knows nginx releases");
    };
    let range = format!("nginx {first} to {last}");
    assert_eq!(lines.next(), Some(range.as_str()));
    assert_eq!(lines.next(), None, "{stdout}");
}

#[test]
fn short_version_is_version() {
    assert_eq!(run(&["-V"]).stdout, run(&["--version"]).stdout);
    // A subcommand's version is the same.
    for args in [&["fmt", "-V"][..], &["fmt", "--version"]] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}");
        assert_eq!(out.stdout, run(&["--version"]).stdout, "{args:?}");
    }
}

#[test]
fn verbose_version_prints_the_notices() {
    // cli.md, "Licence notice": the documentation text and the crate licences.
    let out = run(&["--version", "--verbose"]);
    assert_eq!(out.status.code(), Some(0_i32));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let brief = String::from_utf8_lossy(&run(&["--version"]).stdout).into_owned();
    assert!(stdout.starts_with(&brief), "{stdout}");
    for (name, text) in [
        (
            "THIRD_PARTY_NOTICES.md",
            include_str!("../../../THIRD_PARTY_NOTICES.md"),
        ),
        (
            "THIRD_PARTY_CRATES.md",
            include_str!("../../../THIRD_PARTY_CRATES.md"),
        ),
    ] {
        assert!(stdout.contains(text), "{name} printed whole");
    }
    // Spot checks that the committed files are the real thing.
    assert!(stdout.contains("Copyright (C) 2011-2026 Nginx, Inc."));
    assert!(stdout.contains("[serde 1."), "serde among the crates");
}

#[test]
fn verbose_needs_version() {
    for args in [&["--verbose"][..], &["--version", "lsp"]] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2_i32), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn version_names_the_commit() {
    let version = env!("NGINX_CONF_VERSION");
    let commit = version
        .strip_prefix(concat!(env!("CARGO_PKG_VERSION"), " ("))
        .and_then(|rest| rest.strip_suffix(')'));
    // Built outside a git checkout, there is no commit to name.
    if std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.git")).exists() {
        let commit = commit.unwrap_or_default();
        assert_eq!(commit.len(), 12, "{version}");
        assert!(commit.bytes().all(|b| b.is_ascii_hexdigit()), "{version}");
    } else {
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }
}

#[test]
fn help_subcommand_exits_0() {
    let out = run(&["help", "fmt"]);
    assert_eq!(out.status.code(), Some(0_i32));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage: nginx-conf fmt"));
}

#[test]
fn subcommands_report_not_implemented() {
    // `fmt` and `lsp` are implemented, see `tests/fmt.rs` and `tests/lsp.rs`.
    for args in [&["check"][..], &["simulate", "http://example.com/"]] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2_i32), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("not implemented yet"), "{args:?}: {stderr}");
    }
}
