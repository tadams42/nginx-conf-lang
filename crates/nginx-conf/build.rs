//! Records the git commit the binary is built from, for `--version` (`vscode-integration.md`).
//!
//! Sets `NGINX_CONF_VERSION` to the package version followed by the commit, `0.1.0 (1e14a26b3c4d)`,
//! or to the package version alone when there is no git repository or no `git`. Never fails the
//! build.

use std::path::Path;
use std::process::Command;

/// The trimmed output of `git args`, if it ran and printed something.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn main() {
    // Rebuild when HEAD moves: `HEAD` itself, the branch it points at, and `packed-refs`. A path
    // that doesn't exist would make Cargo rerun this on every build, so only existing ones count.
    let mut watched = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in watched {
        if let Some(path) = git(&["rev-parse", "--git-path", &name])
            && Path::new(&path).exists()
        {
            println!("cargo::rerun-if-changed={path}");
        }
    }

    let version = env!("CARGO_PKG_VERSION");
    match git(&["rev-parse", "--short=12", "HEAD"]) {
        Some(commit) => println!("cargo::rustc-env=NGINX_CONF_VERSION={version} ({commit})"),
        None => println!("cargo::rustc-env=NGINX_CONF_VERSION={version}"),
    }
}
