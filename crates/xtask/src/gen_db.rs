//! `cargo xtask gen-db`: generates the directive database `crates/nginx-conf-lang/data/nginx.json`
//! from the nginx.org documentation XML and the nginx (and njs) C sources, and lists where the two
//! disagree in `crates/nginx-conf-lang/data/nginx-cross-check.txt`.
//!
//! The design is in `docs/design/directive-db.md`. The repositories are cloned into
//! `target/xtask/sources/` and read from git objects.

pub mod c_facts;
pub mod c_scrape;
mod history;
pub mod sources;
mod syntax_arity;
mod xml_scrape;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context as _, Result, ensure};
use c_facts::{Arity, Body, HandlerFacts, SrcDirective};
use history::{History, Sighting, Version};
use serde::Serialize;
use sources::Repo;
use xml_scrape::{DocDirective, DocModule};

pub const NGINX_URL: &str = "https://github.com/nginx/nginx.git";
const NGINX_ORG_URL: &str = "https://github.com/nginx/nginx.org.git";
const NJS_URL: &str = "https://github.com/nginx/njs.git";

/// Documented modules that are distributed separately from nginx, with their own version numbers
/// (which `<appeared-in>` uses on their pages).
const PACKAGES: &[(&str, &str)] = &[
    ("ngx_http_js_module", "njs"),
    ("ngx_stream_js_module", "njs"),
    ("ngx_http_acme_module", "nginx-acme"),
    ("ngx_otel_module", "nginx-otel"),
];

/// Runs the generator. With `fetch`, the source clones are updated first (they are cloned if
/// missing either way).
pub fn run(root: &Path, fetch: bool) -> Result<bool> {
    let cache = root.join("target/xtask/sources");
    let mut nginx = Repo::open(&cache, "nginx.git", NGINX_URL, false, fetch)?;
    let mut nginx_org = Repo::open(&cache, "nginx.org.git", NGINX_ORG_URL, true, fetch)?;
    let mut njs = Repo::open(&cache, "njs.git", NJS_URL, false, fetch)?;

    eprintln!("reading the nginx.org documentation");
    let org_commit = nginx_org.rev_parse("HEAD")?;
    let modules = read_docs(&mut nginx_org)?;

    eprintln!("reading every nginx release");
    let history = history::scan(&mut nginx)?;
    let (newest_version, newest_tag) = history
        .versions
        .last()
        .cloned()
        .context("nginx has no release tags")?;
    let nginx_commit = nginx.rev_parse(&newest_tag)?;

    eprintln!("reading njs");
    let mut functions = history.newest_functions.clone();
    let (njs_tag, njs_dirs) = read_njs(&mut njs, &mut functions)?;
    let njs_commit = njs.rev_parse(&njs_tag)?;

    let (directives, report) = merge(&history, &njs_dirs, &functions, &modules);
    let mut variables = variables_of(&modules);
    variables.sort_by(|a, b| (&a.name, &a.module).cmp(&(&b.name, &b.module)));

    let output = Output {
        generated_by: "cargo xtask gen-db",
        sources: Sources {
            nginx_org: SourceRef {
                repository: NGINX_ORG_URL,
                tag:        None,
                commit:     org_commit.clone(),
            },
            nginx:     SourceRef {
                repository: NGINX_URL,
                tag:        Some(newest_tag.clone()),
                commit:     nginx_commit,
            },
            njs:       SourceRef {
                repository: NJS_URL,
                tag:        Some(njs_tag.clone()),
                commit:     njs_commit,
            },
        },
        nginx_versions: history
            .versions
            .iter()
            .map(|(v, _)| v.to_string())
            .collect(),
        modules: modules
            .iter()
            .map(|m| {
                OutModule {
                    name:    m.name.clone(),
                    url:     m.url.clone(),
                    source:  if m.commercial {
                        "nginx-plus"
                    } else {
                        "nginx-oss"
                    },
                    package: package_of(&m.name),
                }
            })
            .collect(),
        directives,
        variables,
    };

    let data = root.join("crates/nginx-conf-lang/data");
    fs::create_dir_all(&data)?;
    let mut json = serde_json::to_string_pretty(&output)?;
    json.push('\n');
    fs::write(data.join("nginx.json"), json)?;

    let header = format!(
        "nginx {newest_version} ({newest_tag}), nginx.org {}, njs {njs_tag}",
        org_commit.get(..12).unwrap_or(&org_commit)
    );
    let (text, count) = report.render(&header);
    fs::write(data.join("nginx-cross-check.txt"), text)?;

    eprintln!(
        "wrote {} directives, {} variables; {count} cross-check entries in \
         crates/nginx-conf-lang/data/nginx-cross-check.txt",
        output.directives.len(),
        output.variables.len()
    );
    Ok(true)
}

/// Every module page of the nginx.org documentation, sorted by module name.
fn read_docs(nginx_org: &mut Repo) -> Result<Vec<DocModule>> {
    let mut modules = Vec::new();
    for (blob, path) in nginx_org.files("HEAD", "xml/en/docs")? {
        let Some(rel) = path.strip_prefix("xml/en/docs/") else {
            continue;
        };
        // The `_head` file is a fragment the API page is generated from.
        if !rel.ends_with(".xml") || rel.ends_with("_head.xml") {
            continue;
        }
        let text = nginx_org.blob(&blob)?;
        if !text.contains("<module") {
            continue;
        }
        if let Some(module) = xml_scrape::parse(rel, &text)? {
            modules.push(module);
        }
    }
    ensure!(!modules.is_empty(), "no module pages found in nginx.org");
    modules.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(modules)
}

/// The newest njs release and the directives its nginx modules declare. Adds the files'
/// functions to `functions`.
fn read_njs(
    njs: &mut Repo, functions: &mut BTreeMap<String, String>,
) -> Result<(String, Vec<SrcDirective>)> {
    let mut tags: Vec<(Version, String)> = njs
        .tags()?
        .into_iter()
        .filter_map(|t| Some((t.parse().ok()?, t)))
        .collect();
    tags.sort();
    let (_, tag) = tags.last().cloned().context("njs has no release tags")?;
    let mut dirs = Vec::new();
    for (blob, path) in njs.files(&tag, "nginx")? {
        if path.ends_with(".c") {
            let file = c_scrape::scrape(&njs.blob(&blob)?);
            dirs.extend(c_facts::directives_of(&file, &path));
            functions.extend(file.functions);
        }
    }
    Ok((tag, dirs))
}

/// Joins the documentation to the source directives: one entry per documented directive, per
/// undocumented one of the newest release, and per removed one. Sorted by name and module.
fn merge(
    history: &History, njs_dirs: &[SrcDirective], functions: &BTreeMap<String, String>,
    modules: &[DocModule],
) -> (Vec<OutDirective>, Report) {
    let src = history
        .newest
        .iter()
        .map(|d| (d, false))
        .chain(njs_dirs.iter().map(|d| (d, true)))
        .map(|(dir, njs)| {
            Src {
                facts: c_facts::handler_facts(dir, functions),
                dir: dir.clone(),
                njs,
                matched: false,
            }
        })
        .collect();
    let mut generator = Generator {
        history,
        src,
        report: Report::default(),
        directives: Vec::new(),
    };
    generator.directives_from_docs(modules);
    generator.undocumented();
    generator.removed();
    let mut directives = generator.directives;
    directives.sort_by(|a, b| (&a.name, &a.module).cmp(&(&b.name, &b.module)));
    (directives, generator.report)
}

// --- output -------------------------------------------------------------------------------------

#[derive(Serialize)]
struct Output {
    generated_by:   &'static str,
    sources:        Sources,
    /// Every nginx release, oldest first.
    nginx_versions: Vec<String>,
    modules:        Vec<OutModule>,
    directives:     Vec<OutDirective>,
    variables:      Vec<OutVariable>,
}

#[derive(Serialize)]
struct Sources {
    nginx_org: SourceRef,
    nginx:     SourceRef,
    njs:       SourceRef,
}

#[derive(Serialize)]
struct SourceRef {
    repository: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag:        Option<String>,
    commit:     String,
}

#[derive(Serialize)]
struct OutModule {
    name:    String,
    url:     String,
    source:  &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    package: Option<&'static str>,
}

#[derive(Serialize)]
struct OutDirective {
    name:          String,
    /// The documentation page, or the C module for undocumented directives.
    module:        String,
    #[serde(skip_serializing_if = "Option::is_none")]
    c_module:      Option<String>,
    source:        &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    package:       Option<&'static str>,
    documented:    bool,
    contexts:      Vec<String>,
    block:         bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    body:          Option<Body>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arity:         Option<Arity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handler:       Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arg:           Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    values:        Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeatable:    Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    syntax:        Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default:       Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    since:         Option<String>,
    /// `<appeared-in>` of a separately distributed module, in that package's versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    package_since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deprecated:    Option<OutDeprecated>,
    #[serde(skip_serializing_if = "Option::is_none")]
    removed:       Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    doc:           String,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_url:       Option<String>,
}

#[derive(Serialize)]
struct OutDeprecated {
    #[serde(skip_serializing_if = "Option::is_none")]
    since:       Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replacement: Option<String>,
}

#[derive(Serialize)]
struct OutVariable {
    /// Without `$`. A prefix family keeps its trailing `_` (`http_`).
    name:    String,
    module:  String,
    source:  &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    package: Option<&'static str>,
    prefix:  bool,
    doc:     String,
    doc_url: String,
}

fn package_of(module: &str) -> Option<&'static str> {
    PACKAGES.iter().find(|(m, _)| *m == module).map(|(_, p)| *p)
}

fn variables_of(modules: &[DocModule]) -> Vec<OutVariable> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for module in modules {
        for var in &module.variables {
            if !seen.insert((var.name.clone(), module.name.clone())) {
                continue;
            }
            out.push(OutVariable {
                name:    var.name.clone(),
                module:  module.name.clone(),
                source:  if module.commercial || var.commercial {
                    "nginx-plus"
                } else {
                    "nginx-oss"
                },
                package: package_of(&module.name),
                prefix:  var.prefix,
                doc:     var.doc.clone(),
                doc_url: var.doc_url.clone(),
            });
        }
    }
    out
}

// --- merging ------------------------------------------------------------------------------------

/// A directive of the newest nginx release or of njs.
struct Src {
    dir:     SrcDirective,
    facts:   HandlerFacts,
    njs:     bool,
    matched: bool,
}

/// A documented directive and the source directives found for it.
struct Pending<'m> {
    module:   &'m DocModule,
    doc:      &'m DocDirective,
    package:  Option<&'static str>,
    contexts: BTreeSet<&'static str>,
    /// Contexts the design has no name for, with made-up names.
    extra:    Vec<String>,
    src:      Vec<usize>,
}

struct Generator<'a> {
    history:    &'a History,
    src:        Vec<Src>,
    report:     Report,
    directives: Vec<OutDirective>,
}

/// Which family of contexts a module page documents, from its name.
fn family(module: &str) -> &'static str {
    if module.starts_with("ngx_http_") {
        "http"
    } else if module.starts_with("ngx_stream_") {
        "stream"
    } else if module.starts_with("ngx_mail_") {
        "mail"
    } else {
        "core"
    }
}

/// The context name for a `<context>` text, or `Err` with a made-up name for contexts the design
/// doesn't know.
///
/// A bare `if` (only the rewrite module's directives use it) is either kind of `if` block.
fn doc_context(family: &str, text: &str) -> Result<&'static [&'static str], String> {
    Ok(match text {
        "" => &["any"],
        "main" => &["main"],
        "events" => &["events"],
        "http" => &["http"],
        "stream" => &["stream"],
        "mail" => &["mail"],
        "server" => {
            match family {
                "http" => &["http-server"],
                "stream" => &["stream-server"],
                "mail" => &["mail-server"],
                // The core page (`error_log`) means a server of any kind.
                _ => &["http-server", "stream-server", "mail-server"],
            }
        }
        "location" => &["http-location"],
        "if in location" => &["http-if-in-location"],
        "if" => &["http-if-in-server", "http-if-in-location"],
        "limit_except" => &["http-limit-except"],
        "upstream" => {
            if family == "stream" {
                &["stream-upstream"]
            } else {
                &["http-upstream"]
            }
        }
        // Blocks without C sources to read: nginx-acme is written in Rust, the other two are
        // NGINX Plus. Their contexts are part of the design's set all the same.
        "acme_issuer" if family == "http" => &["http-acme-issuer"],
        "oidc_provider" if family == "http" => &["http-oidc-provider"],
        "mgmt" if family == "core" => &["mgmt"],
        other => return Err(format!("{family}-{}", other.replace('_', "-"))),
    })
}

fn overlap(a: &BTreeSet<&'static str>, b: &BTreeSet<&'static str>) -> usize {
    if a.contains("any") || b.contains("any") {
        return 1;
    }
    a.intersection(b).count()
}

fn src_family(contexts: &BTreeSet<&'static str>) -> &'static str {
    for family in ["http", "stream", "mail"] {
        if contexts.iter().any(|c| c.starts_with(family)) {
            return family;
        }
    }
    "core"
}

fn list<T: AsRef<str>>(items: impl IntoIterator<Item = T>) -> String {
    items
        .into_iter()
        .map(|s| s.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Generator<'_> {
    fn directives_from_docs(&mut self, modules: &[DocModule]) {
        let mut docs = Vec::new();
        for module in modules {
            let package = package_of(&module.name);
            if package.is_some_and(|p| p != "njs") {
                self.report.add(
                    INFO_PACKAGE,
                    format!("{} ({} directives)", module.name, module.directives.len()),
                );
            }
            let family = family(&module.name);
            for doc in &module.directives {
                let mut contexts = BTreeSet::new();
                let mut extra = Vec::new();
                for text in &doc.contexts {
                    match doc_context(family, text) {
                        Ok(c) => contexts.extend(c.iter().copied()),
                        Err(made_up) => extra.push(made_up),
                    }
                }
                docs.push(Pending {
                    module,
                    doc,
                    package,
                    contexts,
                    extra,
                    src: Vec::new(),
                });
            }
        }

        // 1. Same name and overlapping contexts. 2. Same name and family, if that is the only
        // candidate (the docs and C disagree about every context). 3. Further declarations of a
        // documented directive (`error_log` is declared by four modules, documented once).
        for pending in &mut docs {
            if let Some(idx) = self.best_overlap(&pending.doc.name, &pending.contexts) {
                self.claim(idx, pending);
            }
        }
        for pending in docs
            .iter_mut()
            .filter(|p| p.src.is_empty() && !p.contexts.is_empty())
        {
            if let Some(idx) = self.only_in_family(&pending.doc.name, family(&pending.module.name))
            {
                self.claim(idx, pending);
            }
        }
        for pending in docs.iter_mut().filter(|p| !p.src.is_empty()) {
            let extra: Vec<usize> = (0..self.src.len())
                .filter(|&i| {
                    self.src.get(i).is_some_and(|s| {
                        !s.matched
                            && s.dir.name == pending.doc.name
                            && !s.dir.contexts.is_empty()
                            && s.dir.contexts.is_subset(&pending.contexts)
                    })
                })
                .collect();
            for idx in extra {
                self.claim(idx, pending);
            }
        }

        for pending in docs {
            self.emit_documented(pending);
        }
    }

    fn claim(&mut self, idx: usize, pending: &mut Pending<'_>) {
        if let Some(src) = self.src.get_mut(idx) {
            src.matched = true;
            pending.src.push(idx);
        }
    }

    /// The unmatched source directive named `name` whose contexts overlap `contexts` most.
    fn best_overlap(&self, name: &str, contexts: &BTreeSet<&'static str>) -> Option<usize> {
        self.src
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.matched && s.dir.name == name)
            .map(|(i, s)| (overlap(&s.dir.contexts, contexts), i))
            .filter(|(n, _)| *n > 0)
            .max_by_key(|(n, i)| (*n, std::cmp::Reverse(*i)))
            .map(|(_, i)| i)
    }

    /// The only unmatched source directive named `name` in the context family.
    fn only_in_family(&self, name: &str, family: &str) -> Option<usize> {
        let found: Vec<usize> = self
            .src
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                let f = src_family(&s.dir.contexts);
                !s.matched
                    && s.dir.name == name
                    && (f == family || (family == "http" && f == "core"))
            })
            .map(|(i, _)| i)
            .collect();
        match found.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    fn emit_documented(&mut self, pending: Pending<'_>) {
        let Pending {
            module,
            doc,
            package,
            contexts: doc_contexts,
            extra: extra_contexts,
            src,
        } = pending;
        let id = format!("{} {}", module.name, doc.name);
        for made_up in &extra_contexts {
            self.report
                .add(SETTLE_CONTEXT_SET, format!("{id}: {made_up}"));
        }
        let commercial = module.commercial || doc.commercial;

        let mut out = OutDirective {
            name: doc.name.clone(),
            module: module.name.clone(),
            c_module: None,
            source: if commercial {
                "nginx-plus"
            } else {
                "nginx-oss"
            },
            package,
            documented: true,
            contexts: doc_contexts
                .iter()
                .map(|c| (*c).to_owned())
                .chain(extra_contexts)
                .collect(),
            block: doc.syntax_args.iter().any(|(_, block)| *block),
            body: None,
            arity: None,
            handler: None,
            arg: None,
            values: None,
            repeatable: None,
            syntax: doc.syntax.clone(),
            default: doc.default.clone(),
            since: None,
            package_since: None,
            deprecated: None,
            removed: None,
            doc: doc.doc.clone(),
            doc_url: Some(doc.doc_url.clone()),
        };
        if package.is_some() {
            out.package_since = doc.appeared_in.iter().min().cloned();
        }

        if let Some((&first, rest)) = src.split_first() {
            let Some(primary) = self.src.get(first) else {
                return;
            };
            let (mut dir, facts, njs) = (primary.dir.clone(), primary.facts.clone(), primary.njs);
            for idx in rest {
                if let Some(other) = self.src.get(*idx) {
                    dir.contexts.extend(other.dir.contexts.iter().copied());
                }
            }
            if commercial {
                self.report.add(SETTLE_PLUS_IN_C, id.clone());
                out.source = "nginx-oss";
            }
            self.cross_check(&id, doc, &doc_contexts, &dir);
            Self::apply_src(&mut out, &dir, &facts);
            if !njs {
                self.apply_history(&mut out, &id, Some(doc), &dir.contexts);
            }
            if njs != (package == Some("njs")) {
                self.report
                    .add(SETTLE_PACKAGE, format!("{id} declared in {}", dir.file));
            }
        } else if !commercial && package.is_none_or(|p| p == "njs") {
            // NGINX Plus and other packages aren't expected in the sources scanned.
            self.without_source(&mut out, &id, &doc_contexts);
        }
        if out.block && out.body.is_none() {
            self.report.add(SETTLE_BODY_UNKNOWN, id.clone());
        }
        if doc.obsolete && out.deprecated.is_none() && out.removed.is_none() {
            out.deprecated = Some(OutDeprecated {
                since:       None,
                replacement: None,
            });
            self.report.add(SETTLE_OBSOLETE, id);
        }
        self.directives.push(out);
    }

    /// A documented directive that the newest release doesn't declare: removed, or missing.
    fn without_source(
        &mut self, out: &mut OutDirective, id: &str, doc_contexts: &BTreeSet<&'static str>,
    ) {
        let life = self.history.lifetime(&out.name, doc_contexts);
        let Some(last) = &life.last else {
            let what = if out.package == Some("njs") {
                "njs"
            } else {
                "nginx"
            };
            self.report
                .add(SETTLE_NOT_IN_C, format!("{id} (not in any {what} release)"));
            return;
        };
        out.c_module = Some(last.module.clone());
        out.contexts = last.contexts.iter().map(|c| (*c).to_owned()).collect();
        out.since = life.since.map(|v| v.to_string());
        out.removed = life.removed.map(|v| v.to_string());
        if let Some(since) = life.deprecated_since {
            out.deprecated = Some(OutDeprecated {
                since:       Some(since.to_string()),
                replacement: None,
            });
        }
        self.report.add(
            INFO_REMOVED,
            format!("{id}: {} to {}", display(life.since), display(life.removed)),
        );
    }

    fn cross_check(
        &mut self, id: &str, doc: &DocDirective, doc_contexts: &BTreeSet<&'static str>,
        dir: &SrcDirective,
    ) {
        let docs_only: Vec<_> = doc_contexts.difference(&dir.contexts).collect();
        let c_only: Vec<_> = dir.contexts.difference(doc_contexts).collect();
        if !docs_only.is_empty() || !c_only.is_empty() {
            self.report.add(
                SETTLE_CONTEXTS,
                format!(
                    "{id}: docs only [{}], C only [{}]",
                    list(docs_only.iter().map(|c| **c)),
                    list(c_only.iter().map(|c| **c))
                ),
            );
        }
        if !dir.unknown_flags.is_empty() {
            self.report
                .add(SETTLE_FLAGS, format!("{id}: {}", list(&dir.unknown_flags)));
        }
        let doc_block = doc.syntax_args.iter().any(|(_, block)| *block);
        if doc_block != dir.block {
            self.report
                .add(SETTLE_BLOCK, format!("{id}: docs {doc_block}, C {}", dir.block));
        }
        let Some(arity) = &dir.arity else {
            self.report.add(SETTLE_NO_ARITY, id.to_owned());
            return;
        };
        let lines: Vec<_> = doc
            .syntax_args
            .iter()
            .map(|(a, _)| syntax_arity::counts(a))
            .collect();
        if lines.iter().any(Option::is_none) {
            self.report
                .add(SETTLE_SYNTAX, format!("{id}: {:?}", doc.syntax));
            return;
        }
        let Some((doc_min, doc_max)) = syntax_arity::union(lines) else {
            return;
        };
        let fmt_max = |m: Option<usize>| m.map_or_else(|| "*".to_owned(), |m| m.to_string());
        let c_text = match &arity.counts {
            Some(counts) => format!("{counts:?}"),
            None => format!("{}..{}", arity.min, fmt_max(arity.max)),
        };
        let detail = format!(
            "{id}: docs {doc_min}..{}, C {c_text}: {}",
            fmt_max(doc_max),
            doc.syntax.join(" / ")
        );
        let docs_wider = doc_min < arity.min
            || arity.max.is_some_and(|c| doc_max.is_none_or(|d| d > c))
            || doc_max.is_some_and(|max| (doc_min..=max).any(|n| !arity.allows(n)));
        let c_wider =
            arity.min < doc_min || doc_max.is_some_and(|d| arity.max.is_none_or(|c| c > d));
        if docs_wider {
            self.report.add(SETTLE_ARITY, detail.clone());
        }
        if c_wider {
            // Mostly `NGX_CONF_1MORE` handlers that check the count themselves.
            self.report.add(INFO_ARITY, detail);
        }
    }

    fn apply_src(out: &mut OutDirective, dir: &SrcDirective, facts: &HandlerFacts) {
        out.c_module = Some(dir.module.clone());
        out.contexts = dir.contexts.iter().map(|c| (*c).to_owned()).collect();
        out.block = dir.block;
        out.body.clone_from(&facts.body);
        out.arity.clone_from(&dir.arity);
        out.handler = Some(dir.handler.clone());
        out.arg = facts.arg;
        out.values.clone_from(&dir.values);
        out.repeatable = facts.repeatable;
        if let Some(dep) = &dir.deprecated {
            out.deprecated = Some(OutDeprecated {
                since:       None,
                replacement: dep.replacement.clone(),
            });
        }
    }

    fn apply_history(
        &mut self, out: &mut OutDirective, id: &str, doc: Option<&DocDirective>,
        contexts: &BTreeSet<&'static str>,
    ) {
        let life = self.history.lifetime(&out.name, contexts);
        out.since = life.since.map(|v| v.to_string());
        if let (Some(dep), Some(since)) = (&mut out.deprecated, life.deprecated_since) {
            dep.since = Some(since.to_string());
        }
        if !life.gaps.is_empty() {
            self.report.add(
                INFO_GAP,
                format!(
                    "{id}: since {}, also in {}, missing from {}",
                    display(life.since),
                    display(life.earliest),
                    summarize(&life.gaps)
                ),
            );
        }
        if let (Some(doc), Some(since)) = (doc, life.since) {
            let appeared: Vec<Version> = doc
                .appeared_in
                .iter()
                .filter_map(|v| v.parse().ok())
                .collect();
            if !appeared.is_empty() && !appeared.contains(&since) {
                self.report.add(
                    INFO_APPEARED,
                    format!("{id}: history {since}, docs {}", list(&doc.appeared_in)),
                );
            }
        }
    }

    /// Directives of the newest release (or njs) that no page documents.
    fn undocumented(&mut self) {
        let pending: Vec<usize> = (0..self.src.len())
            .filter(|&i| self.src.get(i).is_some_and(|s| !s.matched))
            .collect();
        for idx in pending {
            let Some(src) = self.src.get(idx) else {
                continue;
            };
            let (dir, facts, njs) = (src.dir.clone(), src.facts.clone(), src.njs);
            let id = format!("{} {}", dir.module, dir.name);
            self.report
                .add(INFO_UNDOCUMENTED, format!("{id} ({})", dir.file));
            let mut out = OutDirective {
                name:          dir.name.clone(),
                module:        dir.module.clone(),
                c_module:      None,
                source:        "nginx-oss",
                package:       njs.then_some("njs"),
                documented:    false,
                contexts:      Vec::new(),
                block:         false,
                body:          None,
                arity:         None,
                handler:       None,
                arg:           None,
                values:        None,
                repeatable:    None,
                syntax:        Vec::new(),
                default:       None,
                since:         None,
                package_since: None,
                deprecated:    None,
                removed:       None,
                doc:           String::new(),
                doc_url:       None,
            };
            Self::apply_src(&mut out, &dir, &facts);
            if !njs {
                self.apply_history(&mut out, &id, None, &dir.contexts);
            }
            self.directives.push(out);
        }
        for src in &self.src {
            if src.dir.block && src.facts.body.is_none() {
                self.report.add(
                    SETTLE_BODY,
                    format!("{} {} ({})", src.dir.module, src.dir.name, src.dir.handler),
                );
            }
        }
    }

    /// Directives that some release had and the newest doesn't, unless already emitted. One entry
    /// per name and context, even if the directive moved between modules (`imap` → `mail`).
    fn removed(&mut self) {
        let newest = self.history.versions.len().saturating_sub(1);
        let mut found = Vec::new();
        for (name, sightings) in &self.history.by_name {
            // The last sighting per module, newest first.
            let mut last_by_module: BTreeMap<&str, (usize, &Rc<Sighting>)> = BTreeMap::new();
            for (idx, s) in sightings {
                let entry = last_by_module.entry(s.module.as_str()).or_insert((*idx, s));
                if *idx >= entry.0 {
                    *entry = (*idx, s);
                }
            }
            let mut candidates: Vec<_> = last_by_module.into_values().collect();
            candidates.sort_by_key(|(idx, _)| std::cmp::Reverse(*idx));
            let mut taken: Vec<BTreeSet<&'static str>> = self
                .directives
                .iter()
                .filter(|d| d.name == *name)
                .map(|d| {
                    d.contexts
                        .iter()
                        .filter_map(|c| c_facts::context_of_name(c))
                        .collect()
                })
                .collect();
            for (last, sighting) in candidates {
                if last == newest
                    || taken
                        .iter()
                        .any(|t| history::contexts_overlap(t, &sighting.contexts))
                {
                    continue;
                }
                let life = self.history.lifetime_where(name, |s| {
                    history::contexts_overlap(&s.contexts, &sighting.contexts)
                });
                taken.push(sighting.contexts.clone());
                found.push((name.clone(), life));
            }
        }
        for (name, life) in found {
            let Some(last) = &life.last else { continue };
            self.directives.push(OutDirective {
                name,
                module: last.module.clone(),
                c_module: Some(last.module.clone()),
                source: "nginx-oss",
                package: None,
                documented: false,
                contexts: last.contexts.iter().map(|c| (*c).to_owned()).collect(),
                block: false,
                body: None,
                arity: None,
                handler: None,
                arg: None,
                values: None,
                repeatable: None,
                syntax: Vec::new(),
                default: None,
                since: life.since.map(|v| v.to_string()),
                package_since: None,
                deprecated: life.deprecated_since.map(|since| {
                    OutDeprecated {
                        since:       Some(since.to_string()),
                        replacement: None,
                    }
                }),
                removed: life.removed.map(|v| v.to_string()),
                doc: String::new(),
                doc_url: None,
            });
        }
    }
}

fn display(version: Option<Version>) -> String {
    version.map_or_else(|| "?".to_owned(), |v| v.to_string())
}

/// `1.0.1 1.0.2 1.0.3 1.1.0` → `1.0.1-1.0.3 1.1.0`-style summary of consecutive releases.
fn summarize(versions: &[Version]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut run: Option<(Version, Version)> = None;
    for &v in versions {
        run = match run {
            Some((start, end)) if end.0 == v.0 && end.1 == v.1 && end.2 + 1 == v.2 => {
                Some((start, v))
            }
            Some((start, end)) => {
                out.push(range(start, end));
                Some((v, v))
            }
            None => Some((v, v)),
        };
    }
    if let Some((start, end)) = run {
        out.push(range(start, end));
    }
    out.join(" ")
}

fn range(start: Version, end: Version) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

/// Cross-check report categories. `[settle]` entries each need a decision, normally an overlay;
/// `[info]` entries are facts the generator already handled, listed for review.
const INFO_APPEARED: &str = "[info] history: first release differs from <appeared-in>";
const INFO_ARITY: &str = "[info] arity: C allows counts the docs don't show";
const INFO_GAP: &str =
    "[info] history: also in older releases, before a gap (since is after the gap)";
const INFO_PACKAGE: &str = "[info] no C sources scanned: separately distributed module";
const INFO_REMOVED: &str = "[info] documented, removed from nginx";
const INFO_UNDOCUMENTED: &str = "[info] in the C sources, not documented";
const SETTLE_ARITY: &str = "[settle] arity: docs allow counts C rejects";
const SETTLE_BLOCK: &str = "[settle] block in one, not the other";
const SETTLE_BODY: &str = "[settle] block body not recognised in the handler";
const SETTLE_BODY_UNKNOWN: &str = "[settle] block body unknown (no C handler to read it from)";
const SETTLE_CONTEXTS: &str = "[settle] contexts differ";
const SETTLE_CONTEXT_SET: &str = "[settle] context not in the design's context set";
const SETTLE_FLAGS: &str = "[settle] unknown flags in C";
const SETTLE_NOT_IN_C: &str = "[settle] documented, not in the C sources";
const SETTLE_NO_ARITY: &str = "[settle] no arity flag in C";
const SETTLE_OBSOLETE: &str = "[settle] obsolete in the prose only";
const SETTLE_PACKAGE: &str = "[settle] documented and declared in different packages";
const SETTLE_PLUS_IN_C: &str =
    "[settle] documented as NGINX Plus only, but in the open source C sources";
const SETTLE_SYNTAX: &str = "[settle] syntax line not understood";

/// Cross-check findings, grouped by category.
#[derive(Default)]
struct Report {
    entries: BTreeMap<&'static str, BTreeSet<String>>,
}

impl Report {
    fn add(&mut self, category: &'static str, entry: String) {
        self.entries.entry(category).or_default().insert(entry);
    }

    fn render(&self, header: &str) -> (String, usize) {
        let mut out = String::new();
        let count: usize = self.entries.values().map(BTreeSet::len).sum();
        let _ = writeln!(
            out,
            "# Where the nginx.org documentation and the C sources disagree, or a fact needs a\n\
             # decision. Written by `cargo xtask gen-db`, don't edit. Each entry of a [settle]\n\
             # category needs a decision: an overlay (data/overlays/) or a fix to the scraper.\n\
             # [info] categories list what the generator decided by itself, for review.\n\
             #\n\
             # Sources: {header}\n\
             # {count} entries"
        );
        for (category, entries) in &self.entries {
            let _ = writeln!(out, "\n## {category} ({})\n", entries.len());
            for entry in entries {
                let _ = writeln!(out, "{entry}");
            }
        }
        (out, count)
    }
}
