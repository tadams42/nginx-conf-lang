//! `textDocument/completion` (`language-server.md`, "Completion"): directive names where a
//! statement starts, and among arguments what `analysis::completion` asks for, looked up in the
//! configurations reaching the file, the database and the disk.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use lsp_server::ResponseError;
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionItemTag,
    CompletionParams, CompletionResponse, CompletionTextEdit, Documentation, InsertTextFormat,
    MarkupContent, MarkupKind, TextEdit,
};
use nginx_conf_lang::analysis::availability::{offered, target_version};
use nginx_conf_lang::analysis::completion::{Request, Want, WordKind, request};
use nginx_conf_lang::analysis::context::{Place, name, place_at};
use nginx_conf_lang::analysis::cursor::name_slot;
use nginx_conf_lang::analysis::symbols::{Kind, Protocol};
use nginx_conf_lang::db::{ContextSet, Database, Directive, Source};
use nginx_conf_lang::syntax::{SyntaxNode, ast};

use super::document::Document;
use super::server::Ctx;
use super::workspace::Configurations;

pub fn complete(
    ctx: &Ctx<'_>, params: &CompletionParams,
) -> Result<Option<CompletionResponse>, ResponseError> {
    let position = &params.text_document_position;
    let uri = &position.text_document.uri;
    let document = ctx.document(uri)?;
    let lines = document.lines(ctx.encoding);
    let at = lines.offset(position.position);
    let root = document.parse.syntax();
    let file = document.parse.tree();
    if let Some(replace) = name_slot(&root, at)
        && let Place::Directives(contexts) = place_at(ctx.db, &file, at, ctx.top)
    {
        return Ok(Some(CompletionResponse::Array(directive_names(
            ctx, document, &root, replace, contexts, at,
        ))));
    }
    let Some(request) = request(ctx.db, &file, at, ctx.top) else {
        return Ok(None);
    };
    let path = ctx.ws.path_of(uri);
    let items = argument_items(ctx, document, path, &request, at);
    let edit_range = lines.range(request.range.clone());
    let items = items
        .into_iter()
        .enumerate()
        .map(|(index, mut item)| {
            let new_text = item
                .insert_text
                .take()
                .unwrap_or_else(|| item.label.clone());
            item.text_edit = Some(CompletionTextEdit::Edit(TextEdit::new(edit_range, new_text)));
            item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
            item.sort_text = Some(format!("{index:05}"));
            item
        })
        .collect();
    Ok(Some(CompletionResponse::Array(items)))
}

/// Directive names for the name at `replace`, in a block of `contexts`.
fn directive_names(
    ctx: &Ctx<'_>, document: &Document, root: &SyntaxNode, replace: std::ops::Range<usize>,
    contexts: ContextSet, at: usize,
) -> Vec<CompletionItem> {
    let lines = document.lines(ctx.encoding);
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
    let used = modules_used(ctx.db, root);
    let edit_range = lines.range(replace);
    directive_items(ctx, contexts, prefix, &used)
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
        .collect()
}

/// The items for an argument `request`, in its order: each want's candidates in turn.
fn argument_items(
    ctx: &Ctx<'_>, document: &Document, path: Option<&Path>, request: &Request, at: usize,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    for want in &request.wants {
        match want {
            Want::Words(words) => {
                items.extend(words.iter().map(|word| {
                    CompletionItem {
                        label: word.label.clone(),
                        kind: Some(word_kind(word.kind)),
                        detail: word.detail.clone(),
                        ..CompletionItem::default()
                    }
                }));
            }
            Want::Variables(protocol) => {
                items.extend(variables(ctx, document, path, *protocol, at));
            }
            Want::Names(kind, protocol) => {
                for name in names(ctx, document, path, *kind, *protocol, at) {
                    items.push(CompletionItem {
                        label: name,
                        kind: Some(CompletionItemKind::REFERENCE),
                        detail: Some(kind.describe().to_owned()),
                        ..CompletionItem::default()
                    });
                }
            }
            Want::Paths { dir, relative } => {
                for entry in ctx.ws.path_entries(path, dir, *relative, &request.typed) {
                    let (kind, insert) = if entry.dir {
                        (CompletionItemKind::FOLDER, format!("{}/", entry.name))
                    } else {
                        (CompletionItemKind::FILE, entry.name.clone())
                    };
                    items.push(CompletionItem {
                        label: insert.clone(),
                        kind: Some(kind),
                        filter_text: Some(entry.name),
                        insert_text: Some(insert),
                        ..CompletionItem::default()
                    });
                }
            }
        }
    }
    items
}

const fn word_kind(kind: WordKind) -> CompletionItemKind {
    match kind {
        WordKind::Value => CompletionItemKind::ENUM_MEMBER,
        WordKind::Parameter => CompletionItemKind::PROPERTY,
        WordKind::Modifier => CompletionItemKind::OPERATOR,
        WordKind::Status | WordKind::MimeType => CompletionItemKind::VALUE,
        WordKind::Header => CompletionItemKind::FIELD,
        WordKind::Scheme => CompletionItemKind::KEYWORD,
    }
}

/// The names of `kind` the configurations reaching the file define, each once.
fn names(
    ctx: &Ctx<'_>, document: &Document, path: Option<&Path>, kind: Kind, protocol: Protocol,
    at: usize,
) -> Vec<String> {
    let lookup = path.unwrap_or_else(|| Path::new(""));
    let mut found: Vec<String> = Vec::new();
    let mut add = |names: Vec<&str>| {
        for name in names {
            if !found.iter().any(|f| f == name) {
                found.push(name.to_owned());
            }
        }
    };
    match ctx.ws.configurations(ctx.db, path, &document.parse) {
        Configurations::Roots(roots) => {
            for (tree, symbols) in roots {
                add(symbols.defined_names(tree, kind, protocol, lookup, at));
            }
        }
        Configurations::Alone(alone) => {
            let (tree, symbols) = alone.as_ref();
            add(symbols.defined_names(tree, kind, protocol, lookup, at));
        }
    }
    found
}

/// The variables of `protocol`: those the configuration defines first, then the embedded ones
/// of enabled modules (not NGINX Plus, D5), a family by its prefix (`http_`).
fn variables(
    ctx: &Ctx<'_>, document: &Document, path: Option<&Path>, protocol: Protocol, at: usize,
) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = names(ctx, document, path, Kind::Variable, protocol, at)
        .into_iter()
        .map(|name| {
            CompletionItem {
                label: name,
                kind: Some(CompletionItemKind::VARIABLE),
                detail: Some("defined in the configuration".to_owned()),
                ..CompletionItem::default()
            }
        })
        .collect();
    let mut seen: HashSet<String> = items.iter().map(|i| i.label.to_ascii_lowercase()).collect();
    let mut embedded: Vec<&nginx_conf_lang::db::Variable> = ctx
        .db
        .variables()
        .iter()
        .filter(|v| Protocol::of_module(&v.module) == protocol)
        .filter(|v| {
            match &v.source {
                Source::NginxOss => true,
                Source::NginxPlus => false,
                Source::ThirdParty(project) => ctx.settings.module_enabled(project),
            }
        })
        .collect();
    embedded.sort_by(|a, b| a.name.cmp(&b.name));
    for variable in embedded {
        if !seen.insert(variable.name.to_ascii_lowercase()) {
            continue;
        }
        let detail = if variable.prefix {
            format!("{}, ${}<name>", variable.module, variable.name)
        } else {
            variable.module.clone()
        };
        items.push(CompletionItem {
            label: variable.name.clone(),
            kind: Some(CompletionItemKind::VARIABLE),
            detail: Some(detail),
            documentation: variable.doc.clone().map(|doc| {
                Documentation::MarkupContent(MarkupContent {
                    kind:  MarkupKind::Markdown,
                    value: doc,
                })
            }),
            ..CompletionItem::default()
        });
    }
    items
}

/// The modules of the directives the file already uses, for ordering.
fn modules_used(db: &Database, root: &SyntaxNode) -> HashSet<String> {
    root.descendants()
        .filter_map(<ast::Directive as nginx_conf_lang::syntax::ast::AstNode>::cast)
        .filter_map(|d| name(&d))
        .flat_map(|n| db.named(&n).iter().map(|d| d.module.clone()))
        .collect()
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
    fn nothing_in_comments_strings_tables_and_lua() {
        for fixture in [
            "# comm$0ent",
            "events {}\nhttp { add_header X \"a$0\"; }",
            "events {}\nhttp { map $a $b { $0 } }",
            "http { server { location / { content_by_lua_block { $0 } } } }",
        ] {
            assert_eq!(labels(fixture, 1000), Vec::<String>::new(), "{fixture}");
        }
    }

    #[test]
    fn argument_values_in_their_order() {
        assert_eq!(labels("events {}\nhttp { sendfile $0 }", 10), ["on", "off"]);
        assert_eq!(labels("events {}\nhttp { sendfile o$0 }", 10), ["on", "off"]);
        assert_eq!(
            inserted("events {}\nhttp { gzip_proxied o$0ff; }", "expired"),
            "expired"
        );
    }

    #[test]
    fn variables_defined_first_then_embedded() {
        let fixture = "events {}\nhttp { server { set $Mine 1; return 200 $$0; } }";
        let found = labels(fixture, 1000);
        assert_eq!(found[0], "Mine");
        assert!(found.contains(&"host".to_owned()) && found.contains(&"http_".to_owned()));
        assert!(!found.contains(&"ssl_preread_server_name".to_owned()), "stream only");
        // Only the name after `$` is replaced.
        assert_eq!(inserted(fixture, "host"), "host");
    }

    #[test]
    fn names_from_the_configuration() {
        let fixture = "events {}\nhttp {\n  upstream back { server 127.0.0.1; }\n  server {\n    \
                       location @fallback { }\n    location / { proxy_pass http://$0; }\n    \
                       error_page 404 @fb;\n  }\n}";
        assert_eq!(labels(fixture, 10), ["back"]);
        let fixture = fixture
            .replace("http://$0", "http://x")
            .replace("@fb", "@f$0b");
        assert_eq!(labels(&fixture, 10), ["fallback"]);
    }

    #[test]
    fn files_of_an_absolute_path() {
        let dir =
            std::env::temp_dir().join(format!("nginx-conf-completion-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("site.pem"), "").unwrap();
        let fixture = format!("events {{}}\nhttp {{ ssl_certificate {}/$0; }}", dir.display());
        let found = labels(&fixture, 10);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, ["site.pem", "sub/"]);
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
        // The pragma says the top level is either.
        let found = labels("# nginx-conf: context=http, stream\n$0", 1000);
        let proxy_pass = found
            .iter()
            .find(|l| l.starts_with("proxy_timeout"))
            .unwrap();
        assert_eq!(proxy_pass, "proxy_timeout (stream)");
        let map = found.iter().find(|l| l.starts_with("map")).unwrap();
        assert_eq!(map, "map");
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
