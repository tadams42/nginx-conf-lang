use std::fmt::Write as _;
use std::path::Path;

use super::*;
use crate::db::{ContextSet, database};
use crate::syntax::parse;
use crate::workspace::fs::{FileSystem, MemoryFs};
use crate::workspace::{Cache, Scope, ScopeKind, Workspace};

/// The findings of `text` as a file at `path` whose top level is `contexts`, as
/// `line: code: message`.
fn check_at(path: &str, contexts: &[&str], text: &str, settings: &Settings) -> Vec<String> {
    let parse = parse(text);
    let top = Place::Directives(ContextSet::from_names(contexts).unwrap());
    let tree = ConfigTree::single(Path::new(path), &parse, top, database());
    let mut checks = Checks::new();
    checks.add(&tree, database(), settings);
    render(&checks.finish(), &[(path, text)])
}

fn check(contexts: &[&str], text: &str) -> Vec<String> {
    check_at("/w/a.conf", contexts, text, &Settings::default())
}

fn render(found: &HashMap<PathBuf, Vec<Finding>>, files: &[(&str, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    for (path, text) in files {
        for finding in found.get(Path::new(path)).into_iter().flatten() {
            let line = text[..finding.range.start].matches('\n').count() + 1;
            let mut shown = format!("{path}:{line}: {}: {}", finding.code, finding.message);
            for related in &finding.related {
                let _ = write!(shown, " [{}: {}]", related.file.display(), related.message);
            }
            out.push(shown);
        }
    }
    out
}

/// The findings of the workspace in `fs` with its folder at `/w`.
fn check_fs(fs: &MemoryFs) -> HashMap<PathBuf, Vec<Finding>> {
    let mut cache = Cache::default();
    let scope = Scope {
        dir: PathBuf::from("/w"),
        kind: ScopeKind::Folder,
        ..Scope::default()
    };
    let workspace = Workspace::build(fs, &mut cache.sources(fs), database(), &[scope], &[]);
    let mut checks = Checks::new();
    for graph in workspace.graphs() {
        let tree = ConfigTree::build(graph, &mut cache.sources(fs), database());
        checks.add(&tree, database(), &Settings::default());
    }
    checks.finish()
}

#[test]
fn unknown_directives_suggest_a_close_name() {
    assert_eq!(
        check(&["http"], "gzipp on;\nfoo_bar_baz 1;\n"),
        [
            "/w/a.conf:1: unknown-directive: unknown directive \"gzipp\", did you mean \"gzip\"?",
            "/w/a.conf:2: unknown-directive: unknown directive \"foo_bar_baz\"",
        ]
    );
    // Nothing inside an unknown block: its contents are unknown too.
    assert_eq!(check(&["http"], "foo_bar_baz {\n  bar_baz 1;\n}\n").len(), 1);
}

#[test]
fn directives_of_disabled_modules_are_unknown() {
    let settings: Settings =
        serde_json::from_value(serde_json::json!({ "modules": ["headers-more"] })).unwrap();
    let text = "content_by_lua_block { ngx.say(1) }\nmore_set_headers 'A: b';\n";
    assert_eq!(
        check_at("/w/a.conf", &["http-location"], text, &settings),
        [
            "/w/a.conf:1: unknown-directive: unknown directive \"content_by_lua_block\": it is \
             from lua-nginx-module, which the `modules` setting doesn't enable"
        ]
    );
}

#[test]
fn plus_only_directives_are_a_warning() {
    let plus = database()
        .directives()
        .iter()
        .find(|d| {
            d.source == Source::NginxPlus
                && !d.is_block()
                && database()
                    .named(&d.name)
                    .iter()
                    .all(|e| e.source == Source::NginxPlus)
        })
        .unwrap();
    let found = check(&["any"], &format!("{} x;\n", plus.name));
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("plus-only"), "{found:?}");
}

#[test]
fn the_context_is_checked_before_the_rest() {
    assert_eq!(
        check(&["events"], "gzip on off;\n"),
        [
            "/w/a.conf:1: wrong-context: \"gzip\" directive is not allowed here, only in http, \
             http-server, http-location, http-if-in-location"
        ]
    );
    // A file that may be in several contexts: allowed in any of them is allowed.
    assert!(check(&["http", "events"], "gzip on;\nworker_connections 10;\n").is_empty());
    assert!(check(&["any"], "gzip on;\nworker_connections 10;\n").is_empty());
}

#[test]
fn block_shape() {
    assert_eq!(
        check(&["http"], "server 127.0.0.1;\ngzip on { }\n"),
        [
            "/w/a.conf:1: block-shape: directive \"server\" has no opening \"{\": it takes a block",
            "/w/a.conf:2: block-shape: directive \"gzip\" is not terminated by \";\": it takes no \
             block",
        ]
    );
    // `server` in `upstream` is the other `server`.
    assert!(check(&["http-upstream"], "server 127.0.0.1;\n").is_empty());
}

#[test]
fn arity() {
    assert_eq!(
        check(&["http"], "gzip on off;\nkeepalive_timeout;\nserver_tokens;\n"),
        [
            "/w/a.conf:1: arity: invalid number of arguments in \"gzip\" directive: it takes 1 \
             argument",
            "/w/a.conf:2: arity: invalid number of arguments in \"keepalive_timeout\" directive: \
             it takes 1 to 2 arguments",
            "/w/a.conf:3: arity: invalid number of arguments in \"server_tokens\" directive: it \
             takes 1 argument",
        ]
    );
    assert_eq!(
        check(&["main"], "events { } \nhttp a { }\n"),
        [
            "/w/a.conf:2: arity: invalid number of arguments in \"http\" directive: it takes no \
             arguments"
        ]
    );
}

#[test]
fn duplicates_at_one_level() {
    assert_eq!(
        check(
            &["http"],
            "gzip on;\nserver {\n  gzip off;\n  location / { gzip on; }\n}\ngzip off;\n"
        ),
        ["/w/a.conf:6: duplicate: \"gzip\" directive is duplicate [/w/a.conf: the first \"gzip\"]"]
    );
    // Repeatable ones and ones the database doesn't know about are not.
    assert!(
        check(
            &["http-server"],
            "listen 80;\nlisten 443;\nadd_header A b;\nadd_header B c;\n"
        )
        .is_empty()
    );
    // The first one is the one nginx accepted: a misplaced one isn't.
    assert_eq!(check(&["http"], "gzip on off;\ngzip on;\n").len(), 1);
}

#[test]
fn values() {
    let text = "gzip yes;\ngzip_http_version 2.0;\nssl_protocols TLSv1.2 TLSv1.4;\n\
                client_body_buffer_size 1.5m;\nsend_timeout 30m1h;\nkeepalive_requests -1;\n\
                proxy_buffers 8 4x;\n";
    assert_eq!(
        check(&["http"], text),
        [
            "/w/a.conf:1: invalid-value: invalid value \"yes\" in \"gzip\" directive, it must be \
             \"on\" or \"off\"",
            "/w/a.conf:2: invalid-value: invalid value \"2.0\" in \"gzip_http_version\" \
             directive, it must be one of 1.0, 1.1",
            "/w/a.conf:3: invalid-value: invalid value \"TLSv1.4\" in \"ssl_protocols\" \
             directive, it must be one of SSLv2, SSLv3, TLSv1, TLSv1.1, TLSv1.2, TLSv1.3",
            "/w/a.conf:4: invalid-value: \"client_body_buffer_size\" directive invalid value \
             \"1.5m\": a size is a number with an optional k, m or g (16k, 1m)",
            "/w/a.conf:5: invalid-value: \"send_timeout\" directive invalid value \"30m1h\": a \
             time is numbers with units from y down to ms (30s, 1h30m, 500ms)",
            "/w/a.conf:6: invalid-value: \"keepalive_requests\" directive invalid number \"-1\"",
            "/w/a.conf:7: invalid-value: \"proxy_buffers\" directive invalid value \"4x\": a size \
             is a number with an optional k, m or g (16k, 1m)",
        ]
    );
    let fine = "gzip ON;\ngzip 'off';\nif_modified_since EXACT;\nssl_protocols tlsv1.2;\n\
                client_body_buffer_size 16K;\nclient_max_body_size 2g;\nlimit_rate $arg_rate;\n\
                send_timeout '1m 30s';\nsend_timeout 1h30;\nsend_timeout 500ms;\n";
    let found = check(&["http"], fine);
    // Only the second `gzip` and `send_timeout`s, as duplicates.
    assert!(found.iter().all(|f| f.contains("duplicate")), "{found:#?}");
}

#[test]
fn times_and_sizes() {
    for good in [
        "1",
        "30s",
        "1h30m",
        "1y2M3w4d5h6m7s8ms",
        "1m30",
        "1m 30s",
        "1hs",
    ] {
        assert!(is_time(good), "{good}");
    }
    for bad in ["", "s", "1.5s", "30m1h", "1m1m", "1x", "-1", "1ms1s"] {
        assert!(!is_time(bad), "{bad}");
    }
    for good in ["0", "16k", "1M", "2g"] {
        assert!(is_size(good), "{good}");
    }
    for bad in ["", "k", "1.5m", "10mb", "-1", "+1"] {
        assert!(!is_size(bad), "{bad}");
    }
}

#[test]
fn template_placeholders_get_no_value_check() {
    let text = "listen ${NGINX_PORT};\ngzip ${NGINX_GZIP};\nset $mine on;\ngzip_vary $mine;\n\
                gzip_proxied $host;\n";
    let found = check_at(
        "/w/default.conf.template",
        &["http-server"],
        text,
        &Settings::default(),
    );
    // A variable the configuration defines, or nginx knows, is no placeholder.
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].contains(":4: invalid-value"), "{found:#?}");
    assert!(found[1].contains(":5: invalid-value"), "{found:#?}");
    // Outside a template, the same is an error.
    let found = check(&["http-server"], "gzip ${NGINX_GZIP};\n");
    assert_eq!(found.len(), 1);
    // Arity still counts.
    let found = check_at(
        "/w/default.conf.template",
        &["http-server"],
        "gzip ${A} ${B};\n",
        &Settings::default(),
    );
    assert!(found[0].contains("arity"), "{found:#?}");
}

#[test]
fn tables_and_raw_blocks_are_not_checked() {
    let text = "map $a $b {\n  default 0;\n  foo 1;\n}\ntypes {\n  text/html html;\n}\n";
    assert!(check(&["http"], text).is_empty());
    let lua = "content_by_lua_block {\n  ngx.say(1)\n}\n";
    assert!(check(&["http-location"], lua).is_empty());
}

#[test]
fn duplicates_across_included_files() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\nhttp {\n  include conf.d/*.conf;\n}\n")
        .file("/w/conf.d/a.conf", "gzip on;\n")
        .file("/w/conf.d/b.conf", "gzip off;\n");
    let found = check_fs(&fs);
    assert_eq!(
        render(
            &found,
            &[
                ("/w/conf.d/a.conf", "gzip on;\n"),
                ("/w/conf.d/b.conf", "gzip off;\n")
            ]
        ),
        [
            "/w/conf.d/b.conf:1: duplicate: \"gzip\" directive is duplicate [/w/conf.d/a.conf: the \
          first \"gzip\"]"
        ]
    );
}

#[test]
fn a_finding_in_some_contexts_names_the_include_site() {
    let mut fs = MemoryFs::new();
    let listen = "listen 127.0.0.1:8081;\ngzip yes;\n";
    fs.file(
        "/w/nginx.conf",
        "events {}\nhttp {\n  server {\n    include listen.conf;\n  }\n  include listen.conf;\n}\n",
    )
    .file("/w/listen.conf", listen);
    let found = check_fs(&fs);
    assert_eq!(
        render(&found, &[("/w/listen.conf", listen)]),
        [
            "/w/listen.conf:1: wrong-context: \"listen\" directive is not allowed here, only in \
             http-server, stream-server, mail-server (when included from nginx.conf:6) \
             [/w/nginx.conf: included here]",
            // The same in both places: no site named.
            "/w/listen.conf:2: invalid-value: invalid value \"yes\" in \"gzip\" directive, it \
             must be \"on\" or \"off\"",
        ]
    );
}

#[test]
fn a_site_several_includes_deep_is_named_by_its_chain() {
    let mut fs = MemoryFs::new();
    let listen = "listen 127.0.0.1:8081;\n";
    fs.file(
        "/w/nginx.conf",
        "events {}\nhttp {\n  include a.conf;\n  server {\n    include a.conf;\n  }\n}\n",
    )
    .file("/w/a.conf", "# a\ninclude b.conf;\n")
    .file("/w/b.conf", listen);
    let found = check_fs(&fs);
    // Both copies of b.conf come through the same `include b.conf`, but not the same chain.
    assert_eq!(
        render(&found, &[("/w/b.conf", listen)]),
        [
            "/w/b.conf:1: wrong-context: \"listen\" directive is not allowed here, only in \
             http-server, stream-server, mail-server (when included from nginx.conf:3 → a.conf:2) \
             [/w/nginx.conf: included here] [/w/a.conf: included here]",
        ]
    );
}

/// Two roots that share a file: a finding both report once, without a name when they suggest
/// different ones (`$vz`), and sites named relative to the directory holding both roots.
#[test]
fn roots_sharing_a_file_report_once_and_name_their_sites_apart() {
    let mut fs = MemoryFs::new();
    let common = "return 200 \"$vv $vz $vx\";\n";
    fs.file(
        "/w/a/nginx.conf",
        "events {}\nhttp {\n  map $host $vv { default 1; }\n  map $host $vx { default 1; }\n  \
         server { include /w/common.conf; }\n}\n",
    )
    .file(
        "/w/b/nginx.conf",
        "events {}\nhttp {\n  map $host $vy { default 1; }\n  \
         server { include /w/common.conf; }\n}\n",
    )
    .file("/w/common.conf", common);
    let found = check_fs(&fs);
    expect_test::expect![[r#"
        [
            "/w/common.conf:1: unknown-variable: unknown \"vv\" variable, did you mean \"vy\"? (when included from b/nginx.conf:4) [/w/b/nginx.conf: included here]",
            "/w/common.conf:1: unknown-variable: unknown \"vz\" variable",
            "/w/common.conf:1: unknown-variable: unknown \"vx\" variable, did you mean \"vy\"? (when included from b/nginx.conf:4) [/w/b/nginx.conf: included here]",
        ]
    "#]]
    .assert_debug_eq(&render(&found, &[("/w/common.conf", common)]));
}

/// A duplicate in a shared file whose first copy is in each root: one finding per root, each
/// pointing at its own root's first copy, named relative to the folder holding both.
#[test]
fn a_duplicate_in_a_shared_file_points_at_each_roots_first() {
    let mut fs = MemoryFs::new();
    let common = "gzip on;\n";
    let root = "events {}\nhttp {\n  gzip off;\n  include /w/common.conf;\n}\n";
    fs.file("/w/a/nginx.conf", root)
        .file("/w/b/nginx.conf", root)
        .file("/w/common.conf", common);
    let found = check_fs(&fs);
    let shown: Vec<String> = found[Path::new("/w/common.conf")]
        .iter()
        .map(|f| {
            let inline: Vec<&str> = f
                .related
                .iter()
                .filter_map(|r| r.inline.as_deref())
                .collect();
            let files: Vec<String> = f
                .related
                .iter()
                .map(|r| r.file.display().to_string())
                .collect();
            format!("{} | {} | {}", f.message, inline.join(", "), files.join(", "))
        })
        .collect();
    expect_test::expect![[r#"
        [
            "\"gzip\" directive is duplicate (when included from a/nginx.conf:4) | the first is at a/nginx.conf:3 | /w/a/nginx.conf, /w/a/nginx.conf",
            "\"gzip\" directive is duplicate (when included from b/nginx.conf:4) | the first is at b/nginx.conf:3 | /w/b/nginx.conf, /w/b/nginx.conf",
        ]
    "#]]
    .assert_debug_eq(&shown);
}

#[test]
fn edit_distances() {
    assert_eq!(edit_distance("gzipp", "gzip", 2), Some(1));
    assert_eq!(edit_distance("lsiten", "listen", 2), Some(2));
    assert_eq!(edit_distance("abc", "xyz", 2), None);
}

#[test]
fn context_pragmas() {
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", "events {}\nhttp {\n  include a.conf;\n}\n")
        .file("/w/a.conf", "# nginx-conf: context=server\ngzip on;\n")
        .file("/w/b.conf", "# nginx-conf: context=http\ngzip on;\n")
        .file("/w/c.conf", "# nginx-conf: context=srever\ngzip on;\n");
    let mut cache = Cache::default();
    let scope = Scope {
        dir: PathBuf::from("/w"),
        kind: ScopeKind::Folder,
        ..Scope::default()
    };
    let workspace = Workspace::build(&fs, &mut cache.sources(&fs), database(), &[scope], &[]);
    let found = |path: &str| -> Vec<String> {
        let parse = parse(&fs.read(Path::new(path)).unwrap());
        let context = workspace.file_context(database(), Path::new(path), &parse);
        pragma(Path::new(path), &parse.tree(), &context)
            .into_iter()
            .map(|f| format!("{}: {}", f.code, f.message))
            .collect()
    };
    assert_eq!(
        found("/w/a.conf"),
        [
            "context-pragma-ignored: this context pragma is ignored: the file is included in http, \
          and its include sites win"
        ]
    );
    // An orphan's pragma is what counts.
    assert!(found("/w/b.conf").is_empty());
    let unknown = found("/w/c.conf");
    assert!(
        unknown[0].starts_with("context-pragma: unknown context \"srever\": the contexts are main"),
        "{unknown:?}"
    );
}

/// The findings of `/w/nginx.conf` and `files` next to it, as `path:line: code: message`.
fn check_root(files: &[(&str, &str)]) -> Vec<String> {
    let mut fs = MemoryFs::new();
    for (path, text) in files {
        fs.file(format!("/w/{path}"), *text);
    }
    let shown: Vec<(String, &str)> = files
        .iter()
        .map(|(path, text)| (format!("/w/{path}"), *text))
        .collect();
    let shown: Vec<(&str, &str)> = shown.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    render(&check_fs(&fs), &shown)
}

#[test]
fn unknown_variables_in_a_whole_configuration() {
    let root = "events {}\nhttp {\n  server {\n    location /a { set $Mine 1; }\n    \
                location /b { return 200 \"$mine $HOST $http_x_y $arg_ $1\"; }\n    \
                location /c { return 200 $hots; }\n    \
                location /d { return 200 $nothing_like_it; }\n  }\n}\n\
                stream { server { listen 1; return $mine; } }\n";
    expect_test::expect![[r#"
        [
            "/w/nginx.conf:6: unknown-variable: unknown \"hots\" variable, did you mean \"host\"?",
            "/w/nginx.conf:7: unknown-variable: unknown \"nothing_like_it\" variable",
            "/w/nginx.conf:10: unknown-variable: unknown \"mine\" variable",
        ]
    "#]]
    .assert_debug_eq(&check_root(&[("nginx.conf", root)]));
}

/// A106: a configuration the server can't see whole, and a file no root reaches, get no
/// `unknown-variable`: what they lack may define it.
#[test]
fn no_unknown_variables_where_definitions_may_be_missing() {
    let root = "events {}\nhttp {\n  include missing.conf;\n  \
                server { return 200 $defined_elsewhere; }\n}\n";
    let found = check_root(&[("nginx.conf", root)]);
    assert!(found.iter().all(|f| !f.contains("unknown-variable")), "{found:#?}");
    assert!(check(&["http-server"], "return 200 $defined_elsewhere;\n").is_empty());
}

#[test]
fn placeholders_of_an_included_template_are_no_unknown_variables() {
    let root = "events {}\nhttp { include default.conf.template; }\n";
    let template = "server { listen ${NGINX_PORT}; return 200 $host; }\n";
    let found = check_root(&[("nginx.conf", root), ("default.conf.template", template)]);
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn named_locations_are_looked_up_in_their_server() {
    let root = "events {}\nhttp {\n  server {\n    location @fallback { }\n    \
                location / { try_files $uri @fallback; }\n  }\n  \
                server {\n    listen 81;\n    error_page 404 = @fallback;\n  }\n}\n";
    expect_test::expect![[r#"
        [
            "/w/nginx.conf:9: unknown-named-location: named location \"@fallback\" is not defined in this server",
        ]
    "#]]
    .assert_debug_eq(&check_root(&[("nginx.conf", root)]));
    // At `http` level, each server looks it up among its own.
    let root = "events {}\nhttp {\n  error_page 404 @x;\n  server { location @x { } }\n}\n";
    assert!(check_root(&[("nginx.conf", root)]).is_empty());
}

/// A109: a `$name` argument of a directive the database doesn't know, or of a disabled module's,
/// defines the variable, so its uses get no error beyond `unknown-directive`.
#[test]
fn unknown_and_disabled_directives_may_define_variables() {
    let root = "events {}\nhttp {\n  server {\n    set_unescape_uri $x $arg_x;\n    \
                set_by_lua_block $y { return 1 }\n    more_set_headers $z;\n    \
                return 200 $x$y$z;\n  }\n}\n";
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", root);
    let mut cache = Cache::default();
    let scope = Scope {
        dir: PathBuf::from("/w"),
        kind: ScopeKind::Folder,
        ..Scope::default()
    };
    let workspace = Workspace::build(&fs, &mut cache.sources(&fs), database(), &[scope], &[]);
    let settings: Settings = serde_json::from_value(serde_json::json!({ "modules": [] })).unwrap();
    let mut checks = Checks::new();
    for graph in workspace.graphs() {
        let tree = ConfigTree::build(graph, &mut cache.sources(&fs), database());
        checks.add(&tree, database(), &settings);
    }
    let found = render(&checks.finish(), &[("/w/nginx.conf", root)]);
    assert_eq!(found.len(), 3, "{found:#?}");
    assert!(found.iter().all(|f| f.contains("unknown-directive")), "{found:#?}");
}

/// Each fix of the findings of `text` in `found`, as its title and the text it leaves.
fn fixed(found: &HashMap<PathBuf, Vec<Finding>>, path: &str, text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for finding in found.get(Path::new(path)).into_iter().flatten() {
        for fix in &finding.fixes {
            let mut edited = text.to_owned();
            for edit in fix.edits.iter().rev() {
                edited.replace_range(edit.range.clone(), &edit.text);
            }
            out.push((fix.title.clone(), edited));
        }
    }
    out
}

/// The fixes of `text` as a file whose top level is in `http`.
fn http_fixes(text: &str) -> Vec<(String, String)> {
    let parse = parse(text);
    let top = Place::Directives(ContextSet::from_names(&["http"]).unwrap());
    let tree = ConfigTree::single(Path::new("/w/a.conf"), &parse, top, database());
    let mut checks = Checks::new();
    checks.add(&tree, database(), &Settings::default());
    fixed(&checks.finish(), "/w/a.conf", text)
}

#[test]
fn fixes_change_a_name_or_value_to_the_close_one() {
    let change = |title: &str, text: &str| vec![(title.to_owned(), text.to_owned())];
    assert_eq!(http_fixes("gzipp on;\n"), change("Change to \"gzip\"", "gzip on;\n"));
    assert_eq!(http_fixes("foo_bar_baz 1;\n"), []);
    // Flags and enums: the nearest value at most two edits away, inside the quotes if any.
    assert_eq!(http_fixes("gzip onn;\n"), change("Change to \"on\"", "gzip on;\n"));
    assert_eq!(
        http_fixes("gzip \"OFFF\";\n"),
        change("Change to \"off\"", "gzip \"off\";\n")
    );
    assert_eq!(
        http_fixes("if_modified_since exat;\n"),
        change("Change to \"exact\"", "if_modified_since exact;\n")
    );
    assert_eq!(http_fixes("gzip maybe;\n"), []);
    // A size has no nearest value.
    assert_eq!(http_fixes("client_max_body_size 1q;\n"), []);
}

#[test]
fn fixes_remove_a_duplicate_with_its_line() {
    let removed = |text: &str| {
        http_fixes(text)
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
    };
    assert_eq!(http_fixes("gzip on;\n  gzip off;\n")[0].0, "Remove this \"gzip\"");
    assert_eq!(
        removed("gzip on;\n  gzip off;\nsendfile on;\n"),
        ["gzip on;\nsendfile on;\n"]
    );
    // Not alone on its line: the directive and the spaces after it, or before it at the end.
    assert_eq!(
        removed("gzip on; gzip off; sendfile on;\n"),
        ["gzip on; sendfile on;\n"]
    );
    assert_eq!(removed("gzip on; gzip off;\n"), ["gzip on;\n"]);
    assert_eq!(removed("gzip on; gzip off; # why\n"), ["gzip on; # why\n"]);
    assert_eq!(removed("gzip on;\ngzip off;"), ["gzip on;\n"]);
}

#[test]
fn fixes_change_an_unknown_variable_keeping_its_shape() {
    let root = "events {}\nhttp {\n  server {\n    return 200 \"$hots ${hots}\";\n  }\n}\n";
    let mut fs = MemoryFs::new();
    fs.file("/w/nginx.conf", root);
    let fixes = fixed(&check_fs(&fs), "/w/nginx.conf", root);
    let texts: Vec<&str> = fixes.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        [
            root.replace("$hots ", "$host "),
            root.replace("${hots}", "${host}")
        ]
    );
    assert_eq!(fixes[0].0, "Change to \"host\"");
}
