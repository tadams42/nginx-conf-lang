//! What an edit costs on a large configuration (`architecture.md`, "Incremental computation"): a
//! synthetic 20k-line workspace, a root including 40 virtual host files, timed the way the server
//! works after every edit. It reparses the edited file, then walks the include graph over cached
//! trees, builds the `ConfigTree` and runs the correctness checks. The full reparse of every file
//! is timed too, which the server pays once. Run with
//! `cargo bench -p nginx-conf-lang --bench workspace`.

use std::fmt::Write as _;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nginx_conf_lang::config::check::Checks;
use nginx_conf_lang::config::symbols::Symbols;
use nginx_conf_lang::config::tree::ConfigTree;
use nginx_conf_lang::db::database;
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::syntax::parse;
use nginx_conf_lang::workspace::fs::MemoryFs;
use nginx_conf_lang::workspace::{Cache, Scope, ScopeKind, Workspace};

const RUNS: usize = 30;
const SITES: usize = 40;

/// One virtual host file of about 500 lines.
fn site(index: usize) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "upstream app{index} {{\n  server 127.0.0.1:{};\n  keepalive 16;\n}}\n",
        8000 + index
    );
    for server in 0..4_usize {
        let _ = writeln!(
            text,
            "server {{\n  listen 443 ssl;\n  server_name s{server}.site{index}.example;\n  \
             ssl_certificate /etc/ssl/site{index}.pem;\n  ssl_certificate_key /etc/ssl/site{index}.key;\n  \
             root /srv/site{index};\n  access_log /var/log/nginx/site{index}.log;\n  gzip on;\n  \
             client_max_body_size 10m;"
        );
        for location in 0..10_usize {
            let _ = writeln!(
                text,
                "\n  # location {location}\n  location /p{location}/ {{\n    proxy_pass \
                 http://app{index};\n    proxy_set_header Host $host;\n    proxy_set_header \
                 X-Real-IP $remote_addr;\n    proxy_read_timeout 30s;\n    proxy_buffers 8 16k;\n    \
                 add_header X-Location {location};\n    if ($request_method = POST) {{\n      \
                 return 405;\n    }}\n  }}"
            );
        }
        text.push_str("}\n\n");
    }
    text
}

fn time(mut f: impl FnMut()) -> (Duration, Duration) {
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    let pick = |q: usize| {
        times
            .get(times.len() * q / 100)
            .copied()
            .unwrap_or_default()
    };
    (pick(50), pick(90))
}

fn main() {
    let db = database();
    let mut fs = MemoryFs::new();
    let root = "events {\n  worker_connections 1024;\n}\n\nhttp {\n  include mime.types;\n  \
                sendfile on;\n  include conf.d/*.conf;\n}\n";
    fs.file("/w/nginx.conf", root);
    fs.file("/w/mime.types", "types {\n  text/html html;\n  text/css css;\n}\n");
    let sites: Vec<(PathBuf, String)> = (0..SITES)
        .map(|i| (PathBuf::from(format!("/w/conf.d/site{i:02}.conf")), site(i)))
        .collect();
    for (path, text) in &sites {
        fs.file(path, text.as_str());
    }
    let lines: usize =
        sites.iter().map(|(_, t)| t.lines().count()).sum::<usize>() + root.lines().count();
    let scope = Scope {
        dir: PathBuf::from("/w"),
        kind: ScopeKind::Folder,
        ..Scope::default()
    };
    let scopes = [scope];
    let settings = Settings::default();

    let (parse_all, _) = time(|| {
        for (_, text) in &sites {
            black_box(parse(text));
        }
    });
    let (edited, edited_p90) = time(|| {
        black_box(parse(&sites[0].1));
    });

    // The server keeps the trees of every file; a rebuild walks them again.
    let mut cache = Cache::default();
    let workspace = Workspace::build(&fs, &mut cache.sources(&fs), db, &scopes, &[]);
    let Some(graph) = workspace.graphs().first().cloned() else {
        unreachable!("the root is found");
    };
    let (graph_time, graph_p90) = time(|| {
        black_box(Workspace::build(&fs, &mut cache.sources(&fs), db, &scopes, &[]));
    });
    let (tree_time, tree_p90) = time(|| {
        black_box(ConfigTree::build(&graph, &mut cache.sources(&fs), db));
    });
    let tree = ConfigTree::build(&graph, &mut cache.sources(&fs), db);
    let (symbols_time, symbols_p90) = time(|| {
        black_box(Symbols::build(&tree, db, &Settings::default()));
    });
    let symbols = Symbols::build(&tree, db, &Settings::default());
    let (check_time, check_p90) = time(|| {
        let mut checks = Checks::new();
        checks.add_with(&tree, &symbols, db, &settings);
        black_box(checks.finish());
    });
    let errors: usize = {
        let mut checks = Checks::new();
        checks.add(&tree, db, &settings);
        checks.finish().values().map(Vec::len).sum()
    };
    let (rebuild, rebuild_p90) = time(|| {
        let workspace = Workspace::build(&fs, &mut cache.sources(&fs), db, &scopes, &[]);
        let mut checks = Checks::new();
        for graph in workspace.graphs() {
            let tree = ConfigTree::build(graph, &mut cache.sources(&fs), db);
            checks.add(&tree, db, &settings);
        }
        black_box(checks.finish());
    });
    let thousands = f64::from(u32::try_from(lines).unwrap_or(u32::MAX)) / 1000.0_f64;
    let per_k = |d: Duration| d.as_secs_f64() * 1000.0_f64 / thousands;
    println!(
        "{lines} lines in {} files, {} directives, {errors} findings, median / p90 of {RUNS} runs:",
        SITES + 2,
        tree.len()
    );
    println!("  parse every file      {parse_all:?}");
    println!("  parse one file        {edited:?} / {edited_p90:?}");
    println!("  include graph         {graph_time:?} / {graph_p90:?}");
    println!("  ConfigTree            {tree_time:?} / {tree_p90:?}");
    println!("  symbols               {symbols_time:?} / {symbols_p90:?}");
    println!("  checks                {check_time:?} / {check_p90:?}");
    println!(
        "  rebuild after an edit {rebuild:?} / {rebuild_p90:?} ({:.3} ms per 1k lines)",
        per_k(rebuild)
    );
}
