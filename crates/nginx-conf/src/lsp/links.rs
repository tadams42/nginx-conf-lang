//! `textDocument/documentLink` (`language-server.md`, "Links and signature help"): an `include`
//! naming one file opens it, and so does an absolute `Path` argument that names a file on disk
//! through a root's path mappings. A glob, a relative `Path` (nginx resolves it against its
//! compiled-in prefix, `ngx_conf_full_name(cycle, name, 0)`), a value with variables and a file no
//! root reaches get no link: what they name isn't one known file.

use std::ops::Range;
use std::path::PathBuf;

use lsp_server::ResponseError;
use lsp_types::{DocumentLink, DocumentLinkParams};
use nginx_conf_lang::analysis::args::unquote;
use nginx_conf_lang::analysis::context::{Place, resolve};
use nginx_conf_lang::db::ArgKind;
use nginx_conf_lang::syntax::ast::{self, AstNode};
use nginx_conf_lang::workspace::glob::is_glob;

use super::server::Ctx;
use super::workspace::Configurations;

pub fn links(
    ctx: &Ctx<'_>, params: &DocumentLinkParams,
) -> Result<Option<Vec<DocumentLink>>, ResponseError> {
    let uri = &params.text_document.uri;
    let document = ctx.document(uri)?;
    let Some(path) = ctx.ws.path_of(uri) else {
        return Ok(None);
    };
    let root = document.parse.syntax();
    let mut found: Vec<(Range<usize>, PathBuf)> = Vec::new();

    for (site, targets) in ctx.ws.include_sites(path) {
        let directive = root
            .descendants()
            .filter_map(ast::Directive::cast)
            .find(|d| span(d.syntax()) == site);
        let Some(arg) = directive.and_then(|d| d.args().next()) else {
            continue;
        };
        if let [target] = targets.as_slice()
            && !is_glob(&unquote(&arg))
        {
            found.push((span(arg.syntax()), target.to_path_buf()));
        }
    }

    if let Configurations::Roots(roots) =
        ctx.ws
            .configurations(ctx.db, Some(path), &document.parse, ctx.settings)
    {
        for (tree, _) in roots {
            let nodes = tree.nodes().filter(|(_, n)| tree.path(n.file) == path);
            for (_, node) in nodes {
                let Place::Directives(contexts) = node.place else {
                    continue;
                };
                let entries = resolve(ctx.db, &node.directive, contexts);
                for (index, arg) in node.directive.args().enumerate() {
                    let is_path = !entries.is_empty()
                        && entries.iter().all(|e| e.arg(index) == Some(&ArgKind::Path));
                    let value = unquote(&arg);
                    if !is_path || value.is_empty() || value.contains('$') {
                        continue;
                    }
                    let range = span(arg.syntax());
                    if found.iter().any(|(r, _)| *r == range) {
                        continue;
                    }
                    if let Some(target) = ctx.ws.path_argument(&tree.root, &value) {
                        found.push((range, target));
                    }
                }
            }
        }
    }

    let lines = document.lines(ctx.encoding);
    found.sort_by_key(|(range, _)| range.start);
    let links = found
        .into_iter()
        .filter_map(|(range, target)| {
            Some(DocumentLink {
                range:   lines.range(range),
                target:  Some(ctx.ws.uri_of(&target)?),
                tooltip: Some(target.display().to_string()),
                data:    None,
            })
        })
        .collect();
    Ok(Some(links))
}

/// The bytes of `node`.
fn span(node: &nginx_conf_lang::syntax::SyntaxNode) -> Range<usize> {
    let range = node.text_range();
    usize::from(range.start())..usize::from(range.end())
}
