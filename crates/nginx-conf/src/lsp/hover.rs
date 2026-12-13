//! `textDocument/hover` (`language-server.md`, "Hover"): directive names (their syntax, default,
//! contexts, module, version and documentation), and the names directives define and use: an
//! embedded variable's documentation, the defining lines of anything else, a note on an envsubst
//! placeholder.

use std::fmt::Write as _;

use lsp_server::ResponseError;
use lsp_types::{Hover, HoverContents, HoverParams, MarkupContent, MarkupKind};
use nginx_conf_lang::analysis::availability::target_version;
use nginx_conf_lang::analysis::context::{Place, name, place_at, resolve};
use nginx_conf_lang::analysis::cursor::name_at;
use nginx_conf_lang::analysis::symbols::{Kind, Protocol, Role};
use nginx_conf_lang::config::symbols::Resolution;
use nginx_conf_lang::db::{Directive, Version};

use super::navigation::{Hit, lookup, placeholders};
use super::server::Ctx;

pub fn hover(ctx: &Ctx<'_>, params: &HoverParams) -> Result<Option<Hover>, ResponseError> {
    let position = &params.text_document_position_params;
    let document = ctx.document(&position.text_document.uri)?;
    let lines = document.lines(ctx.encoding);
    let at = lines.offset(position.position);
    let Some((directive, name_range)) = name_at(&document.parse.syntax(), at) else {
        return name_hover(ctx, params);
    };
    let start = name_range.start;
    let mut entries = match place_at(ctx.db, &document.parse.tree(), start, ctx.top) {
        Place::Directives(contexts) => resolve(ctx.db, &directive, contexts),
        Place::Table(_) | Place::Raw => return Ok(None),
    };
    if entries.is_empty() {
        // Misplaced: show what it is anyway; the context is a diagnostic's business.
        entries = name(&directive).map_or_default(|n| ctx.db.named(&n).iter().collect());
    }
    if entries.is_empty() {
        return Ok(None);
    }
    let target = target_version(ctx.db, ctx.settings);
    let value = entries
        .iter()
        .map(|d| markdown(d, target))
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    Ok(Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range:    Some(lines.range(name_range)),
    }))
}

/// The hover of a name a directive defines or uses, if the cursor is on one.
fn name_hover(ctx: &Ctx<'_>, params: &HoverParams) -> Result<Option<Hover>, ResponseError> {
    let position = &params.text_document_position_params;
    let uri = &position.text_document.uri;
    let document = ctx.document(uri)?;
    let lines = document.lines(ctx.encoding);
    let at = lines.offset(position.position);
    if let Some(placeholder) = placeholders(ctx, uri)
        .into_iter()
        .find(|p| p.span.start <= at && at <= p.span.end)
    {
        return Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind:  MarkupKind::Markdown,
                value: placeholder_note(&placeholder.name),
            }),
            range:    Some(lines.range(placeholder.span)),
        }));
    }
    let found = lookup(ctx, uri, position.position)?;
    let Some(first) = found.under.first() else {
        return Ok(None);
    };
    let value = match (first.key.kind, first.resolution) {
        (Kind::Variable, Resolution::Embedded) => embedded(ctx, first),
        (Kind::Variable, Resolution::Placeholder) => placeholder_note(&first.name),
        _ => {
            let definitions: Vec<&Hit> = found
                .related
                .iter()
                .filter(|h| h.role == Role::Definition)
                .collect();
            if definitions.is_empty() {
                return Ok(None);
            }
            definitions
                .iter()
                .take(MAX_DEFINITIONS)
                .map(|h| {
                    let file = h.path.file_name().unwrap_or_default().to_string_lossy();
                    let at = if file.is_empty() {
                        format!("line {}", h.line)
                    } else {
                        format!("{file}:{}", h.line)
                    };
                    format!("```nginx\n{}\n```\n{at}", h.header)
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        }
    };
    Ok(Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range:    Some(lines.range(first.span.clone())),
    }))
}

/// The hover of the envsubst placeholder `$name`.
fn placeholder_note(name: &str) -> String {
    format!(
        "```nginx\n${name}\n```\n\nAn envsubst placeholder: the official Docker image replaces \
         it from the container's environment when the container starts."
    )
}

/// How many definitions a hover shows.
const MAX_DEFINITIONS: usize = 5;

/// The documentation of the embedded variable `hit` names, of its protocol.
fn embedded(ctx: &Ctx<'_>, hit: &Hit) -> String {
    let mut text = format!("```nginx\n${}\n```", hit.name);
    for variable in ctx
        .db
        .variable(&hit.key.name)
        .into_iter()
        .filter(|v| Protocol::of_module(&v.module) == hit.key.protocol)
    {
        let _ = write!(text, "\n\n**Module:** `{}`", variable.module);
        if let Some(doc) = &variable.doc {
            let _ = write!(text, "\n\n{doc}");
        }
        if let Some(url) = &variable.doc_url {
            let _ = write!(text, "\n\n[Documentation]({url})");
        }
    }
    text
}

/// The hover text of one directive.
fn markdown(directive: &Directive, target: Option<Version>) -> String {
    let mut text = String::new();
    if !directive.syntax.is_empty() {
        let _ = write!(text, "```nginx\n{}\n```\n\n", directive.syntax.join("\n"));
    }
    let mut facts = Vec::new();
    if let Some(default) = &directive.default {
        facts.push(format!("**Default:** `{default}`"));
    }
    let contexts: Vec<&str> = directive
        .contexts
        .iter()
        .map(nginx_conf_lang::db::Context::name)
        .collect();
    if directive.contexts.is_any() {
        facts.push("**Context:** any".to_owned());
    } else if !contexts.is_empty() {
        facts.push(format!("**Context:** {}", contexts.join(", ")));
    }
    facts.push(format!("**Module:** `{}`", directive.module));
    if let Some(since) = directive.since {
        let newer = target.is_some_and(|t| t < since);
        let mark = if newer {
            target.map_or_else(String::new, |t| format!(" (newer than the target {t})"))
        } else {
            String::new()
        };
        facts.push(format!("**Since:** {since}{mark}"));
    }
    if let Some(since) = directive.package_since {
        let package = directive.package.as_deref().unwrap_or("its package");
        facts.push(format!("**Since:** {package} {since}"));
    }
    if let Some(deprecation) = &directive.deprecated {
        let mut line = "**Deprecated**".to_owned();
        if let Some(since) = deprecation.since {
            let _ = write!(line, " since {since}");
        }
        if let Some(replacement) = &deprecation.replacement {
            let _ = write!(line, ": use `{replacement}`");
        }
        facts.push(line);
    }
    if let Some(removed) = directive.removed {
        facts.push(format!("**Removed** in {removed}"));
    }
    match directive.source {
        nginx_conf_lang::db::Source::NginxPlus => {
            facts.push("**NGINX Plus** only".to_owned());
        }
        nginx_conf_lang::db::Source::ThirdParty(ref project) => {
            facts.push(format!("**Third-party:** {project}"));
        }
        nginx_conf_lang::db::Source::NginxOss => {}
    }
    text.push_str(&facts.join("  \n"));
    if let Some(doc) = &directive.doc {
        let _ = write!(text, "\n\n{doc}");
    }
    if let Some(url) = &directive.doc_url {
        let _ = write!(text, "\n\n[Documentation]({url})");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::tests::Fixture;

    fn hover_text(fixture: &str) -> Option<String> {
        let fixture = Fixture::new(fixture);
        fixture
            .with_ctx(|ctx| hover(ctx, &fixture.hover_params()).unwrap())
            .map(|hover| {
                match hover.contents {
                    HoverContents::Markup(markup) => markup.value,
                    other => unreachable!("{other:?}"),
                }
            })
    }

    #[test]
    fn directive_names_show_syntax_and_facts() {
        let text = hover_text("events {}\nhttp { send$0file on; }").unwrap();
        assert!(text.starts_with("```nginx\nsendfile on | off;\n```"), "{text}");
        assert!(text.contains("**Default:** `off`"), "{text}");
        assert!(text.contains("**Module:** `ngx_http_core_module`"), "{text}");
        // The cursor right after the name counts too.
        assert!(hover_text("events {}\nhttp { sendfile$0 on; }").is_some());
    }

    #[test]
    fn the_context_picks_the_directive() {
        let text = hover_text("stream { ser$0ver { } }").unwrap();
        assert!(text.contains("ngx_stream_core_module"), "{text}");
        assert!(!text.contains("ngx_http_core_module"), "{text}");
        // A top level of several contexts shows every candidate.
        let text = hover_text("# nginx-conf: context=http,stream\nser$0ver { }").unwrap();
        assert!(text.contains("ngx_stream_core_module") && text.contains("ngx_http_core_module"));
    }

    #[test]
    fn nothing_on_arguments_or_unknown_names() {
        assert_eq!(hover_text("events {}\nhttp { sendfile o$0n; }"), None);
        assert_eq!(hover_text("events {}\nhttp { foo_b$0ar 1; }"), None);
        assert_eq!(hover_text("events {}\nhttp { return 200 $nope$0; }"), None);
    }

    #[test]
    fn variables_show_their_docs_or_definitions() {
        let text = hover_text("server { return 200 $ho$0st; }").unwrap();
        assert!(text.starts_with("```nginx\n$host\n```"), "{text}");
        assert!(text.contains("ngx_http_core_module"), "{text}");
        let text = hover_text(
            "http {\n  map $uri $mine { }\n  server {\n    set $mine 1;\n    return 200 $MI$0NE;\n  \
             }\n}\n",
        )
        .unwrap();
        assert_eq!(
            text,
            "```nginx\nmap $uri $mine { ... }\n```\nline 2\n\n```nginx\nset $mine 1;\n```\nline 4"
        );
        // A stream file: http's `$host` is no variable there.
        assert_eq!(hover_text("stream { server { return $ho$0st; } }"), None);
    }

    #[test]
    fn upstreams_show_their_definition() {
        let text = hover_text(
            "upstream backend { }\nserver { location / { proxy_pass http://back$0end; } }",
        )
        .unwrap();
        assert_eq!(text, "```nginx\nupstream backend { ... }\n```\nline 1");
    }
}
