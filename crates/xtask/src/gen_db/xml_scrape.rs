//! Reader of the module pages of the nginx.org documentation (`xml/en/docs/**/*.xml`).
//!
//! A module page has a `<module>` root, `<directive>` elements in `<section id="directives">`, and
//! variables as `<tag-name><var>$name</var></tag-name>` anywhere. The prose is converted to
//! Markdown, with links made absolute against `https://nginx.org`.

use std::fmt::Write as _;
use std::sync::LazyLock;

use anyhow::{Context as _, Result};
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};

pub const SITE: &str = "https://nginx.org";

/// One module page.
#[derive(Debug, Clone)]
pub struct DocModule {
    /// File stem, e.g. `ngx_http_proxy_module`.
    pub name:       String,
    /// Absolute URL of the page.
    pub url:        String,
    /// Whether the summary says the whole module is part of the commercial subscription.
    pub commercial: bool,
    pub directives: Vec<DocDirective>,
    pub variables:  Vec<DocVariable>,
}

#[derive(Debug, Clone)]
pub struct DocDirective {
    pub name:        String,
    /// Display lines, `name args;` or `name args { ... }`.
    pub syntax:      Vec<String>,
    /// The argument part of each syntax line, with whether it opens a block.
    pub syntax_args: Vec<(String, bool)>,
    pub default:     Option<String>,
    /// `<context>` texts, `""` for the empty one (`include`, "any").
    pub contexts:    Vec<String>,
    pub appeared_in: Vec<String>,
    pub commercial:  bool,
    /// The prose says the directive is obsolete or was removed.
    pub obsolete:    bool,
    pub doc:         String,
    pub doc_url:     String,
}

#[derive(Debug, Clone)]
pub struct DocVariable {
    /// Without `$`. A prefix family keeps its trailing `_` (`http_`).
    pub name:       String,
    pub prefix:     bool,
    pub commercial: bool,
    pub doc:        String,
    pub doc_url:    String,
}

/// Entities the module DTD defines, which a parser without DTD processing would reject.
fn substitute_entities(text: &str) -> String {
    text.replace("&mdash;", "\u{a0}— ")
        .replace("&nbsp;", "\u{a0}")
}

/// A note that a directive or variable is NGINX Plus only. "This functionality" is how the
/// `*_cache_purge` directives say it; "was available" means it is open source now.
static COMMERCIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[Tt]his (?:directive|functionality|variable) is available as (?:a )?part of our")
        .unwrap_or_else(|_| unreachable!())
});
/// A note that a whole module is NGINX Plus only, or was until it was superseded.
static COMMERCIAL_MODULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[Tt]his module (?:is|was) available as (?:a )?part of our")
        .unwrap_or_else(|_| unreachable!())
});
static OBSOLETE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("obsolete since version|made obsolete in version|was removed in version")
        .unwrap_or_else(|_| unreachable!())
});

/// Parses one page. `path` is relative to `xml/en/docs`, e.g. `http/ngx_http_proxy_module.xml`.
/// Returns `None` for pages that aren't module pages.
pub fn parse(path: &str, text: &str) -> Result<Option<DocModule>> {
    let text = substitute_entities(text);
    let doc = Document::parse_with_options(
        &text,
        ParsingOptions {
            allow_dtd: true,
            ..ParsingOptions::default()
        },
    )
    .with_context(|| format!("parsing {path}"))?;
    let root = doc.root_element();
    if !root.has_tag_name("module") {
        return Ok(None);
    }
    let name = path
        .rsplit('/')
        .next()
        .and_then(|f| f.strip_suffix(".xml"))
        .unwrap_or(path)
        .to_owned();
    let link = root.attribute("link").map_or_else(
        || format!("/en/docs/{}", path.replace(".xml", ".html")),
        str::to_owned,
    );
    let ctx = Ctx { link: &link };
    let url = format!("{SITE}{link}");

    let commercial = root
        .children()
        .filter(|n| n.has_tag_name("section") && n.attribute("id") == Some("summary"))
        .any(|s| {
            COMMERCIAL_MODULE.is_match(&collapse(&plain_text(s))) && contains_commercial_tag(s)
        });

    let directives = root
        .descendants()
        .filter(|n| n.has_tag_name("directive"))
        .map(|n| directive(n, &ctx, &url))
        .collect();

    let mut variables = Vec::new();
    for tag in root.descendants().filter(|n| n.has_tag_name("tag-name")) {
        let vars: Vec<_> = tag.children().filter(|n| n.has_tag_name("var")).collect();
        if vars.is_empty() {
            continue;
        }
        let prefix = tag.children().any(|n| n.has_tag_name("value"));
        let desc = tag.next_siblings().skip(1).find(Node::is_element);
        let desc = desc.filter(|n| n.has_tag_name("tag-desc"));
        let doc = desc.map_or_else(String::new, |d| blocks(d, &ctx));
        let commercial = desc.is_some_and(|d| {
            COMMERCIAL.is_match(&collapse(&plain_text(d))) && contains_commercial_tag(d)
        });
        let anchor = tag.attribute("id").map(|id| format!("{url}#{id}"));
        for var in vars {
            let var_name = plain_text(var);
            let var_name = var_name
                .trim()
                .trim_start_matches('$')
                .trim_end_matches(',');
            variables.push(DocVariable {
                name: var_name.to_owned(),
                prefix,
                commercial,
                doc: doc.clone(),
                doc_url: anchor.clone().unwrap_or_else(|| url.clone()),
            });
        }
    }

    Ok(Some(DocModule {
        name,
        url,
        commercial,
        directives,
        variables,
    }))
}

fn directive(node: Node<'_, '_>, ctx: &Ctx<'_>, page_url: &str) -> DocDirective {
    let name = node.attribute("name").unwrap_or_default().to_owned();
    let mut syntax = Vec::new();
    let mut syntax_args = Vec::new();
    let mut defaults = Vec::new();
    let mut contexts = Vec::new();
    let mut appeared_in = Vec::new();
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "syntax" => {
                let args = collapse(&plain_text(child));
                let block = child.attribute("block") == Some("yes");
                let mut line = name.clone();
                if !args.is_empty() {
                    line.push(' ');
                    line.push_str(&args);
                }
                line.push_str(if block { " { ... }" } else { ";" });
                syntax.push(line);
                syntax_args.push((args, block));
            }
            "default" => {
                let text = plain_text(child);
                let text = text.trim();
                if !text.is_empty() {
                    defaults.push(text.to_owned());
                }
            }
            "context" => contexts.push(collapse(&plain_text(child))),
            "appeared-in" => appeared_in.push(plain_text(child).trim().to_owned()),
            _ => {}
        }
    }
    let prose = plain_text(node);
    DocDirective {
        commercial: COMMERCIAL.is_match(&collapse(&prose)) && contains_commercial_tag(node),
        obsolete: OBSOLETE.is_match(&collapse(&prose)),
        doc: blocks(node, ctx),
        doc_url: format!("{page_url}#{name}"),
        name,
        syntax,
        syntax_args,
        default: (!defaults.is_empty()).then(|| defaults.join("\n")),
        contexts,
        appeared_in,
    }
}

fn contains_commercial_tag(node: Node<'_, '_>) -> bool {
    node.descendants()
        .any(|n| n.has_tag_name("commercial_version"))
}

/// All text below `node`, without markup.
fn plain_text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter_map(|n| n.text().filter(|_| n.is_text()))
        .collect()
}

/// Collapses runs of whitespace (but not no-break spaces) into one space and trims.
fn collapse(text: &str) -> String {
    text.split(|c: char| c.is_ascii_whitespace())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

// --- Markdown -----------------------------------------------------------------------------------

struct Ctx<'a> {
    /// The page's `link` attribute, e.g. `/en/docs/http/ngx_http_proxy_module.html`.
    link: &'a str,
}

impl Ctx<'_> {
    /// Resolves a `<link>` the way `xsls/link.xsls` does.
    fn href(&self, node: Node<'_, '_>) -> Option<String> {
        if let Some(url) = node.attribute("url") {
            return Some(if url.starts_with('/') {
                format!("{SITE}{url}")
            } else {
                url.to_owned()
            });
        }
        let id = node.attribute("id");
        let Some(doc) = node.attribute("doc") else {
            return id.map(|id| format!("{SITE}{}#{id}", self.link));
        };
        let target = doc
            .strip_suffix(".xml")
            .map_or_else(|| doc.to_owned(), |d| format!("{d}.html"));
        let mut parts: Vec<&str> = self.link.split('/').collect();
        parts.pop(); // the page's own file name
        for part in target.split('/') {
            match part {
                ".." => {
                    parts.pop();
                }
                "." | "" => {}
                part => parts.push(part),
            }
        }
        let mut url = format!("{SITE}{}", parts.join("/"));
        if !url.ends_with(".html") && !url.ends_with('/') {
            url.push('/');
        }
        if let Some(id) = id {
            url.push('#');
            url.push_str(id);
        }
        Some(url)
    }
}

/// Elements rendered as blocks. Everything else is inline.
fn is_block(node: Node<'_, '_>) -> bool {
    matches!(node.tag_name().name(), "para" | "note" | "example" | "list")
}

/// Elements of a `<directive>` that aren't prose.
fn is_directive_header(node: Node<'_, '_>) -> bool {
    matches!(
        node.tag_name().name(),
        "syntax" | "default" | "context" | "appeared-in"
    )
}

/// Renders the children of `node` as Markdown blocks separated by blank lines.
fn blocks(node: Node<'_, '_>, ctx: &Ctx<'_>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut inline_buf = String::new();
    let flush = |buf: &mut String, out: &mut Vec<String>| {
        let text = collapse(buf);
        if !text.is_empty() {
            out.push(text);
        }
        buf.clear();
    };
    for child in node.children() {
        if child.is_element() && is_directive_header(child) {
            continue;
        }
        if child.is_element() && is_block(child) {
            flush(&mut inline_buf, &mut out);
            let block = block(child, ctx);
            if !block.trim().is_empty() {
                out.push(block);
            }
        } else {
            inline(child, ctx, &mut inline_buf);
        }
    }
    flush(&mut inline_buf, &mut out);
    out.join("\n\n")
}

fn block(node: Node<'_, '_>, ctx: &Ctx<'_>) -> String {
    match node.tag_name().name() {
        "note" => {
            blocks(node, ctx)
                .lines()
                .map(|l| {
                    if l.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {l}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "example" => {
            let code = plain_text(node);
            let code = code.trim_matches('\n').trim_end();
            let fence = if code.contains("```") { "~~~~" } else { "```" };
            format!("{fence}nginx\n{code}\n{fence}")
        }
        "list" => list(node, ctx),
        _ => blocks(node, ctx),
    }
}

fn list(node: Node<'_, '_>, ctx: &Ctx<'_>) -> String {
    let ordered = node.attribute("type") == Some("enum");
    let mut items = Vec::new();
    let mut n = 0_usize;
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "listitem" => {
                n += 1;
                let marker = if ordered {
                    format!("{n}.")
                } else {
                    "-".to_owned()
                };
                items.push(item(&marker, &blocks(child, ctx)));
            }
            "tag-name" => {
                let mut term = String::new();
                for c in child.children() {
                    inline(c, ctx, &mut term);
                }
                items.push(format!("- {}", collapse(&term)));
            }
            "tag-desc" => {
                let desc = blocks(child, ctx);
                if !desc.is_empty() {
                    let indented = desc
                        .lines()
                        .map(|l| {
                            if l.is_empty() {
                                String::new()
                            } else {
                                format!("  {l}")
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if let Some(last) = items.last_mut() {
                        last.push_str("\n\n");
                        last.push_str(&indented);
                    }
                }
            }
            _ => {}
        }
    }
    items.join("\n\n")
}

/// A list item: the marker, then the content indented to line up after it.
fn item(marker: &str, content: &str) -> String {
    let pad = " ".repeat(marker.len() + 1);
    let mut out = String::new();
    for (i, line) in content.lines().enumerate() {
        if i == 0 {
            out.push_str(marker);
            out.push(' ');
        } else {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(&pad);
            }
        }
        out.push_str(line);
    }
    out
}

fn code(text: &str) -> String {
    let text = collapse(text);
    if text.is_empty() {
        return String::new();
    }
    if text.contains('`') {
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

/// Appends the inline Markdown of `node` to `out`. Whitespace is collapsed later.
fn inline(node: Node<'_, '_>, ctx: &Ctx<'_>, out: &mut String) {
    if node.is_text() {
        out.push_str(&escape(node.text().unwrap_or_default()));
        return;
    }
    if !node.is_element() {
        return;
    }
    let children = |out: &mut String| {
        for child in node.children() {
            if child.is_element() && is_block(child) {
                // Rare: a block inside inline markup. Keep its text.
                out.push(' ');
                out.push_str(&collapse(&plain_text(child)));
                out.push(' ');
            } else {
                inline(child, ctx, out);
            }
        }
    };
    match node.tag_name().name() {
        "literal" | "command" | "path" | "header" | "c-def" | "c-func" | "var" => {
            out.push_str(&code(&plain_text(node)));
        }
        "value" | "emphasis" => {
            let mut inner = String::new();
            children(&mut inner);
            let inner = collapse(&inner);
            if !inner.is_empty() {
                out.push('*');
                out.push_str(&inner);
                out.push('*');
            }
        }
        "http-status" => {
            let code = node.attribute("code").unwrap_or_default();
            let text = node.attribute("text").unwrap_or_default();
            let _ = write!(out, "{code} ({text})");
        }
        "link" => {
            let mut text = String::new();
            children(&mut text);
            let mut text = collapse(&text);
            if text.is_empty() {
                text = node
                    .attribute("id")
                    .or_else(|| {
                        node.attribute("doc")
                            .and_then(|d| d.rsplit('/').next())
                            .and_then(|d| d.strip_suffix(".xml"))
                    })
                    .map_or_else(String::new, code);
            }
            match ctx.href(node) {
                Some(href) => {
                    let _ = write!(out, "[{text}]({href})");
                }
                None => out.push_str(&text),
            }
        }
        _ => children(out),
    }
}

/// Escapes characters that would start Markdown markup in plain prose.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<?xml version="1.0"?>
<!DOCTYPE module SYSTEM "../../../../dtd/module.dtd">
<module name="Module ngx_http_demo_module"
        link="/en/docs/http/ngx_http_demo_module.html"
        lang="en"
        rev="3">
<section id="summary">
<para>Demo&nbsp;module.</para>
</section>
<section id="directives" name="Directives">
<directive name="demo">
<syntax><literal>on</literal> | <literal>off</literal></syntax>
<syntax block="yes"><value>name</value> [<literal>x</literal>=<value>n</value>]</syntax>
<default>off</default>
<context>http</context>
<context>if in location</context>
<appeared-in>1.25.1</appeared-in>
<para>
Enables the <link id="other">other</link> thing, see
<link doc="ngx_http_core_module.xml" id="root"/> and <link doc="../ngx_core_module.xml"/>.
Uses <var>$host</var> as a_b.
</para>
<para>
<list type="tag">
<tag-name><literal>key</literal></tag-name>
<tag-desc>a key
<example>
demo on;
</example>
</tag-desc>
</list>
</para>
<para>
<note>This directive is available as part of our
<commercial_version>commercial subscription</commercial_version>.
</note>
</para>
</directive>
</section>
<section id="variables" name="Embedded Variables">
<list type="tag">
<tag-name id="var_demo_"><var>$demo_</var><value>name</value></tag-name>
<tag-desc>a family</tag-desc>
</list>
</section>
</module>
"#;

    #[test]
    #[expect(clippy::panic, reason = "test")]
    fn parses_a_module_page() {
        let module = parse("http/ngx_http_demo_module.xml", PAGE)
            .unwrap_or_else(|e| panic!("{e:#}"))
            .unwrap_or_else(|| unreachable!());
        assert_eq!(module.name, "ngx_http_demo_module");
        assert!(!module.commercial);
        let d = &module.directives[0];
        assert_eq!(d.syntax, ["demo on | off;", "demo name [x=n] { ... }"]);
        assert_eq!(d.default.as_deref(), Some("off"));
        assert_eq!(d.contexts, ["http", "if in location"]);
        assert_eq!(d.appeared_in, ["1.25.1"]);
        assert!(d.commercial);
        assert_eq!(
            d.doc_url,
            "https://nginx.org/en/docs/http/ngx_http_demo_module.html#demo"
        );
        let expected =
            "Enables the [other](https://nginx.org/en/docs/http/ngx_http_demo_module.html#other) \
thing, see [`root`](https://nginx.org/en/docs/http/ngx_http_core_module.html#root) and \
[`ngx_core_module`](https://nginx.org/en/docs/ngx_core_module.html). Uses `$host` as a\\_b.

- `key`

  a key

  ```nginx
  demo on;
  ```

> This directive is available as part of our commercial subscription.";
        assert_eq!(d.doc, expected);

        let v = &module.variables[0];
        assert_eq!((v.name.as_str(), v.prefix), ("demo_", true));
        assert_eq!(v.doc, "a family");
        assert_eq!(
            v.doc_url,
            "https://nginx.org/en/docs/http/ngx_http_demo_module.html#var_demo_"
        );
    }
}
