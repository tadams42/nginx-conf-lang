//! `textDocument/completion` (`language-server.md`, "Completion"). So far directive names at the
//! start of a statement, for the context the current file shows.

use std::collections::{BTreeMap, HashSet};

use lsp_server::ResponseError;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionItemTag,
    CompletionParams, CompletionResponse, CompletionTextEdit, InsertTextFormat, TextEdit,
};
use nginx_conf_lang::analysis::context::{Place, name, place_at};
use nginx_conf_lang::db::{ContextSet, Database, Directive, Source, Version};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::syntax::{SyntaxKind, SyntaxNode, SyntaxToken, ast};

use super::document::{offset, range};
use super::server::Ctx;

pub fn complete(
    ctx: &Ctx<'_>, params: &CompletionParams,
) -> Result<Option<CompletionResponse>, ResponseError> {
    let position = &params.text_document_position;
    let document = ctx.document(&position.text_document.uri)?;
    let lines = document.lines();
    let at = offset(&lines, position.position, ctx.encoding);
    let root = document.parse.syntax();
    let Some(replace) = statement_start(&root, at) else {
        return Ok(None);
    };
    let Place::Directives(contexts) = place_at(ctx.db, &document.parse.tree(), at) else {
        return Ok(None);
    };
    let prefix = document.text.get(replace.start..at).unwrap_or_default();
    // Renaming a directive whose arguments follow on its line: the snippet would repeat them.
    let rest_of_line = document
        .text
        .get(replace.end..)
        .unwrap_or_default()
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim();
    let has_args = !rest_of_line.is_empty() && !rest_of_line.starts_with('#');
    let used = modules_used(ctx.db, &root);
    let edit_range = range(&lines, replace, ctx.encoding);
    let items = directive_items(ctx, contexts, prefix, &used)
        .into_iter()
        .map(|mut item| {
            let snippet = item.insert_text.take().filter(|_| !has_args);
            if snippet.is_none() {
                item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
            }
            let new_text = snippet.unwrap_or_else(|| item.label.clone());
            item.text_edit = Some(CompletionTextEdit::Edit(TextEdit::new(edit_range, new_text)));
            item
        })
        .collect();
    Ok(Some(CompletionResponse::Array(items)))
}

/// If `offset` is where a directive name goes, the range of the name the completion replaces: the
/// whole word under the cursor, or empty when nothing is typed yet. A name starts a statement: it
/// follows the start of the file, `;`, `{` or `}`. Inside comments, strings and raw bodies, and at
/// argument positions, it is `None`.
fn statement_start(root: &SyntaxNode, offset: usize) -> Option<std::ops::Range<usize>> {
    let text_offset = rowan::TextSize::try_from(offset).ok()?;
    let token = root.token_at_offset(text_offset).left_biased();
    let Some(token) = token else {
        return Some(offset..offset);
    };
    let start = usize::from(token.text_range().start());
    match token.kind() {
        SyntaxKind::Word if token.parent().is_some_and(|p| p.kind() == SyntaxKind::Name) => {
            Some(start..usize::from(token.text_range().end()))
        }
        SyntaxKind::Word
        | SyntaxKind::QuotedString
        | SyntaxKind::RawBody
        | SyntaxKind::ErrorToken => None,
        SyntaxKind::Comment if offset > start => None,
        SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace => Some(offset..offset),
        _ => {
            previous_significant(&token)
                .is_none_or(|t| {
                    matches!(
                        t.kind(),
                        SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace
                    )
                })
                .then_some(offset..offset)
        }
    }
}

/// The last token before `token` that isn't whitespace, a line break, a comment or the BOM.
fn previous_significant(token: &SyntaxToken) -> Option<SyntaxToken> {
    let mut previous = token.prev_token();
    while let Some(t) = previous {
        if !t.kind().is_trivia() && t.kind() != SyntaxKind::Bom {
            return Some(t);
        }
        previous = t.prev_token();
    }
    None
}

/// The modules of the directives the file already uses, for ordering.
fn modules_used(db: &Database, root: &SyntaxNode) -> HashSet<String> {
    root.descendants()
        .filter_map(<ast::Directive as nginx_conf_lang::syntax::ast::AstNode>::cast)
        .filter_map(|d| name(&d))
        .flat_map(|n| db.named(&n).iter().map(|d| d.module.clone()))
        .collect()
}

/// The nginx version configurations target: the setting, or the newest stable release known (an
/// even minor version).
pub fn target_version(db: &Database, settings: &Settings) -> Option<Version> {
    settings.version.or_else(|| {
        db.nginx_versions()
            .iter()
            .rev()
            .find(|v| v.minor % 2 == 0)
            .copied()
    })
}

/// Whether completion offers `directive`: not NGINX Plus (D5), from an enabled module, and in
/// the target version.
pub fn offered(directive: &Directive, settings: &Settings, target: Option<Version>) -> bool {
    let module_ok = match &directive.source {
        Source::NginxOss => true,
        Source::NginxPlus => false,
        Source::ThirdParty(project) => settings.module_enabled(project),
    };
    let since_ok = directive
        .since
        .zip(target)
        .is_none_or(|(since, target)| since <= target);
    let removed_ok = match (directive.removed, target) {
        (Some(removed), Some(target)) => target < removed,
        (Some(_), None) => false,
        (None, _) => directive.package_removed.is_none(),
    };
    module_ok && since_ok && removed_ok
}

/// One item per directive name allowed in one of `contexts`.
///
/// Order (`sortText`): deprecated last; before that, names starting with what was typed, then
/// names valid in every one of `contexts` (A35), then those of modules the file already uses,
/// then alphabetical. Names valid in only some of the contexts list them.
fn directive_items(
    ctx: &Ctx<'_>, contexts: ContextSet, prefix: &str, used: &HashSet<String>,
) -> Vec<CompletionItem> {
    let target = target_version(ctx.db, ctx.settings);
    let mut by_name: BTreeMap<&str, Vec<&Directive>> = BTreeMap::new();
    for directive in ctx.db.directives() {
        if !directive.contexts.intersection(contexts).is_empty()
            && offered(directive, ctx.settings, target)
        {
            by_name.entry(&directive.name).or_default().push(directive);
        }
    }
    by_name
        .into_iter()
        .map(|(label, entries)| item(ctx, label, &entries, contexts, prefix, used))
        .collect()
}

fn item(
    ctx: &Ctx<'_>, label: &str, entries: &[&Directive], contexts: ContextSet, prefix: &str,
    used: &HashSet<String>,
) -> CompletionItem {
    let allowed = entries
        .iter()
        .fold(ContextSet::EMPTY, |set, d| set.union(d.contexts))
        .intersection(contexts);
    let everywhere = allowed == contexts;
    let deprecated = entries.iter().all(|d| d.deprecated.is_some());
    let from_used = entries.iter().any(|d| used.contains(&d.module));
    let flag = |b: bool| if b { '0' } else { '1' };
    let sort_text = format!(
        "{}{}{}{}{label}",
        flag(!deprecated),
        flag(label.starts_with(prefix)),
        flag(everywhere),
        flag(from_used)
    );
    let modules: Vec<&str> = entries.iter().map(|d| d.module.as_str()).collect();
    let mut modules = modules;
    modules.dedup();
    let where_ = (!everywhere).then(|| {
        allowed
            .iter()
            .map(nginx_conf_lang::db::Context::name)
            .collect::<Vec<_>>()
            .join(", ")
    });
    let (insert_text, format) = match entries.first() {
        Some(first) if ctx.client.snippets => {
            (Some(snippet(label, first)), InsertTextFormat::SNIPPET)
        }
        _ => (None, InsertTextFormat::PLAIN_TEXT),
    };
    let detail = match &where_ {
        Some(where_) if !ctx.client.label_details => {
            Some(format!("{} ({where_})", modules.join(", ")))
        }
        _ => Some(modules.join(", ")),
    };
    CompletionItem {
        label: label.to_owned(),
        label_details: ctx
            .client
            .label_details
            .then_some(CompletionItemLabelDetails {
                detail:      None,
                description: where_,
            })
            .filter(|d| d.description.is_some()),
        kind: Some(if entries.iter().any(|d| d.is_block()) {
            CompletionItemKind::MODULE
        } else {
            CompletionItemKind::KEYWORD
        }),
        detail,
        tags: deprecated.then(|| vec![CompletionItemTag::DEPRECATED]),
        sort_text: Some(sort_text),
        filter_text: Some(label.to_owned()),
        insert_text,
        insert_text_format: Some(format),
        ..CompletionItem::default()
    }
}

/// The text a snippet inserts: the name, the arguments of the first syntax line as one
/// placeholder, then `;`, or `{ }` around the cursor for a block directive.
fn snippet(label: &str, directive: &Directive) -> String {
    let args = directive
        .syntax
        .first()
        .and_then(|line| line.strip_prefix(&directive.name))
        .map_or_default(|rest| {
            rest.trim()
                .trim_end_matches(';')
                .trim_end_matches("{ ... }")
                .trim()
        });
    let escaped: String = args
        .chars()
        .flat_map(|c| {
            match c {
                '$' | '}' | '\\' => vec!['\\', c],
                c => vec![c],
            }
        })
        .collect();
    let args = if escaped.is_empty() {
        String::new()
    } else {
        format!(" ${{1:{escaped}}}")
    };
    if directive.is_block() {
        format!("{label}{args} {{\n\t$0\n}}")
    } else {
        format!("{label}{args};$0")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::tests::Fixture;

    /// The labels offered at `$0`, in `sortText` order, cut to `limit`.
    fn labels(fixture: &str, limit: usize) -> Vec<String> {
        let fixture = Fixture::new(fixture);
        let Some(CompletionResponse::Array(mut items)) =
            fixture.with_ctx(|ctx| complete(ctx, &fixture.completion_params()).unwrap())
        else {
            return Vec::new();
        };
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
        items
            .into_iter()
            .take(limit)
            .map(|item| {
                let mut label = item.label;
                if let Some(details) = item.label_details.and_then(|d| d.description) {
                    label = format!("{label} ({details})");
                }
                label
            })
            .collect()
    }

    #[test]
    fn names_valid_in_the_block_with_the_typed_prefix_first() {
        let found = labels("events {}\nhttp { server { liste$0 } }", 3);
        assert_eq!(found[0], "listen");
        let all = labels("events {}\nhttp { server { $0 } }", 1000);
        assert!(all.contains(&"server_name".to_owned()));
        assert!(!all.contains(&"proxy_pass".to_owned()), "location only");
        assert!(!all.contains(&"worker_processes".to_owned()), "main only");
    }

    #[test]
    fn nothing_at_arguments_comments_strings_and_tables() {
        for fixture in [
            "events {}\nhttp { sendfile $0 }",
            "events {}\nhttp { sendfile o$0 }",
            "# comm$0ent",
            "events {}\nhttp { add_header X \"a$0\"; }",
            "events {}\nhttp { map $a $b { $0 } }",
            "http { server { location / { content_by_lua_block { $0 } } } }",
        ] {
            assert_eq!(labels(fixture, 1000), Vec::<String>::new(), "{fixture}");
        }
    }

    #[test]
    fn after_statements_and_at_the_start() {
        assert!(!labels("events {}\nhttp { sendfile on; $0 }", 1).is_empty());
        assert!(!labels("events {}\nhttp {$0}", 1).is_empty());
        assert!(!labels("$0", 1).is_empty());
        assert!(!labels("# note\n$0", 1).is_empty());
    }

    #[test]
    fn several_contexts_are_labelled() {
        // `upstream` and `server` with blocks are in `http` or `stream`, so the top level may be
        // either.
        let found = labels("upstream b { }\nserver { }\n$0", 1000);
        let proxy_pass = found
            .iter()
            .find(|l| l.starts_with("proxy_timeout"))
            .unwrap();
        assert_eq!(proxy_pass, "proxy_timeout (stream)");
        let map = found.iter().find(|l| l.starts_with("map")).unwrap();
        assert_eq!(map, "map");
    }

    #[test]
    fn plus_removed_and_newer_directives_are_not_offered() {
        let db = nginx_conf_lang::db::database();
        let settings = Settings::default();
        let target = target_version(db, &settings);
        let plus = db
            .directives()
            .iter()
            .find(|d| d.source == Source::NginxPlus)
            .unwrap();
        assert!(!offered(plus, &settings, target));
        let removed = db
            .directives()
            .iter()
            .find(|d| d.removed.is_some_and(|r| Some(r) <= target))
            .unwrap();
        assert!(!offered(removed, &settings, target));
        let old: Settings =
            serde_json::from_value(serde_json::json!({ "version": "0.1" })).unwrap();
        let newer = db.directives().iter().find(|d| d.since.is_some()).unwrap();
        assert!(!offered(newer, &old, target_version(db, &old)));
        let no_lua: Settings =
            serde_json::from_value(serde_json::json!({ "modules": ["headers-more"] })).unwrap();
        let lua = db.directive("ngx_http_lua_module", "content_by_lua_block");
        assert!(lua.is_some_and(|d| !offered(d, &no_lua, target)));
    }

    /// The text the completion `label` inserts at `$0`.
    fn inserted(fixture: &str, label: &str) -> String {
        let fixture = Fixture::new(fixture);
        let Some(CompletionResponse::Array(items)) =
            fixture.with_ctx(|ctx| complete(ctx, &fixture.completion_params()).unwrap())
        else {
            unreachable!("items");
        };
        let item = items.into_iter().find(|i| i.label == label).unwrap();
        match item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => edit.new_text,
            other => unreachable!("{other:?}"),
        }
    }

    #[test]
    fn arguments_already_there_are_not_repeated() {
        // The whole name is replaced, and its arguments stay.
        assert_eq!(
            inserted("events {}\nhttp { server { lis$0te 80; } }", "listen"),
            "listen"
        );
        // A name typed above a directive: the parser reads the next line as its arguments, but
        // nothing follows on the line, so the snippet is right.
        assert_eq!(
            inserted("events {}\nhttp {\n  sendf$0\n  tcp_nopush on;\n}", "sendfile"),
            "sendfile ${1:on | off};$0"
        );
    }

    #[test]
    fn snippets_insert_arguments_and_blocks() {
        let db = nginx_conf_lang::db::database();
        let worker = db.directive("ngx_core_module", "worker_processes").unwrap();
        assert_eq!(
            snippet("worker_processes", worker),
            "worker_processes ${1:number | auto};$0"
        );
        let http = db.directive("ngx_http_core_module", "http").unwrap();
        assert_eq!(snippet("http", http), "http {\n\t$0\n}");
    }
}
