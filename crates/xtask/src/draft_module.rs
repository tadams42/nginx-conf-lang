//! `cargo xtask draft-module`: a first draft of a third-party module file
//! (`crates/nginx-conf-lang/data/modules/*.toml`) from a checkout of the module.
//!
//! Contexts, arity, block-ness, argument kind and repeatability come from the module's
//! `ngx_command_t` arrays, read by the same scraper as `gen-db` ("C wins"). Syntax lines, defaults
//! and prose come from the agentzh-style README (`syntax:` / `default:` / `context:` / `phase:`
//! under a `Directives` heading). Where the README's contexts differ from C, the draft says so in
//! a comment. The draft is corrected by hand before it is committed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result, bail};

use crate::gen_db::c_facts::{self, SrcDirective};
use crate::gen_db::c_scrape;
use crate::gen_db::sources::Repo;

/// Writes the draft for the checkout `dir` to stdout. `url` is the project's home page.
pub fn run(root: &Path, dir: &Path, url: &str) -> Result<bool> {
    let project = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("checkout directory has no name")?
        .to_owned();
    let commit = git_head(dir)?;

    // Stock slot handlers (`ngx_conf_set_flag_slot`, ...) live in nginx itself; their bodies say
    // whether a repeat is "is duplicate". Read them from the `gen-db` clone.
    let mut functions = nginx_functions(root)?;
    let mut directives: Vec<SrcDirective> = Vec::new();
    for entry in fs::read_dir(dir.join("src")).context("reading src/")? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "c") {
            let text = fs::read_to_string(&path)?;
            let file = c_scrape::scrape(&text);
            let rel = path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .display()
                .to_string();
            directives.extend(c_facts::directives_of(&file, &rel));
            functions.extend(file.functions);
        }
    }
    if directives.is_empty() {
        bail!("no ngx_command_t entries under {}/src", dir.display());
    }
    directives.sort_by(|a, b| a.name.cmp(&b.name));
    let module = directives
        .first()
        .map_or_else(String::new, |d| d.module.clone());

    let readme = fs::read_to_string(dir.join("README.markdown"))
        .or_else(|_missing| fs::read_to_string(dir.join("README.md")))
        .context("reading the README")?;
    let docs = readme_directives(&readme, url);

    let mut out = String::new();
    writeln!(
        out,
        "# {project}: drafted by `cargo xtask draft-module` from {url} at {commit}, then \
         corrected by hand.\n# Contexts, arity and argument kinds come from the C sources, \
         prose from the README (BSD licence, see THIRD_PARTY_NOTICES.md).\n"
    )?;
    writeln!(
        out,
        "[module]\nname = {}\nproject = {}\nurl = {}",
        q(&module),
        q(&project),
        q(url)
    )?;
    for d in &directives {
        let facts = c_facts::handler_facts(d, &functions);
        out.push_str(&entry(d, &facts, docs.get(d.name.as_str()), &module, url)?);
    }
    for name in docs.keys() {
        if !directives.iter().any(|d| d.name == *name) {
            writeln!(out, "\n# README documents {name}, which the C sources don't declare")?;
        }
    }
    print!("{out}");
    Ok(true)
}

/// The draft `[[directive]]` table of `d`.
fn entry(
    d: &SrcDirective, facts: &c_facts::HandlerFacts, doc: Option<&DocEntry>, module: &str,
    url: &str,
) -> Result<String> {
    let mut out = String::from("\n[[directive]]\n");
    if d.module != module {
        writeln!(out, "# C module {} differs from the file's", d.module)?;
    }
    writeln!(out, "name = {}", q(&d.name))?;
    let contexts: Vec<&str> = d.contexts.iter().copied().collect();
    writeln!(
        out,
        "contexts = [{}]",
        contexts.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ")
    )?;
    if let Some(doc) = doc
        && let Some(readme_contexts) = &doc.contexts
        && readme_contexts != &contexts
    {
        writeln!(out, "# README contexts: {}", readme_contexts.join(", "))?;
    }
    if d.block {
        let body = if d.name.ends_with("_by_lua_block") || d.name.ends_with("_lua_block") {
            "{ kind = \"raw\" }".to_owned()
        } else {
            match &facts.body {
                Some(c_facts::Body::Directives { contexts }) => {
                    format!(
                        "{{ kind = \"directives\", contexts = [{}] }}",
                        contexts.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ")
                    )
                }
                Some(c_facts::Body::Table { table }) => {
                    format!(
                        "{{ kind = \"table\", table = {} }} # FIXME: a known table kind?",
                        q(table)
                    )
                }
                None => "{ kind = \"raw\" } # FIXME: body not read from C".to_owned(),
            }
        };
        writeln!(out, "body = {body}")?;
    }
    if let Some(a) = &d.arity {
        let mut parts = vec![format!("min = {}", a.min)];
        if let Some(max) = a.max {
            parts.push(format!("max = {max}"));
        }
        if let Some(counts) = &a.counts {
            parts.push(format!("counts = {counts:?}"));
        }
        writeln!(out, "arity = {{ {} }}", parts.join(", "))?;
    }
    if let Some(arg) = toml_arg(facts.arg, d.values.as_deref()) {
        writeln!(out, "{arg}")?;
    }
    if let Some(repeatable) = facts.repeatable {
        writeln!(out, "repeatable = {repeatable}")?;
    }
    match doc {
        Some(doc) => {
            writeln!(
                out,
                "syntax = [{}]",
                doc.syntax
                    .iter()
                    .map(|s| q(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
            if let Some(default) = &doc.default {
                writeln!(out, "default = {}", q(default))?;
            }
            writeln!(out, "doc_url = {}", q(&format!("{url}#{}", anchor(&d.name))))?;
            writeln!(out, "doc = {}", multiline(&doc.prose))?;
        }
        None => out.push_str("# not documented in the README\n"),
    }
    Ok(out)
}

fn git_head(dir: &Path) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!("{} is not a git checkout", dir.display());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Every function of nginx's `src/core` and `src/http`, from the default branch of the `gen-db`
/// clone (cloned if missing).
fn nginx_functions(root: &Path) -> Result<BTreeMap<String, String>> {
    let cache = root.join("target/xtask/sources");
    let mut nginx = Repo::open(&cache, "nginx.git", crate::gen_db::NGINX_URL, false, false)?;
    let mut functions = BTreeMap::new();
    for dir in ["src/core", "src/http"] {
        for (id, path) in nginx.files("HEAD", dir)? {
            if path.ends_with(".c") {
                functions.extend(c_scrape::scrape(&nginx.blob(&id)?).functions);
            }
        }
    }
    Ok(functions)
}

/// The TOML `args`/`rest` line for a handler's argument kind, as the loader would derive it from
/// `nginx.json`.
fn toml_arg(arg: Option<&str>, values: Option<&[String]>) -> Option<String> {
    let enum_values = || {
        let values = values.unwrap_or_default();
        format!(
            "{{ type = \"enum\", values = [{}] }}",
            values.iter().map(|v| q(v)).collect::<Vec<_>>().join(", ")
        )
    };
    Some(match arg? {
        "flag" => "args = [{ type = \"flag\" }]".to_owned(),
        "size" | "complex-size" => "args = [{ type = \"size\" }]".to_owned(),
        "time" => "args = [{ type = \"time\" }]".to_owned(),
        "number" => "args = [{ type = \"number\" }]".to_owned(),
        "path" => "args = [{ type = \"path\" }]".to_owned(),
        "complex" => "args = [{ type = \"complex\" }]".to_owned(),
        "enum" => format!("args = [{}]", enum_values()),
        "bitmask" => format!("rest = {}", enum_values()),
        "bufs" => "args = [{ type = \"number\" }, { type = \"size\" }]".to_owned(),
        "keyval" => "args = [{ type = \"complex\" }, { type = \"complex\" }]".to_owned(),
        _ => return None,
    })
}

/// A directive's entry in the README.
#[derive(Debug, Default)]
struct DocEntry {
    syntax:   Vec<String>,
    default:  Option<String>,
    contexts: Option<Vec<&'static str>>,
    prose:    String,
}

/// The entries under the README's `Directives` heading, by name. `url` makes the README's
/// in-page links (`(#foo)`) absolute.
fn readme_directives(readme: &str, url: &str) -> BTreeMap<String, DocEntry> {
    let lines: Vec<&str> = readme.lines().collect();
    let is_rule = |i: usize, c: char| {
        lines
            .get(i)
            .is_some_and(|l| l.len() >= 3 && l.chars().all(|x| x == c))
    };
    let mut entries = BTreeMap::new();
    let mut in_section = false;
    let mut current: Option<(String, DocEntry)> = None;
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        if is_rule(i + 1, '=') {
            in_section = line.trim() == "Directives";
            if let Some((name, entry)) = current.take() {
                entries.insert(name, entry);
            }
            i += 2;
            continue;
        }
        if !in_section {
            i += 1;
            continue;
        }
        if is_rule(i + 1, '-') {
            if let Some((name, entry)) = current.take() {
                entries.insert(name, entry);
            }
            current = Some((line.trim().to_owned(), DocEntry::default()));
            i += 2;
            continue;
        }
        if let Some((_, entry)) = &mut current {
            if let Some(v) = field(line, "syntax") {
                entry.syntax.push(v);
            } else if let Some(v) = field(line, "default") {
                entry.default = (!v.is_empty() && v != "no").then_some(v);
            } else if let Some(v) = field(line, "context") {
                entry.contexts = Some(readme_contexts(&v));
            } else if field(line, "phase").is_some() || line.starts_with("[Back to TOC]") {
            } else {
                entry
                    .prose
                    .push_str(&line.replace("](#", &format!("]({url}#")));
                entry.prose.push('\n');
            }
        }
        i += 1;
    }
    if let Some((name, entry)) = current.take() {
        entries.insert(name, entry);
    }
    for entry in entries.values_mut() {
        entry.prose = entry.prose.trim().to_owned();
    }
    entries
}

/// `**name:** *value*` -> `value`, entities decoded.
fn field(line: &str, name: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(&format!("**{name}:**"))?.trim();
    let rest = rest.strip_prefix('*').unwrap_or(rest);
    let rest = rest.strip_suffix('*').unwrap_or(rest);
    Some(
        rest.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&amp;", "&")
            .replace("\\*", "*")
            .trim()
            .to_owned(),
    )
}

/// README context words (`http, server, location, location if`) as context names, sorted like
/// the C side.
fn readme_contexts(text: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = text
        .split(',')
        .filter_map(|c| {
            Some(match c.trim() {
                "http" => "http",
                "server" => "http-server",
                "location" => "http-location",
                "server if" | "if in server" => "http-if-in-server",
                "location if" | "if in location" | "if" => "http-if-in-location",
                "upstream" => "http-upstream",
                _ => return None,
            })
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// GitHub's heading anchor for a directive name.
fn anchor(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// A TOML basic string.
fn q(s: &str) -> String { toml_edit::Value::from(s).to_string().trim().to_owned() }

/// A TOML multi-line literal string when possible, so prose keeps its backslashes and newlines.
fn multiline(s: &str) -> String {
    if s.contains("'''") || s.ends_with('\'') {
        q(s)
    } else {
        format!("'''\n{s}'''")
    }
}
