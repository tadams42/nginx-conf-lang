//! The vendored corpus of real configurations in `tests/corpus/` (sources and licences in its
//! `README.md`): every file must parse without errors, into a tree that holds it byte for byte.

use std::fs;
use std::path::{Path, PathBuf};

use nginx_conf_lang::syntax::{SyntaxKind, parse};

fn corpus_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus") }

/// Every configuration file under `dir`: all files but licences, readmes and the vendoring script.
#[expect(clippy::expect_used, reason = "test helper")]
fn configs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable corpus directory") {
        let path = entry.expect("readable directory entry").path();
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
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

#[test]
fn every_corpus_file_parses_without_errors() {
    let mut paths = Vec::new();
    configs(&corpus_dir(), &mut paths);
    paths.sort();
    assert!(paths.len() > 700, "only {} corpus files", paths.len());
    let mut problems = Vec::new();
    let mut raw_blocks = 0;
    for path in &paths {
        let text = fs::read_to_string(path).expect("corpus files are UTF-8");
        let parse = parse(&text);
        if parse.syntax().to_string() != text {
            problems.push(format!("{}: the tree doesn't hold the input", path.display()));
        }
        raw_blocks += parse
            .syntax()
            .descendants()
            .filter(|node| node.kind() == SyntaxKind::RawBlock)
            .count();
        for error in parse.errors() {
            let line = text[..error.range.start].matches('\n').count() + 1;
            problems.push(format!("{}:{line}: {}", path.display(), error.message));
        }
    }
    // lua-nginx-module's tests are what exercises raw blocks.
    assert!(raw_blocks > 1000, "only {raw_blocks} raw blocks in the corpus");
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

/// A125: no file real nginx runs looks foreign, so the editor never goes quiet on one.
#[test]
fn no_corpus_file_looks_foreign() {
    let mut paths = Vec::new();
    configs(&corpus_dir(), &mut paths);
    paths.sort();
    let foreign: Vec<String> = paths
        .iter()
        .filter(|path| {
            let text = fs::read_to_string(path).expect("corpus files are UTF-8");
            nginx_conf_lang::analysis::context::foreign(&parse(&text).tree())
        })
        .map(|path| path.display().to_string())
        .collect();
    assert!(foreign.is_empty(), "{foreign:#?}");
}
