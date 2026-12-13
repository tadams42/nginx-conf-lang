//! Checks of the loaded directive database: `nginx.json` with the overlays and module files
//! merged in (design in `docs/design/directive-db.md`).

#![expect(clippy::panic, clippy::expect_used, reason = "tests")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use nginx_conf_lang::db::{
    ArgKind, Body, Context, DataFile, Database, Inherit, RefKind, Source, Sources, TableKind,
    Version, database, embedded_sources,
};

fn data_dir() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("data") }

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The `.toml` files of `data/<dir>`, as `<dir>/<name>`.
fn toml_files(dir: &str) -> BTreeSet<String> {
    fs::read_dir(data_dir().join(dir))
        .expect("data directory exists")
        .map(|e| {
            e.expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".toml"))
        .map(|name| format!("{dir}/{name}"))
        .collect()
}

#[test]
fn embeds_every_data_file() {
    let Sources {
        overlays, modules, ..
    } = embedded_sources();
    let paths = |files: &[DataFile<'_>]| {
        files
            .iter()
            .map(|f| f.path.to_owned())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(paths(overlays), toml_files("overlays"), "OVERLAYS in src/db.rs");
    assert_eq!(paths(modules), toml_files("modules"), "MODULES in src/db.rs");
    for file in overlays.iter().chain(modules) {
        assert_eq!(file.text, read(&data_dir().join(file.path)), "{}", file.path);
    }
}

#[test]
fn loads() {
    let db = database();
    assert!(db.directives().len() > 1000);
    assert!(
        db.directives()
            .is_sorted_by(|a, b| (&a.name, &a.module) < (&b.name, &b.module)),
        "sorted by (name, module), which is unique"
    );
    assert!(db.nginx_versions().is_sorted());
    // Every body is known, so every block-body overlay took effect.
    let unknown: Vec<_> = db
        .directives()
        .iter()
        .filter(|d| d.body == Body::Unknown)
        .map(|d| format!("{} {}", d.module, d.name))
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
}

/// The field an overlay must set to settle an entry of a `[settle]` category.
fn settling_fields(category: &str) -> Option<&'static [&'static str]> {
    Some(match category {
        c if c.starts_with("arity:") => &["arity"],
        c if c.starts_with("block body unknown") => &["body"],
        c if c.starts_with("contexts differ") || c.starts_with("context not in") => &["contexts"],
        c if c.starts_with("documented, not in the C sources") => &["removed", "package_removed"],
        c if c.starts_with("obsolete in the prose only") => &["deprecated"],
        _ => return None,
    })
}

#[test]
fn every_settle_entry_has_an_overlay() {
    // (module, name) -> the fields its overlay entries set.
    let mut overlays: Vec<((String, String), BTreeSet<String>)> = Vec::new();
    for path in toml_files("overlays") {
        let table: toml::Table = toml::from_str(&read(&data_dir().join(&path))).expect("TOML");
        for entry in table
            .get("directive")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_table)
        {
            let s = |k: &str| {
                entry
                    .get(k)
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
            };
            overlays.push((
                (s("module").to_owned(), s("name").to_owned()),
                entry.keys().cloned().collect(),
            ));
        }
    }
    let mut problems = Vec::new();
    for entry in settle_entries() {
        let Some(fields) = settling_fields(&entry.category) else {
            problems.push(format!("new [settle] category, teach this test: {}", entry.category));
            continue;
        };
        let settled = overlays.iter().any(|((m, n), keys)| {
            *m == entry.module && *n == entry.name && fields.iter().any(|f| keys.contains(*f))
        });
        if !settled {
            problems.push(format!(
                "{} {}: no overlay sets {}",
                entry.module,
                entry.name,
                fields.join(" or ")
            ));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// An entry of a `[settle]` category of `nginx-cross-check.txt`.
struct SettleEntry {
    category: String,
    module:   String,
    name:     String,
}

fn settle_entries() -> Vec<SettleEntry> {
    let report = read(&data_dir().join("nginx-cross-check.txt"));
    let mut entries = Vec::new();
    let mut category: Option<&str> = None;
    for line in report.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            category = heading.strip_prefix("[settle] ");
            continue;
        }
        let (Some(category), false) = (category, line.trim().is_empty()) else {
            continue;
        };
        let mut words = line.split_whitespace();
        entries.push(SettleEntry {
            category: category.to_owned(),
            module:   words.next().unwrap_or_default().to_owned(),
            name:     words
                .next()
                .unwrap_or_default()
                .trim_end_matches(':')
                .to_owned(),
        });
    }
    entries
}

// --- the oracle -------------------------------------------------------------------------------

/// The database context for an oracle wrapper context (`tests/oracle/README.md`).
fn db_context(oracle_context: &str) -> Option<Context> {
    Some(match oracle_context {
        "main" | "js-main" => Context::Main,
        "events" => Context::Events,
        "http" | "js-http" => Context::Http,
        "server" => Context::HttpServer,
        "location" => Context::HttpLocation,
        "if" => Context::HttpIfInLocation,
        "if-in-server" => Context::HttpIfInServer,
        "limit-except" => Context::HttpLimitExcept,
        "upstream" => Context::HttpUpstream,
        "stream" | "js-stream" => Context::Stream,
        "stream-server" => Context::StreamServer,
        "mail" => Context::Mail,
        "acme-issuer" => Context::HttpAcmeIssuer,
        "mail-server" => Context::MailServer,
        _ => return None,
    })
}

/// `(name, context, recorded status)` of every case in `directive-db.toml`.
fn oracle_cases() -> Vec<(String, String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/oracle/directive-db.toml");
    let file: toml::Table = toml::from_str(&read(&path)).expect("valid TOML");
    file.get("case")
        .and_then(toml::Value::as_array)
        .expect("cases")
        .iter()
        .map(|case| {
            let field = |v: Option<&toml::Value>| {
                v.and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let status = case.get("recorded").and_then(|r| r.get("status"));
            (field(case.get("name")), field(case.get("context")), field(status))
        })
        .collect()
}

/// Current (not removed) directives named `name` that may appear in `context`.
fn usable<'a>(
    db: &'a Database, name: &str, context: Context,
) -> Vec<&'a nginx_conf_lang::db::Directive> {
    db.lookup(name, context)
        .filter(|d| !d.is_removed())
        .collect()
}

/// The cases in `tests/oracle/directive-db.toml` are named "repeat <directive>",
/// "context <directive> in <context>" or "arity <directive> <count>", and their recorded
/// `nginx -t` verdicts must match the database. `tests/oracle.rs` already checks that the
/// recordings are current.
#[test]
fn agrees_with_the_oracle() {
    let db = database();
    let cases = oracle_cases();
    assert!(!cases.is_empty());
    let mut problems = Vec::new();
    for (name, oracle_context, status) in &cases {
        let Some(context) = db_context(oracle_context) else {
            problems.push(format!("{name:?}: no database context for {oracle_context:?}"));
            continue;
        };
        let ok = status == "ok";
        let mut words = name.split_whitespace();
        let (what, directive) = (words.next(), words.next().unwrap_or_default());
        let found = usable(db, directive, context);
        match what {
            Some("context") => {
                if found.is_empty() == ok {
                    problems.push(format!(
                        "{name:?}: nginx says {status}, database lists {context}: {}",
                        !found.is_empty()
                    ));
                }
            }
            Some("repeat") => {
                match found.as_slice() {
                    [d] if d.repeatable == Some(ok) => {}
                    [d] => {
                        problems.push(format!(
                            "{name:?}: nginx says {status}, repeatable is {:?}",
                            d.repeatable
                        ));
                    }
                    _ => problems.push(format!("{name:?}: {} entries in {context}", found.len())),
                }
            }
            Some("arity") => {
                let count: usize = words
                    .next()
                    .and_then(|w| w.parse().ok())
                    .unwrap_or(usize::MAX);
                match found.as_slice() {
                    [d] if d.arity.as_ref().is_some_and(|a| a.allows(count) == ok) => {}
                    [d] => {
                        problems
                            .push(format!("{name:?}: nginx says {status}, arity is {:?}", d.arity));
                    }
                    _ => problems.push(format!("{name:?}: {} entries in {context}", found.len())),
                }
            }
            _ => {
                problems.push(format!(
                    "{name:?}: not \"context ...\", \"repeat ...\" or \"arity ...\""
                ));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// `[settle]` entries no oracle case can confirm, with the reason.
const UNCONFIRMABLE: &[(&str, &str, &str)] = &[
    ("ngx_http_num_map_module", "num_map", "NGINX Plus"),
    ("ngx_stream_num_map_module", "num_map", "NGINX Plus"),
    ("ngx_http_oidc_module", "oidc_provider", "NGINX Plus"),
    ("ngx_http_upstream_hc_module", "match", "NGINX Plus"),
    ("ngx_stream_upstream_hc_module", "match", "NGINX Plus"),
    ("ngx_mgmt_module", "mgmt", "NGINX Plus"),
    (
        "ngx_otel_module",
        "otel_exporter",
        "nginx-otel isn't in the oracle's image",
    ),
];

/// The module family (`http`, `stream`, `mail`) of an oracle wrapper context, if it has one.
fn context_family(oracle_context: &str) -> Option<&'static str> {
    match oracle_context {
        "main" | "events" | "js-main" => None,
        c if c.starts_with("stream") || c == "js-stream" => Some("stream"),
        c if c.starts_with("mail") => Some("mail"),
        _ => Some("http"),
    }
}

/// Every overlay that settles a `[settle]` entry is confirmed by an oracle case (A50): an
/// `arity` case for an arity, a `context` case for contexts or a removal, and a `context` case
/// inside the block for a block body. nginx doesn't report deprecations, so those can't be.
#[test]
fn the_oracle_confirms_every_settle_entry() {
    let db = database();
    // (shape, module, name, database context) of every case.
    let cases: Vec<(String, String, String, Context)> = oracle_cases()
        .into_iter()
        .filter_map(|(name, oracle_context, _)| {
            let context = db_context(&oracle_context)?;
            let mut words = name.split_whitespace();
            let (shape, directive) = (words.next()?.to_owned(), words.next()?.to_owned());
            let family = context_family(&oracle_context);
            let candidates: Vec<_> = db.named(&directive).iter().collect();
            let module = match candidates.as_slice() {
                [only] => only.module.clone(),
                many => {
                    let prefix = format!("ngx_{}_", family?);
                    let mut matching = many.iter().filter(|d| d.module.starts_with(&prefix));
                    match (matching.next(), matching.next()) {
                        (Some(d), None) => d.module.clone(),
                        _ => return None,
                    }
                }
            };
            Some((shape, module, directive, context))
        })
        .collect();
    let mut problems = Vec::new();
    let entries = settle_entries();
    for (module, name, reason) in UNCONFIRMABLE {
        if !entries
            .iter()
            .any(|e| e.module == *module && e.name == *name)
        {
            problems.push(format!("{module} {name} ({reason}) is no longer in the report"));
        }
    }
    for entry in &entries {
        let (module, name) = (entry.module.as_str(), entry.name.as_str());
        if entry.category.starts_with("obsolete in the prose only")
            || UNCONFIRMABLE
                .iter()
                .any(|(m, n, _)| *m == module && *n == name)
        {
            continue;
        }
        let has = |shape: &str| {
            cases
                .iter()
                .any(|(s, m, n, _)| s == shape && m == module && n == name)
        };
        let confirmed = match settling_fields(&entry.category) {
            Some(["arity"]) => has("arity"),
            Some(["contexts"] | ["removed", "package_removed"]) => has("context"),
            Some(["body"]) => {
                match db.directive(module, name).map(|d| &d.body) {
                    Some(Body::Directives(inner)) => {
                        cases
                            .iter()
                            .any(|(s, _, _, c)| s == "context" && inner.contains(*c))
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if !confirmed {
            problems.push(format!(
                "{module} {name} ({}): no oracle case confirms its overlay",
                entry.category
            ));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

// --- spot checks of the merged data ---------------------------------------------------------

#[test]
fn lookups() {
    let db = database();
    let upstream_server: Vec<_> = db.lookup("server", Context::HttpUpstream).collect();
    assert_eq!(upstream_server.len(), 1);
    assert_eq!(
        upstream_server.first().map(|d| d.module.as_str()),
        Some("ngx_http_upstream_module")
    );
    let http_server = db.lookup("server", Context::Http).next();
    assert_eq!(
        http_server.map(|d| &d.body),
        Some(&Body::Directives([Context::HttpServer].into_iter().collect()))
    );
    assert!(
        db.lookup("include", Context::StreamUpstream)
            .next()
            .is_some(),
        "include is `any`"
    );
    assert!(db.named("no_such_directive").is_empty());

    let host = db.variable("host");
    assert_eq!(host.iter().map(|v| v.prefix).collect::<Vec<_>>(), [false]);
    let family = db.variable("http_x_forwarded_for");
    assert_eq!(family.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["http_"]);
    assert!(db.variable("no_such_variable").is_empty());
}

#[test]
fn overlays_took_effect() {
    let db = database();
    let get = |module: &str, name: &str| {
        db.directive(module, name)
            .unwrap_or_else(|| panic!("{module} {name}"))
    };
    assert_eq!(
        get("ngx_http_headers_module", "add_header").inherit,
        Some(Inherit::ArrayReplace)
    );
    assert_eq!(
        get("ngx_http_rewrite_module", "rewrite").inherit,
        Some(Inherit::NotInherited)
    );
    assert_eq!(
        get("ngx_http_proxy_module", "proxy_cache").arg(0),
        Some(&ArgKind::Ref(RefKind::ProxyCacheZone))
    );
    let Some(ArgKind::Options(options)) = get("ngx_http_proxy_module", "proxy_cache_path").arg(5)
    else {
        panic!("proxy_cache_path takes options after the path");
    };
    assert!(options.iter().any(|o| {
        o.name == "keys_zone" && o.value == Some(ArgKind::Define(RefKind::ProxyCacheZone))
    }));
    assert_eq!(
        get("ngx_http_upstream_hc_module", "match").body,
        Body::Table(TableKind::Match)
    );
    assert_eq!(
        get("ngx_http_acme_module", "acme_issuer").body,
        Body::Directives([Context::HttpAcmeIssuer].into_iter().collect())
    );
    let js_include = get("ngx_http_js_module", "js_include");
    assert!(js_include.is_removed());
    assert_eq!(
        js_include
            .deprecated
            .as_ref()
            .and_then(|d| d.replacement.as_deref()),
        Some("js_import")
    );
    assert_eq!(
        get("ngx_stream_map_module", "map").arg(1),
        Some(&ArgKind::VariableDef)
    );
    assert_eq!(
        get("ngx_http_rewrite_module", "rewrite").arg(0),
        Some(&ArgKind::Regex)
    );
    // Handler kinds from nginx.json.
    assert_eq!(get("ngx_http_core_module", "sendfile").arg(0), Some(&ArgKind::Flag));
    assert!(matches!(
        get("ngx_http_ssl_module", "ssl_protocols").arg(3),
        Some(ArgKind::Enum(_))
    ));
}

#[test]
fn third_party_modules() {
    let db = database();
    let lua = db.module("ngx_http_lua_module").map(|m| &m.source);
    assert_eq!(lua, Some(&Source::ThirdParty("lua-nginx-module".to_owned())));
    let block: Vec<_> = db
        .lookup("content_by_lua_block", Context::HttpLocation)
        .collect();
    assert_eq!(block.iter().map(|d| &d.body).collect::<Vec<_>>(), [&Body::Raw]);
    assert!(
        db.lookup("content_by_lua_block", Context::Http)
            .next()
            .is_none()
    );
    let old = db.directive("ngx_http_lua_module", "content_by_lua");
    assert_eq!(
        old.and_then(|d| d.deprecated.as_ref())
            .and_then(|d| d.replacement.as_deref()),
        Some("content_by_lua_block")
    );
    let more = db
        .lookup("more_set_headers", Context::HttpIfInLocation)
        .next();
    assert!(more.is_some_and(|d| d.doc.as_deref().is_some_and(|doc| doc.contains("-s"))));
}

#[test]
fn every_third_party_module_has_a_notice() {
    // Embedding a project's prose needs its licence notice (directive-db.md, cli.md).
    let notices = read(&data_dir().join("../../../THIRD_PARTY_NOTICES.md"));
    for module in database().modules() {
        if let Source::ThirdParty(project) = &module.source {
            assert!(
                notices.contains(&format!("\n## {project}\n")),
                "{project} in THIRD_PARTY_NOTICES.md"
            );
        }
    }
}

#[test]
fn versions_are_nginx_versions() {
    // `since`, `removed` and `deprecated.since` are compared with the `version` setting, so they
    // never hold versions of separately distributed modules or third-party projects.
    for d in database().directives() {
        let foreign = d.package.is_some() || matches!(d.source, Source::ThirdParty(_));
        if foreign {
            assert!(
                d.since.is_none() && d.removed.is_none(),
                "{} {} has nginx versions",
                d.module,
                d.name
            );
            assert!(d.deprecated.as_ref().is_none_or(|x| x.since.is_none()), "{}", d.name);
        }
    }
    let proxy_pass = database()
        .lookup("proxy_pass", Context::HttpLocation)
        .next();
    assert_eq!(proxy_pass.and_then(|d| d.since), Some(Version::new(0, 1, 0)));
}

// --- the loader's rules -----------------------------------------------------------------------

const MINI_JSON: &str = r#"{
  "generated_by": "test", "sources": {}, "nginx_versions": ["1.0.0"],
  "modules": [{ "name": "m", "url": "u", "source": "nginx-oss" }],
  "directives": [{ "name": "d", "module": "m", "source": "nginx-oss", "documented": true,
                   "contexts": ["http"], "block": false }],
  "variables": []
}"#;

fn load(overlay: &str, module: &str) -> Result<Database, String> {
    let file = |path, text| DataFile { path, text };
    let overlays = [file("o.toml", overlay)];
    let modules = [file("m.toml", module)];
    Database::from_sources(&Sources {
        json:     MINI_JSON,
        overlays: &overlays,
        modules:  &modules,
    })
    .map_err(|e| e.to_string())
}

const MODULE: &str = "[module]\nname = \"x\"\nproject = \"p\"\nurl = \"u\"\n";

#[test]
fn loader_rules() {
    assert!(load("", MODULE).is_ok());
    let err = |overlay: &str, module: &str| load(overlay, module).err().unwrap_or_default();
    // An overlay patches only what exists.
    assert!(
        err(
            "[[directive]]\nmodule = \"m\"\nname = \"e\"\nrepeatable = true\n",
            MODULE
        )
        .contains("no such directive")
    );
    assert!(
        err("[[directive]]\nname = \"d\"\nrepeatable = true\n", MODULE).contains("needs `module`")
    );
    // Typos in keys and values are errors.
    assert!(
        !err(
            "[[directive]]\nmodule = \"m\"\nname = \"d\"\nrepeatabel = true\n",
            MODULE
        )
        .is_empty()
    );
    assert!(
        !err(
            "[[directive]]\nmodule = \"m\"\nname = \"d\"\ncontexts = [\"htp\"]\n",
            MODULE
        )
        .is_empty()
    );
    assert!(!err("[[directive]]\nmodule = \"m\"\nname = \"d\"\nargs = [{ type = \"ref\", kind = \"nope\" }]\n", MODULE).is_empty());
    // A module file adds, never redefines, and has no nginx versions.
    let add = |extra: &str| {
        format!("{MODULE}[[directive]]\nname = \"d\"\ncontexts = [\"http\"]\n{extra}")
    };
    assert!(load("", &add("")).is_ok());
    assert!(
        err(
            "",
            &format!("{}[[directive]]\nname = \"d\"\ncontexts = [\"http\"]\n", add(""))
        )
        .contains("exists already")
    );
    assert!(err("", &add("since = \"1.0\"\n")).contains("nginx versions"));
    assert!(err("", &add("deprecated = { since = \"1.0\" }\n")).contains("nginx versions"));
    assert!(load("", &add("deprecated = { replacement = \"e\" }\n")).is_ok());
    assert!(
        err("", &format!("{MODULE}[[directive]]\nname = \"d\"\n")).contains("needs `contexts`")
    );
    assert!(
        err("", "[module]\nname = \"m\"\nproject = \"p\"\nurl = \"u\"\n")
            .contains("exists already")
    );
    let db = load(
        "[[directive]]\nmodule = \"m\"\nname = \"d\"\nrest = { type = \"flag\" }\n",
        &add("body = { kind = \"raw\" }\n"),
    );
    let db = db.unwrap_or_else(|e| panic!("{e}"));
    let d: Vec<_> = db
        .named("d")
        .iter()
        .map(|d| (d.module.as_str(), d.is_block(), d.arg(7).cloned()))
        .collect();
    assert_eq!(d, [("m", false, Some(ArgKind::Flag)), ("x", true, None)]);
}

/// A module file that fails partway adds nothing: the directives before the bad entry would
/// otherwise stay in the database unsorted, and the binary search of `named` would miss them.
#[test]
fn a_failed_module_file_adds_nothing() {
    let mut db = load("", MODULE).unwrap_or_else(|e| panic!("{e}"));
    let before = db.directives().to_vec();
    let bad = DataFile {
        path: "extra.toml",
        text: "[module]\nname = \"y\"\nproject = \"p\"\nurl = \"u\"\n\
               [[directive]]\nname = \"zz\"\ncontexts = [\"http\"]\n\
               [[directive]]\nname = \"a\"\ncontexts = [\"http\"]\n\
               [[directive]]\nname = \"b\"\n",
    };
    let err = db.add_module_file(&bad).err().map(|e| e.to_string());
    assert!(err.is_some_and(|e| e.contains("needs `contexts`")));
    assert_eq!(db.directives(), before);
    assert!(db.module("y").is_none());
    assert_eq!(db.named("d").len(), 1);
    // The same file, fixed, loads, and every directive is found.
    let good = DataFile {
        text: bad
            .text
            .replace("name = \"b\"\n", "name = \"b\"\ncontexts = [\"http\"]\n")
            .leak(),
        ..bad
    };
    db.add_module_file(&good).unwrap_or_else(|e| panic!("{e}"));
    for name in ["a", "b", "d", "zz"] {
        assert_eq!(db.named(name).len(), 1, "{name}");
    }
    // A directive defined twice in one file is refused.
    let twice = DataFile {
        path: "twice.toml",
        text: "[module]\nname = \"z\"\nproject = \"p\"\nurl = \"u\"\n\
               [[directive]]\nname = \"q\"\ncontexts = [\"http\"]\n\
               [[directive]]\nname = \"q\"\ncontexts = [\"http\"]\n",
    };
    let err = db.add_module_file(&twice).err().map(|e| e.to_string());
    assert!(err.is_some_and(|e| e.contains("exists already")));
}

/// `data/mime.types` is nginx's `conf/mime.types`, which `tests/corpus/vendor.py` vendors: a new
/// vendoring run that changes it fails here until the copy follows.
#[test]
fn mime_types_are_nginx_s() {
    let corpus = data_dir().join("../../../tests/corpus/nginx/mime.types");
    assert_eq!(
        read(&data_dir().join("mime.types")),
        read(&corpus),
        "copy tests/corpus/nginx/mime.types to crates/nginx-conf-lang/data/mime.types"
    );
}
