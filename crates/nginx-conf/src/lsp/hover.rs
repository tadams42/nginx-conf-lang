//! `textDocument/hover` (`language-server.md`, "Hover"). So far directive names: their syntax,
//! default, contexts, module, version and documentation.

use std::fmt::Write as _;

use lsp_server::ResponseError;
use lsp_types::{Hover, HoverContents, HoverParams, MarkupContent, MarkupKind};
use nginx_conf_lang::analysis::context::{Place, name, place_at, resolve};
use nginx_conf_lang::db::{Directive, Version};
use nginx_conf_lang::syntax::SyntaxKind;
use nginx_conf_lang::syntax::ast::{self, AstNode};

use super::completion::target_version;
use super::document::{offset, range};
use super::server::Ctx;

pub fn hover(ctx: &Ctx<'_>, params: &HoverParams) -> Result<Option<Hover>, ResponseError> {
    let position = &params.text_document_position_params;
    let document = ctx.document(&position.text_document.uri)?;
    let lines = document.lines();
    let at = offset(&lines, position.position, ctx.encoding);
    let root = document.parse.syntax();
    let Ok(text_offset) = rowan::TextSize::try_from(at) else {
        return Ok(None);
    };
    // The name under the cursor, or just before it (the cursor at the end of a word).
    let token = root
        .token_at_offset(text_offset)
        .find(|t| t.parent().is_some_and(|p| p.kind() == SyntaxKind::Name));
    let Some(token) = token else {
        return Ok(None);
    };
    let Some(directive) = token
        .parent()
        .and_then(|name_node| name_node.parent())
        .and_then(ast::Directive::cast)
    else {
        return Ok(None);
    };
    let start = usize::from(token.text_range().start());
    let mut entries = match place_at(ctx.db, &document.parse.tree(), start) {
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
    let end = usize::from(token.text_range().end());
    Ok(Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range:    Some(range(&lines, start..end, ctx.encoding)),
    }))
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
        // Not knowing the context shows every candidate.
        let text = hover_text("ser$0ver { }").unwrap();
        assert!(text.contains("ngx_stream_core_module") && text.contains("ngx_http_core_module"));
    }

    #[test]
    fn nothing_on_arguments_or_unknown_names() {
        assert_eq!(hover_text("events {}\nhttp { sendfile o$0n; }"), None);
        assert_eq!(hover_text("events {}\nhttp { foo_b$0ar 1; }"), None);
    }
}
