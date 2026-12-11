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
    assert_eq!(stdout.trim(), concat!("nginx-conf ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn help_subcommand_exits_0() {
    let out = run(&["help", "fmt"]);
    assert_eq!(out.status.code(), Some(0_i32));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage: nginx-conf fmt"));
}

#[test]
fn subcommands_report_not_implemented() {
    // `fmt` is implemented, see `tests/fmt.rs`.
    for args in [
        &["lsp"][..],
        &["check"],
        &["simulate", "http://example.com/"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2_i32), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("not implemented yet"), "{args:?}: {stderr}");
    }
}
