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
fn version_exits_0() {
    let out = run(&["--version"]);
    assert_eq!(out.status.code(), Some(0_i32));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim(), concat!("nginx-conf ", env!("NGINX_CONF_VERSION")));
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
