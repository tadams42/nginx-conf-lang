//! `textDocument/documentSymbol`: the outline, one symbol per block directive.

use lsp_server::ResponseError;
use lsp_types::{DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, SymbolKind};
use nginx_conf_lang::analysis::context::name;
use nginx_conf_lang::syntax::ast::{self, AstNode};
use nginx_conf_lang::text::{Encoding, Lines};

use super::document::range;
use super::server::Ctx;

pub fn symbols(
    ctx: &Ctx<'_>, params: &DocumentSymbolParams,
) -> Result<Option<DocumentSymbolResponse>, ResponseError> {
    let document = ctx.document(&params.text_document.uri)?;
    let lines = document.lines();
    let found = level(document.parse.tree().directives(), &lines, ctx.encoding);
    Ok(Some(DocumentSymbolResponse::Nested(found)))
}

fn level(
    directives: impl Iterator<Item = ast::Directive>, lines: &Lines<'_>, encoding: Encoding,
) -> Vec<DocumentSymbol> {
    directives
        .filter_map(|directive| symbol(&directive, lines, encoding))
        .collect()
}

/// The symbol of a block directive: `server` named by its `server_name`, with its `listen`
/// addresses as detail; `location` and the rest by their name and arguments.
fn symbol(
    directive: &ast::Directive, lines: &Lines<'_>, encoding: Encoding,
) -> Option<DocumentSymbol> {
    let block = directive.block();
    if block.is_none() && directive.raw_block().is_none() {
        return None;
    }
    let directive_name = name(directive)?;
    let args: Vec<String> = directive.args().map(|arg| arg.text()).collect();
    let children: Vec<ast::Directive> = block.iter().flat_map(ast::Block::directives).collect();

    let (label, detail) = if directive_name == "server" && block.is_some() {
        let first_args = |wanted: &str| -> Vec<String> {
            children
                .iter()
                .filter(|d| name(d).as_deref() == Some(wanted))
                .flat_map(|d| d.args().map(|arg| arg.text()))
                .collect()
        };
        let names = first_args("server_name");
        let listens: Vec<String> = children
            .iter()
            .filter(|d| name(d).as_deref() == Some("listen"))
            .filter_map(|d| d.args().next().map(|arg| arg.text()))
            .collect();
        let label = if names.is_empty() {
            "server".to_owned()
        } else {
            format!("server {}", names.join(" "))
        };
        (label, (!listens.is_empty()).then(|| listens.join(", ")))
    } else if args.is_empty() {
        (directive_name.clone(), None)
    } else {
        (format!("{directive_name} {}", args.join(" ")), None)
    };

    let node = directive.syntax().text_range();
    let name_token = directive.name()?.token().text_range();
    let to_range =
        |r: rowan::TextRange| range(lines, usize::from(r.start())..usize::from(r.end()), encoding);
    let nested = level(children.into_iter(), lines, encoding);
    #[expect(deprecated, reason = "`deprecated` has no default, `tags` replaces it")]
    Some(DocumentSymbol {
        name: label,
        detail,
        kind: kind(&directive_name, directive.raw_block().is_some()),
        tags: None,
        deprecated: None,
        range: to_range(node),
        selection_range: to_range(name_token),
        children: (!nested.is_empty()).then_some(nested),
    })
}

fn kind(name: &str, raw: bool) -> SymbolKind {
    if raw {
        return SymbolKind::FUNCTION;
    }
    match name {
        "http" | "stream" | "mail" | "events" => SymbolKind::NAMESPACE,
        "server" => SymbolKind::CLASS,
        "location" => SymbolKind::METHOD,
        "upstream" => SymbolKind::STRUCT,
        "map" | "geo" | "split_clients" | "types" | "charset_map" => SymbolKind::ENUM,
        "if" | "limit_except" => SymbolKind::OPERATOR,
        _ => SymbolKind::OBJECT,
    }
}
