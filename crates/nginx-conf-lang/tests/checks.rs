//! The correctness checks over the vendored corpus (`tests/corpus/`). nginx runs every file in it,
//! so each correctness error is a bug in the checks or the database, unless the file needs a
//! module the database lacks: those are listed below with their reason.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use nginx_conf_lang::analysis::context::Place;
use nginx_conf_lang::code::Code;
use nginx_conf_lang::config::check::{Checks, Finding};
use nginx_conf_lang::config::tree::ConfigTree;
use nginx_conf_lang::db::{ContextSet, database};
use nginx_conf_lang::settings::{Settings, Severity};
use nginx_conf_lang::syntax::parse;
use nginx_conf_lang::workspace::fs::MemoryFs;
use nginx_conf_lang::workspace::{Cache, PathMappings, Scope, ScopeKind, Workspace};

fn corpus_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus") }

/// Every configuration file under `dir`, by path relative to it, with its text.
#[expect(clippy::expect_used, reason = "test helper")]
fn files(dir: &Path, base: &Path, out: &mut BTreeMap<PathBuf, String>) {
    for entry in fs::read_dir(dir).expect("readable corpus directory") {
        let path = entry.expect("readable directory entry").path();
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        if path.is_dir() {
            files(&path, base, out);
        } else if !(name.starts_with("LICENSE")
            || name.starts_with("README")
            || name.ends_with(".py"))
        {
            let text = fs::read_to_string(&path).expect("corpus files are UTF-8");
            out.insert(path.strip_prefix(base).unwrap_or(&path).to_path_buf(), text);
        }
    }
}

/// The checks over one corpus directory, mounted at `/c`: its roots (the `nginx.conf` found, or
/// `roots`), then every file no root reaches, in its inferred context.
fn check_dir(name: &str, roots: Option<Vec<PathBuf>>, deployed: Option<&str>) -> Vec<Finding> {
    let mut texts = BTreeMap::new();
    let dir = corpus_dir().join(name);
    files(&dir, &dir, &mut texts);
    let mut fs = MemoryFs::new();
    for (path, text) in &texts {
        fs.file(Path::new("/c").join(path), text.as_str());
    }
    let scope = Scope {
        dir: PathBuf::from("/c"),
        roots,
        mappings: PathMappings::new(deployed.map(|d| (PathBuf::from(d), PathBuf::from("/c")))),
        kind: ScopeKind::Folder,
        settings: Settings::default(),
    };
    let mut cache = Cache::default();
    let db = database();
    let workspace = Workspace::build(&fs, &mut cache.sources(&fs), db, &[scope], &[]);
    let mut checks = Checks::new();
    for graph in workspace.graphs() {
        let tree = ConfigTree::build(graph, &mut cache.sources(&fs), db);
        checks.add(&tree, db, &Settings::default());
    }
    let reached = workspace.reachable();
    for (path, text) in &texts {
        let path = Path::new("/c").join(path);
        if reached.contains(path.as_path()) {
            continue;
        }
        let parse = parse(text);
        let context = workspace.file_context(db, &path, &parse);
        checks.add(
            &ConfigTree::single(&path, &parse, context.top, db),
            db,
            &Settings::default(),
        );
    }
    errors(checks.finish())
}

fn errors(found: HashMap<PathBuf, Vec<Finding>>) -> Vec<Finding> {
    let mut out: Vec<Finding> = found
        .into_values()
        .flatten()
        .filter(|f| f.code.severity() == Severity::Error)
        .collect();
    out.sort_by(|a, b| (&a.file, a.range.start).cmp(&(&b.file, b.range.start)));
    out
}

/// The sections of a lua-nginx-module test file, each in the context the test harness puts it
/// in: `config` in a `server`, `http_config` in `http`, `main_config` and `post_main_config` at
/// the top, `stream_server_config` in a stream `server`.
fn lua_sections(text: &str) -> Vec<(usize, &'static str, String)> {
    let mut sections = Vec::new();
    let mut current: Option<(usize, &'static str, String)> = None;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let context = line
            .strip_prefix("# TEST ")
            .and_then(|rest| rest.trim_end().strip_suffix(')'))
            .and_then(|rest| rest.rsplit_once('('))
            .and_then(|(_, section)| {
                match section {
                    "config" => Some("http-server"),
                    "http_config" => Some("http"),
                    "main_config" | "post_main_config" => Some("main"),
                    "stream_server_config" => Some("stream-server"),
                    _ => None,
                }
            });
        if let Some(context) = context {
            sections.extend(current.take());
            current = Some((index + 1, context, String::new()));
        } else if let Some((_, _, body)) = &mut current {
            body.push_str(line);
        }
    }
    sections.extend(current);
    sections
}

/// `file:line: code: message` of each finding in `texts` (by path under `/c`).
fn show(findings: &[Finding], texts: &BTreeMap<PathBuf, String>) -> Vec<String> {
    findings
        .iter()
        .map(|f| {
            let relative = f.file.strip_prefix("/c").unwrap_or(&f.file).to_path_buf();
            let line = texts
                .get(&relative)
                .and_then(|t| t.get(..f.range.start))
                .map_or(0, |t| t.matches('\n').count() + 1);
            format!("{}:{line}: {}: {}", relative.display(), f.code, f.message)
        })
        .collect()
}

fn texts_of(name: &str) -> BTreeMap<PathBuf, String> {
    let mut texts = BTreeMap::new();
    let dir = corpus_dir().join(name);
    files(&dir, &dir, &mut texts);
    texts
}

/// Directives of modules the database lacks, which the corpus uses: echo-nginx-module, memc,
/// drizzle, rds-json, set-misc, srcache, redis2 and the test-only modules of lua-nginx-module's
/// suite, `ngx_brotli` in h5bp; `$TEST_NGINX_...` is a placeholder the test harness fills in.
const MISSING_MODULES: [&str; 10] = [
    "echo",
    "memc_",
    "drizzle_",
    "rds_json",
    "set_",
    "srcache_",
    "redis2_",
    "lua_fake_shm",
    "brotli_",
    "$TEST_NGINX_",
];

/// Whether `finding` is about a directive of a module the database lacks: one of
/// [`MISSING_MODULES`], or `no_error_pages`, from another module the nginx of
/// lua-nginx-module's test suite is built with.
fn missing_module(finding: &Finding) -> bool {
    let Some(name) = finding
        .message
        .strip_prefix("unknown directive \"")
        .and_then(|rest| rest.split('"').next())
    else {
        return false;
    };
    finding.code == Code::UnknownDirective
        && (MISSING_MODULES.iter().any(|m| name.starts_with(m)) || name == "no_error_pages")
}

#[test]
fn corpus_has_no_correctness_errors() {
    let mut all = Vec::new();
    for (name, roots, deployed) in [
        ("nginx", None, None),
        ("server-configs-nginx", None, Some("/etc/nginx")),
        ("debian", None, Some("/etc/nginx")),
        ("ubuntu", None, Some("/etc/nginx")),
    ] {
        let found: Vec<Finding> = check_dir(name, roots, deployed)
            .into_iter()
            .filter(|f| !missing_module(f))
            .collect();
        all.extend(
            show(&found, &texts_of(name))
                .into_iter()
                .map(|l| format!("{name}/{l}")),
        );
    }
    let texts = texts_of("nginx-tests");
    let roots: Vec<PathBuf> = texts.keys().map(|p| Path::new("/c").join(p)).collect();
    let found: Vec<Finding> = check_dir("nginx-tests", Some(roots), None)
        .into_iter()
        .filter(|f| !missing_module(f))
        .collect();
    all.extend(
        show(&found, &texts)
            .into_iter()
            .map(|l| format!("nginx-tests/{l}")),
    );
    let db = database();
    let mut sections = 0_usize;
    for (path, text) in texts_of("lua-nginx-module") {
        for (line, context, body) in lua_sections(&text) {
            // stream-lua-nginx-module, which the database lacks, provides the Lua directives of
            // a stream `server`.
            if context == "stream-server" {
                continue;
            }
            sections += 1_usize;
            let parse = parse(&body);
            let top = Place::Directives(ContextSet::from_names(&[context]).unwrap_or_default());
            let file = Path::new("/c").join(&path);
            let mut checks = Checks::new();
            checks.add(&ConfigTree::single(&file, &parse, top, db), db, &Settings::default());
            for f in errors(checks.finish())
                .iter()
                .filter(|f| !missing_module(f))
            {
                let at = line
                    + body
                        .get(..f.range.start)
                        .map_or(0, |t| t.matches('\n').count())
                    + 1;
                all.push(format!(
                    "lua-nginx-module/{}:{at}: {}: {}",
                    path.display(),
                    f.code,
                    f.message
                ));
            }
        }
    }
    assert!(sections > 3000, "only {sections} lua-nginx-module sections");
    assert!(
        all.is_empty(),
        "{} correctness errors:\n{}",
        all.len(),
        all.join("\n")
    );
}
