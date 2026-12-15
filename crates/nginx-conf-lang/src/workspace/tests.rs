use std::path::{Path, PathBuf};

use super::fs::MemoryFs;
use super::*;
use crate::db::{Context, TableKind, database};
use crate::syntax::parse;

fn set(names: &[&str]) -> ContextSet { ContextSet::from_names(names).unwrap() }

fn folder(dir: &str) -> Scope {
    Scope {
        dir: PathBuf::from(dir),
        kind: ScopeKind::Folder,
        ..Scope::default()
    }
}

fn build(fs: &MemoryFs, scopes: &[Scope], open: &[&str]) -> Workspace {
    let mut cache = Cache::default();
    let open: Vec<PathBuf> = open.iter().map(PathBuf::from).collect();
    Workspace::build(fs, &mut cache.sources(fs), database(), scopes, &open)
}

fn context_of(workspace: &Workspace, fs: &MemoryFs, path: &str) -> FileContext {
    let parse = parse(&fs.read(Path::new(path)).unwrap());
    workspace.file_context(database(), Path::new(path), &parse)
}

fn problems(workspace: &Workspace) -> Vec<(String, &'static str)> {
    workspace
        .graphs()
        .iter()
        .flat_map(|g| &g.problems)
        .map(|p| (p.file.display().to_string(), p.kind.code().name()))
        .collect()
}

/// A Debian-shaped tree: `sites-enabled` links into `sites-available`.
fn debian() -> MemoryFs {
    let mut fs = MemoryFs::new();
    fs.file(
        "/w/nginx.conf",
        "events {}\nhttp {\n  include conf.d/*.conf;\n  include sites-enabled/*;\n}\n",
    )
    .file("/w/conf.d/gzip.conf", "gzip on;\n")
    .file("/w/conf.d/z.conf", "include snippets/headers.conf;\n")
    .file("/w/snippets/headers.conf", "add_header X-A a;\n")
    .file("/w/snippets/ssl.conf", "ssl_protocols TLSv1.3;\n")
    .file(
        "/w/sites-available/site",
        "server {\n  include snippets/ssl.conf;\n  location / { include snippets/ssl.conf; }\n}\n",
    )
    .link("/w/sites-enabled/site", "../sites-available/site")
    .file("/w/orphan.conf", "location / { }\n");
    fs
}

#[test]
fn includes_resolve_against_the_prefix_and_follow_links() {
    let fs = debian();
    let workspace = build(&fs, &[folder("/w")], &[]);
    assert_eq!(workspace.graphs().len(), 1, "{workspace:?}");
    let graph = &workspace.graphs()[0];
    assert_eq!(graph.root.origin, Origin::Scan);
    let files: Vec<&str> = graph.files.iter().map(|f| f.to_str().unwrap()).collect();
    assert_eq!(
        files,
        [
            "/w/conf.d/gzip.conf",
            "/w/conf.d/z.conf",
            "/w/nginx.conf",
            "/w/sites-available/site",
            "/w/snippets/headers.conf",
            "/w/snippets/ssl.conf",
        ]
    );
    assert!(graph.problems.is_empty(), "{:?}", graph.problems);
    // The link's target is the file, known by its canonical path.
    let site = context_of(&workspace, &fs, "/w/sites-available/site");
    assert_eq!(site.source, ContextSource::Include);
    assert_eq!(site.top, Place::Directives(set(&["http"])));
    assert_eq!(site.roots, [PathBuf::from("/w/nginx.conf")]);
}

#[test]
fn a_file_included_from_two_places_has_both_contexts() {
    let fs = debian();
    let workspace = build(&fs, &[folder("/w")], &[]);
    let ssl = context_of(&workspace, &fs, "/w/snippets/ssl.conf");
    assert_eq!(ssl.top, Place::Directives(set(&["http-server", "http-location"])));
    let lines: Vec<(usize, Place)> = ssl
        .sites
        .iter()
        .map(|(_, s)| (s.range.start, s.place))
        .collect();
    assert_eq!(
        lines,
        [
            (11, Place::Directives(set(&["http-server"]))),
            (53, Place::Directives(set(&["http-location"]))),
        ]
    );
    let root = context_of(&workspace, &fs, "/w/nginx.conf");
    assert_eq!(root.source, ContextSource::Root);
    assert_eq!(root.top, Place::Directives(set(&["main"])));
}

#[test]
fn missing_files_cycles_and_directories() {
    let mut fs = MemoryFs::new();
    fs.file(
        "/w/nginx.conf",
        "events {}\nhttp {\n  include missing.conf;\n  include none/*.conf;\n  include a.conf;\n  \
         include dir;\n}\n",
    )
    .file("/w/a.conf", "include b.conf;\n")
    .file("/w/b.conf", "include a.conf;\n")
    .file("/w/dir/x", "");
    let workspace = build(&fs, &[folder("/w")], &[]);
    assert_eq!(
        problems(&workspace),
        [
            ("/w/nginx.conf".to_owned(), "include-not-found"),
            ("/w/b.conf".to_owned(), "include-cycle"),
            ("/w/nginx.conf".to_owned(), "include-not-found"),
        ]
    );
    let graph = &workspace.graphs()[0];
    assert!(graph.watch.contains(Path::new("/w/missing.conf")));
    assert!(graph.watch.contains(Path::new("/w/none")));
}

#[test]
fn absolute_includes_are_mapped_or_get_one_hint() {
    let mut fs = MemoryFs::new();
    let root = "events {}\nhttp {\n  include /etc/nginx/conf.d/*.conf;\n  include /etc/nginx/x.conf;\n  \
                include /etc/nginx/mime.types;\n}\n";
    fs.file("/w/deploy/nginx.conf", root)
        .file("/w/deploy/conf.d/a.conf", "gzip on;\n")
        .file("/w/deploy/mime.types", "types { }\n");
    // Nothing of what they name is beside the root, so no mapping is guessed (A121). `x.conf` is
    // no more missing than the others: one hint for the root, nothing else.
    let mut elsewhere = MemoryFs::new();
    elsewhere
        .file("/w/deploy/nginx.conf", root)
        .file("/w/other/conf.d/a.conf", "gzip on;\n");
    let workspace = build(&elsewhere, &[folder("/w")], &[]);
    assert_eq!(
        problems(&workspace),
        [("/w/deploy/nginx.conf".to_owned(), "root-unmapped")]
    );

    let mut scope = folder("/w");
    scope.mappings = PathMappings::new([(PathBuf::from("/etc/nginx"), PathBuf::from("/w/deploy"))]);
    let workspace = build(&fs, &[scope], &[]);
    assert_eq!(
        problems(&workspace),
        [("/w/deploy/nginx.conf".to_owned(), "include-not-found")]
    );
    let graph = &workspace.graphs()[0];
    assert!(graph.files.contains(Path::new("/w/deploy/conf.d/a.conf")));
    assert!(graph.files.contains(Path::new("/w/deploy/mime.types")));
    assert_eq!(graph.assumed, None);
}

/// A121: an absolute include no mapping covers, whose end exists beside the root, guesses the
/// mapping for the rest of the root, as if `pathMappings` said it.
#[test]
fn a_mapping_is_guessed_from_the_root_s_layout() {
    let mut fs = MemoryFs::new();
    let root = "events {}\nhttp {\n  include /etc/nginx/modules/*.conf;\n  \
                include /etc/nginx/conf.d/*.conf;\n  include /etc/nginx/x.conf;\n  \
                include /etc/nginx/mime.types;\n  include /usr/share/y.conf;\n}\n";
    fs.file("/w/deploy/nginx.conf", root)
        .file("/w/deploy/conf.d/a.conf", "gzip on;\n")
        .file("/w/deploy/mime.types", "types { }\n");
    let workspace = build(&fs, &[folder("/w")], &[]);
    let graph = &workspace.graphs()[0];
    assert_eq!(
        graph.assumed,
        Some((PathBuf::from("/etc/nginx"), PathBuf::from("/w/deploy")))
    );
    assert!(graph.files.contains(Path::new("/w/deploy/conf.d/a.conf")));
    assert!(graph.files.contains(Path::new("/w/deploy/mime.types")));
    // `modules/` is no more beside the root than before the guess; `x.conf` is missing under the
    // mapping, as under a set one; `/usr/share` is no part of it.
    let kinds: Vec<&ProblemKind> = graph.problems.iter().map(|p| &p.kind).collect();
    assert_eq!(
        kinds,
        [
            &ProblemKind::Unmapped(PathBuf::from("/etc/nginx/modules/*.conf")),
            &ProblemKind::Assumed {
                deployed: PathBuf::from("/etc/nginx"),
                local:    PathBuf::from("/w/deploy"),
            },
            &ProblemKind::NotFound(PathBuf::from("/w/deploy/x.conf")),
        ]
    );

    // A set mapping wins, and a bare glob beside the root guesses nothing: it would take in the
    // root itself.
    let mut scope = folder("/w");
    scope.mappings = PathMappings::new([(PathBuf::from("/etc/nginx"), PathBuf::from("/w/deploy"))]);
    assert_eq!(build(&fs, &[scope], &[]).graphs()[0].assumed, None);
    let mut bare = MemoryFs::new();
    bare.file("/w/nginx.conf", "events {}\ninclude /etc/nginx/*.conf;\n")
        .file("/w/a.conf", "");
    let workspace = build(&bare, &[folder("/w")], &[]);
    assert_eq!(workspace.graphs()[0].assumed, None);
    assert_eq!(problems(&workspace), [("/w/nginx.conf".to_owned(), "root-unmapped")]);
}

#[test]
fn mappings_take_the_longest_prefix_on_whole_components() {
    let mappings = PathMappings::new([
        (PathBuf::from("/etc/nginx"), PathBuf::from("/w/a")),
        (PathBuf::from("/etc/nginx/conf.d"), PathBuf::from("/w/b")),
    ]);
    let apply = |p: &str| mappings.apply(Path::new(p));
    assert_eq!(apply("/etc/nginx/x.conf"), (PathBuf::from("/w/a/x.conf"), true));
    assert_eq!(
        apply("/etc/nginx/conf.d/x.conf"),
        (PathBuf::from("/w/b/x.conf"), true)
    );
    assert_eq!(
        apply("/etc/nginxx/x.conf"),
        (PathBuf::from("/etc/nginxx/x.conf"), false)
    );
}

#[test]
fn includes_in_tables_hold_entries() {
    let mut fs = MemoryFs::new();
    fs.file(
        "/w/nginx.conf",
        "events {}\nhttp {\n  map $a $b { include map.conf; }\n  types { include mime.types; }\n}\n",
    )
    .file("/w/map.conf", "/a 1;\n")
    .file("/w/mime.types", "text/plain txt;\n");
    let workspace = build(&fs, &[folder("/w")], &[]);
    assert_eq!(
        context_of(&workspace, &fs, "/w/map.conf").top,
        Place::Table(TableKind::Map)
    );
    assert_eq!(
        context_of(&workspace, &fs, "/w/mime.types").top,
        Place::Table(TableKind::Types)
    );
}

#[test]
fn discovery_order() {
    let mut fs = MemoryFs::new();
    fs.file("/w/a/nginx.conf", "events {}\n")
        .file("/w/b/nginx.conf", "events {}\n")
        .file("/w/target/nginx.conf", "events {}\n")
        .file("/w/main.conf", "events {}\nhttp { include site.conf; }\n")
        .file("/w/site.conf", "server { }\n")
        .file(
            "/etc/nginx/nginx.conf",
            "events {}\nhttp { include sites-enabled/*; }\n",
        )
        .file("/etc/nginx/sites-enabled/x", "server { }\n")
        .file("/etc/nginx/conf.d/lost.conf", "server { }\n")
        .file("/w/nginx.conf", "events {}\n")
        .file("/w/sub/deep/lone.conf", "server { }\n");
    let paths = |w: &Workspace| -> Vec<(String, Origin)> {
        w.graphs()
            .iter()
            .map(|g| (g.root.path.display().to_string(), g.root.origin))
            .collect()
    };

    // The scan finds every `nginx.conf` but those in skipped directories.
    let workspace = build(&fs, &[folder("/w")], &[]);
    assert_eq!(
        paths(&workspace),
        [
            ("/w/a/nginx.conf".to_owned(), Origin::Scan),
            ("/w/b/nginx.conf".to_owned(), Origin::Scan),
            ("/w/nginx.conf".to_owned(), Origin::Scan),
        ]
    );

    // `roots` turns discovery off, the walk up included.
    let mut listed = folder("/w");
    listed.roots = Some(vec![PathBuf::from("main.conf"), PathBuf::from("gone.conf")]);
    let workspace = build(&fs, &[listed], &["/w/sub/deep/lone.conf"]);
    assert_eq!(paths(&workspace), [("/w/main.conf".to_owned(), Origin::Setting)]);
    assert_eq!(workspace.missing_roots(), [PathBuf::from("/w/gone.conf")]);
    let site = context_of(&workspace, &fs, "/w/site.conf");
    assert_eq!(site.top, Place::Directives(set(&["http"])));

    // A file outside the folders walks up to the file system root; it finds the root, which
    // doesn't include it here, so it stays an orphan.
    let workspace = build(
        &fs,
        &[folder("/w/a")],
        &["/etc/nginx/sites-enabled/x", "/etc/nginx/conf.d/lost.conf"],
    );
    assert_eq!(
        paths(&workspace),
        [
            ("/w/a/nginx.conf".to_owned(), Origin::Scan),
            ("/etc/nginx/nginx.conf".to_owned(), Origin::WalkUp),
        ]
    );
    let x = context_of(&workspace, &fs, "/etc/nginx/sites-enabled/x");
    assert_eq!(
        (x.source, x.top),
        (ContextSource::Include, Place::Directives(set(&["http"])))
    );
    let lost = context_of(&workspace, &fs, "/etc/nginx/conf.d/lost.conf");
    assert_eq!(lost.source, ContextSource::Inferred);

    // Inside a folder, the walk up stops at the folder's top.
    let mut fs2 = MemoryFs::new();
    fs2.file("/nginx.conf", "events {}\n")
        .file("/w/x/site.conf", "server { }\n");
    let workspace = build(&fs2, &[folder("/w")], &["/w/x/site.conf"]);
    assert!(workspace.graphs().is_empty());
}

/// A scope nested in a folder owns its subtree (A133): the folder's scan leaves it alone, its own
/// scan runs with its mappings, a `roots` entry the folder lists in it is ignored, and the walk up
/// from a file in it stops at its top.
#[test]
fn nested_scopes_own_their_subtree() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\n")
        .file(
            "/w/a/etc/nginx/nginx.conf",
            "events {}\nhttp { include /etc/nginx/sites/*; }\n",
        )
        .file("/w/a/etc/nginx/sites/site", "upstream u { server x; }\n")
        .file("/w/a/home/nginx.conf", "upstream u { server x; }\n")
        .file("/w/b/nginx.conf", "events {}\n")
        .file("/w/b/sub/x.conf", "server {}\n")
        .file("/w/c/nginx.conf", "upstream u { server x; }\n");
    let mappings = |deployed: &str, local: &str| {
        PathMappings::new([(PathBuf::from(deployed), PathBuf::from(local))])
    };
    let scopes = [
        Scope {
            roots: Some(vec![
                PathBuf::from("/w/nginx.conf"),
                PathBuf::from("/w/b/nginx.conf"),
            ]),
            ..folder("/w")
        },
        // A nested scope with `roots`: only those, with its mappings.
        Scope {
            dir: PathBuf::from("/w/a"),
            roots: Some(vec![PathBuf::from("/w/a/etc/nginx/nginx.conf")]),
            mappings: mappings("/etc/nginx", "/w/a/etc/nginx"),
            kind: ScopeKind::Nested,
            ..Scope::default()
        },
        // A nested scope without them: scanned, though its folder lists its roots.
        Scope {
            dir: PathBuf::from("/w/b"),
            kind: ScopeKind::Nested,
            ..Scope::default()
        },
    ];
    let workspace = build(&fs, &scopes, &["/w/b/sub/x.conf"]);
    let roots: Vec<(&str, Origin)> = workspace
        .graphs()
        .iter()
        .map(|g| (g.root.path.to_str().unwrap(), g.root.origin))
        .collect();
    assert_eq!(
        roots,
        [
            ("/w/a/etc/nginx/nginx.conf", Origin::Setting),
            ("/w/b/nginx.conf", Origin::Scan),
            ("/w/nginx.conf", Origin::Setting),
        ]
    );
    assert_eq!(workspace.ignored_roots(), [PathBuf::from("/w/b/nginx.conf")]);
    assert!(workspace.missing_roots().is_empty());
    let site = context_of(&workspace, &fs, "/w/a/etc/nginx/sites/site");
    assert_eq!(site.top, Place::Directives(set(&["http"])));
    // Neither the folder's scan nor its own makes the snippet named `nginx.conf` a root.
    let home = context_of(&workspace, &fs, "/w/a/home/nginx.conf");
    assert!(home.roots.is_empty());
    // `/w/b/sub/x.conf` walked up to `/w/b`, and found the root there already.
    let x = context_of(&workspace, &fs, "/w/b/sub/x.conf");
    assert!(x.roots.is_empty());

    // The walk up stops at the top of a nested scope.
    let scopes = [
        folder("/w"),
        Scope {
            dir: PathBuf::from("/w/c/d"),
            roots: None,
            kind: ScopeKind::Nested,
            ..Scope::default()
        },
    ];
    let mut fs = MemoryFs::new();
    fs.file("/w/c/nginx.conf", "events {}\nhttp {}\n")
        .file("/w/c/d/e/x.conf", "server {}\n");
    let workspace = build(&fs, &scopes, &["/w/c/d/e/x.conf"]);
    let roots: Vec<&Path> = workspace
        .graphs()
        .iter()
        .map(|g| g.root.path.as_path())
        .collect();
    assert_eq!(roots, [Path::new("/w/c/nginx.conf")], "scanned by the folder only");
    assert!(
        context_of(&workspace, &fs, "/w/c/d/e/x.conf")
            .roots
            .is_empty()
    );
}

#[test]
fn orphans_pragma_then_template_then_inference() {
    let mut fs = MemoryFs::new();
    fs.file("/w/p.conf", "# nginx-conf: context=location\nroot /;\n")
        .file("/w/t/default.conf.template", "listen ${PORT};\n")
        .file("/w/t/dns.stream-template", "server { }\n")
        .file("/w/pt.template", "# nginx-conf: context=server\n")
        .file("/w/i.conf", "location / { }\n")
        .file("/w/u.conf", "include x;\n");
    let workspace = build(&fs, &[folder("/w")], &[]);
    let of = |p| {
        let c = context_of(&workspace, &fs, p);
        (c.source, c.top)
    };
    let one = |c: Context| Place::Directives(ContextSet::EMPTY.with(c));
    assert_eq!(of("/w/p.conf"), (ContextSource::Pragma, one(Context::HttpLocation)));
    assert_eq!(
        of("/w/t/default.conf.template"),
        (ContextSource::Template, one(Context::Http))
    );
    assert_eq!(
        of("/w/t/dns.stream-template"),
        (ContextSource::Template, one(Context::Stream))
    );
    assert_eq!(
        of("/w/pt.template"),
        (ContextSource::Pragma, one(Context::HttpServer))
    );
    assert_eq!(of("/w/i.conf"), (ContextSource::Inferred, one(Context::HttpServer)));
    assert_eq!(
        of("/w/u.conf"),
        (ContextSource::Unknown, Place::Directives(ContextSet::ANY))
    );
}

#[test]
fn include_sites_beat_the_pragma() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\nhttp { server { include s.conf; } }\n")
        .file("/w/s.conf", "# nginx-conf: context=http\nroot /;\n");
    let workspace = build(&fs, &[folder("/w")], &[]);
    let s = context_of(&workspace, &fs, "/w/s.conf");
    assert_eq!(
        (s.source, s.top),
        (ContextSource::Include, Place::Directives(set(&["http-server"])))
    );
}

#[test]
fn open_text_beats_the_disk() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\n")
        .file("/w/a.conf", "");
    let mut cache = Cache::default();
    cache.open(
        PathBuf::from("/w/nginx.conf"),
        parse("events {}\nhttp { include a.conf; }\n"),
    );
    let workspace =
        Workspace::build(&fs, &mut cache.sources(&fs), database(), &[folder("/w")], &[]);
    assert!(workspace.reachable().contains(Path::new("/w/a.conf")));
}

/// The oracle's include cases (`tests/oracle/include.toml`), rebuilt as in-memory trees: what
/// nginx found, the graph must find too.
#[test]
fn the_graph_agrees_with_the_oracle() {
    #[derive(serde::Deserialize)]
    struct File {
        case: Vec<Case>,
    }
    #[derive(serde::Deserialize)]
    struct Case {
        name:     String,
        context:  String,
        snippet:  String,
        #[serde(default)]
        files:    BTreeMap<String, String>,
        recorded: Recorded,
    }
    #[derive(serde::Deserialize)]
    struct Recorded {
        messages: Vec<String>,
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/oracle/include.toml");
    let file: File = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for case in file.case {
        let (prefix, suffix) = match case.context.as_str() {
            "http" => ("events {} http {", "}"),
            "server" => ("events {} http { server {", "} }"),
            other => unreachable!("{}: no wrapper for {other}", case.name),
        };
        let mut fs = MemoryFs::new();
        fs.file("/o/nginx.conf", format!("{prefix}\n{}\n{suffix}\n", case.snippet));
        // The image's own files, for absolute includes.
        fs.file("/etc/nginx/mime.types", "types { }\n");
        for (path, text) in &case.files {
            fs.file(Path::new("/o").join(path), text.as_str());
        }
        let workspace = build(&fs, &[folder("/o")], &[]);
        let graph = &workspace.graphs()[0];
        let codes: Vec<&str> = graph
            .problems
            .iter()
            .map(|p| p.kind.code().name())
            .collect();
        let message = case.recorded.messages.first().map_or("", String::as_str);
        let expected: &[&str] =
            if message.contains("(2: No such file") || message.contains("(21: Is a directory)") {
                &["include-not-found"]
            } else if message.contains("(24: No file descriptors") {
                &["include-cycle"]
            } else {
                &[]
            };
        assert_eq!(codes, expected, "{}: {message}", case.name);
        // The file nginx reports a duplicate in is the one the graph includes second.
        if let Some(rest) = message.split("directive is duplicate in <prefix>/").nth(1) {
            let second = &graph.edges[1].target;
            let name = rest.split(':').next().unwrap();
            assert_eq!(second, &Path::new("/o").join(name), "{}", case.name);
        }
    }
}

#[test]
fn path_entries_through_mappings_and_the_prefix() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "")
        .file("/w/conf.d/a.conf", "")
        .file("/w/conf.d/.hidden", "")
        .file("/w/conf.d/sub/b.conf", "")
        .file("/w/certs/site.pem", "");
    let root = Root {
        path:     PathBuf::from("/w/nginx.conf"),
        origin:   Origin::Scan,
        mappings: PathMappings::new([(PathBuf::from("/etc/nginx"), PathBuf::from("/w"))]),
    };
    let list = |dir: &str, relative: bool, typed: &str, root: Option<&Root>| {
        path_entries(&fs, root, dir, relative, typed)
            .into_iter()
            .map(|e| {
                if e.dir {
                    format!("{}/", e.name)
                } else {
                    e.name
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(list("/etc/nginx/conf.d/", false, "", Some(&root)), ["a.conf", "sub/"]);
    assert_eq!(
        list("/etc/nginx/conf.d/", false, ".", Some(&root)),
        [".hidden", "a.conf", "sub/"]
    );
    // Relative: against the root's directory, and only for `include`.
    assert_eq!(list("conf.d/", true, "", Some(&root)), ["a.conf", "sub/"]);
    assert_eq!(list("", true, "c", Some(&root)), ["certs/", "conf.d/", "nginx.conf"]);
    assert!(list("conf.d/", false, "", Some(&root)).is_empty());
    // No root: an absolute path is the disk's, a relative one nothing.
    assert_eq!(list("/w/certs/", false, "", None), ["site.pem"]);
    assert!(list("conf.d/", true, "", None).is_empty());
}

#[test]
fn editor_paths_resolve_against_the_folder() {
    let settings: Settings = serde_json::from_value(serde_json::json!({
        "roots": ["deploy/nginx.conf", "${workspaceFolder}/b/nginx.conf", "/abs/nginx.conf"],
        "pathMappings": { "/etc/nginx": "${workspaceFolder}/deploy" },
    }))
    .unwrap();
    let found = Scope::new(Path::new("/w"), ScopeKind::Folder, &settings);
    assert_eq!(
        found.roots.unwrap(),
        [
            PathBuf::from("/w/deploy/nginx.conf"),
            PathBuf::from("/w/b/nginx.conf"),
            PathBuf::from("/abs/nginx.conf"),
        ]
    );
    assert_eq!(
        found.mappings.apply(Path::new("/etc/nginx/a.conf")),
        (PathBuf::from("/w/deploy/a.conf"), true)
    );
    // An empty list discovers, like an unset one.
    let empty: Settings = serde_json::from_value(serde_json::json!({ "roots": [] })).unwrap();
    assert!(
        Scope::new(Path::new("/w"), ScopeKind::Folder, &empty)
            .roots
            .is_none()
    );
}

#[test]
fn the_files_the_editor_claims() {
    for claimed in [
        "/w/nginx.conf",
        "/w/fastcgi_params",
        "/w/x/sites-enabled/site",
        "/w/conf.d/a.conf",
        "/w/snippets/ssl.conf",
        "/w/etc/nginx/deep/a.conf",
        "/w/nginx/templates/a.conf.template",
        "/w/a.nginx",
    ] {
        assert!(editor_claims(Path::new(claimed)), "{claimed}");
    }
    for other in [
        "/w/supervisord.conf",
        "/w/conf.d/a.ini",
        "/w/conf.d/x/a.conf",
        "/w/a.template",
    ] {
        assert!(!editor_claims(Path::new(other)), "{other}");
    }
}

/// A125: a file no root reaches that doesn't look like nginx is foreign, unless its pragma says
/// what it is; one a root includes is nginx whatever it looks like.
#[test]
fn files_that_are_not_nginx() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\nhttp { include odd.conf; }\n")
        .file("/w/odd.conf", "<Odd>\n")
        .file("/w/sites-available/vhost", "<VirtualHost *:80>\n</VirtualHost>\n")
        .file("/w/conf.d/app.conf", "[program:app]\ncommand=/usr/bin/app\n")
        .file("/w/ld.conf", "/usr/lib/x\n")
        .file("/w/pragma.conf", "# nginx-conf: context=server\nListen 80;\n")
        .file("/w/typo.conf", "server_nmae x;\n");
    let workspace = build(&fs, &[folder("/w")], &[]);
    let source = |path: &str| context_of(&workspace, &fs, path).source;
    for path in [
        "/w/sites-available/vhost",
        "/w/conf.d/app.conf",
        "/w/ld.conf",
    ] {
        assert_eq!(source(path), ContextSource::Foreign, "{path}");
    }
    assert_eq!(source("/w/odd.conf"), ContextSource::Include);
    assert_eq!(source("/w/pragma.conf"), ContextSource::Pragma);
    assert_ne!(source("/w/typo.conf"), ContextSource::Foreign);
}
