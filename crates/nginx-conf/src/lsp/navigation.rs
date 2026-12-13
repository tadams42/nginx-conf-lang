//! Goto definition, references, rename and workspace symbols (`language-server.md`,
//! "Capabilities"), read from the symbol tables of the resolved configurations
//! (`config::symbols`).
//!
//! A file can be part of several configurations (each root reaching it), and appear in one more
//! than once (included in two places). The cursor's name is looked up in each, and what they find
//! is merged, each place once (A107).

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::{
    GotoDefinitionParams, GotoDefinitionResponse, Location, OneOf, Position, PrepareRenameResponse,
    ReferenceParams, RenameParams, SymbolKind, TextDocumentPositionParams, TextEdit, Uri,
    WorkspaceEdit, WorkspaceSymbol, WorkspaceSymbolParams, WorkspaceSymbolResponse,
};
use nginx_conf_lang::analysis::args;
use nginx_conf_lang::analysis::context::{Place, template};
use nginx_conf_lang::analysis::symbols::{Kind, Protocol, Role};
use nginx_conf_lang::config::symbols::{Key, Resolution, embedded};
use nginx_conf_lang::config::tree::{ConfigTree, NodeId};
use nginx_conf_lang::db::{Context, ContextSet};
use nginx_conf_lang::syntax::SyntaxKind;
use nginx_conf_lang::syntax::ast::AstNode;

use super::server::{Ctx, error};

/// A name in one place of one configuration.
#[derive(Debug, Clone)]
pub struct Hit {
    pub path:       PathBuf,
    pub key:        Key,
    pub role:       Role,
    /// The name as written.
    pub name:       String,
    /// The bytes of the name, and of the whole reference (`$name`).
    pub range:      Range<usize>,
    pub span:       Range<usize>,
    /// For the name under the cursor: what it refers to.
    pub resolution: Resolution,
    /// The directive it is in, without its block.
    pub header:     String,
    /// The 1-based line of the directive.
    pub line:       usize,
}

/// The names under the cursor, one per configuration and place, and every name sharing a key
/// with one of them, each place once, in tree order.
pub struct Lookup {
    pub under:   Vec<Hit>,
    pub related: Vec<Hit>,
}

/// What the cursor at `position` of the open document `uri` is on.
pub fn lookup(ctx: &Ctx<'_>, uri: &Uri, position: Position) -> Result<Lookup, ResponseError> {
    let document = ctx.document(uri)?;
    let path = ctx.ws.path_of(uri);
    let offset = document.lines(ctx.encoding).offset(position);
    let here = path.unwrap_or_else(|| Path::new(""));
    let configurations = ctx.ws.configurations(ctx.db, path, &document.parse);
    let mut under = Vec::new();
    let mut related: Vec<Hit> = Vec::new();
    for (tree, symbols) in configurations.iter() {
        for symbol in symbols.at(tree, here, offset) {
            let resolution = symbols.resolve(tree, symbol, ctx.db, ctx.settings);
            under.push(hit(tree, symbol, resolution));
            for other in symbols.with_key(&symbol.key) {
                let path = tree.path(other.file);
                if !related
                    .iter()
                    .any(|h| h.path == path && h.range == other.range)
                {
                    related.push(hit(tree, other, Resolution::Defined));
                }
            }
        }
    }
    Ok(Lookup { under, related })
}

fn hit(
    tree: &ConfigTree, symbol: &nginx_conf_lang::config::symbols::Symbol, resolution: Resolution,
) -> Hit {
    let node = tree.node(symbol.node);
    let syntax = node.directive.syntax();
    let start = usize::from(syntax.text_range().start());
    let end = node.directive.block().map_or_else(
        || usize::from(syntax.text_range().end()),
        |b| usize::from(b.syntax().text_range().start()),
    );
    let root = syntax.ancestors().last();
    let text = root.map_or_else(String::new, |r| r.text().to_string());
    let header = text.get(start..end).unwrap_or_default().trim_end();
    let header = if node.directive.block().is_some() {
        format!("{header} {{ ... }}")
    } else {
        header.to_owned()
    };
    Hit {
        path: tree.path(symbol.file).to_path_buf(),
        key: symbol.key.clone(),
        role: symbol.role,
        name: symbol.name.clone(),
        range: symbol.range.clone(),
        span: symbol.span.clone(),
        resolution,
        header,
        line: text.get(..start).map_or(0, |t| t.matches('\n').count()) + 1,
    }
}

/// A Docker template's envsubst placeholder (`workspace-model.md`, "Docker templates").
pub struct Placeholder {
    /// The bytes of `$NAME` or `${NAME}`.
    pub span: Range<usize>,
    pub name: String,
}

/// The envsubst placeholders of the open document `uri`, if it is a Docker template: each
/// `$name` in an argument that neither the database nor a configuration of the file defines.
/// envsubst rewrites the text before nginx reads it, so the arguments of directives that compile
/// nothing (`listen ${NGINX_PORT}`) count too.
pub fn placeholders(ctx: &Ctx<'_>, uri: &Uri) -> Vec<Placeholder> {
    let mut found = Vec::new();
    let (Some(path), Some(document)) = (ctx.ws.path_of(uri), ctx.documents.get(uri)) else {
        return found;
    };
    let Some(context) = template(path) else {
        return found;
    };
    let protocol = Protocol::of(ContextSet::EMPTY.with(context)).unwrap_or(Protocol::Http);
    let configurations = ctx.ws.configurations(ctx.db, Some(path), &document.parse);
    let defined: std::collections::HashSet<&str> = configurations
        .iter()
        .flat_map(|(_, symbols)| {
            symbols
                .variables(Protocol::Http)
                .chain(symbols.variables(Protocol::Stream))
        })
        .collect();
    let tokens = document
        .parse
        .syntax()
        .descendants_with_tokens()
        .filter_map(nginx_conf_lang::syntax::NodeOrToken::into_token)
        .filter(|t| t.parent().is_some_and(|p| p.kind() == SyntaxKind::Arg));
    for token in tokens {
        let text = token.text();
        let base = usize::from(token.text_range().start());
        for variable in args::variables(text, base) {
            let braced = text.as_bytes().get(variable.range.start - base + 1) == Some(&b'{');
            if !braced && variable.name.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let name = variable.name.to_ascii_lowercase();
            if !embedded(ctx.db, ctx.settings, protocol, &name) && !defined.contains(name.as_str())
            {
                found.push(Placeholder {
                    span: variable.range,
                    name: variable.name.to_owned(),
                });
            }
        }
    }
    found
}

/// The editor's location of `range` in the file at `path`: the open document `uri` when it is
/// that file, so its URI is the one the editor gave.
fn location(ctx: &Ctx<'_>, uri: &Uri, path: &Path, range: Range<usize>) -> Option<Location> {
    let here = ctx.ws.path_of(uri).unwrap_or_else(|| Path::new(""));
    if path == here {
        let document = ctx.documents.get(uri)?;
        return Some(Location::new(uri.clone(), document.lines(ctx.encoding).range(range)));
    }
    ctx.ws.locate(path, range, ctx.encoding)
}

pub fn definition(
    ctx: &Ctx<'_>, params: &GotoDefinitionParams,
) -> Result<Option<GotoDefinitionResponse>, ResponseError> {
    let TextDocumentPositionParams {
        text_document,
        position,
    } = &params.text_document_position_params;
    let uri = &text_document.uri;
    let document = ctx.document(uri)?;
    // An `include`: the files it brings in.
    if let Some(path) = ctx.ws.path_of(uri) {
        let offset = document.lines(ctx.encoding).offset(*position);
        let targets: Vec<Location> = ctx
            .ws
            .include_targets(path, offset)
            .into_iter()
            .filter_map(|target| ctx.ws.locate(target, 0..0, ctx.encoding))
            .collect();
        if !targets.is_empty() {
            return Ok(Some(GotoDefinitionResponse::Array(targets)));
        }
    }
    let found = lookup(ctx, uri, *position)?;
    let locations: Vec<Location> = found
        .related
        .iter()
        .filter(|h| h.role == Role::Definition)
        .filter_map(|h| location(ctx, uri, &h.path, h.span.clone()))
        .collect();
    Ok((!locations.is_empty()).then_some(GotoDefinitionResponse::Array(locations)))
}

pub fn references(
    ctx: &Ctx<'_>, params: &ReferenceParams,
) -> Result<Option<Vec<Location>>, ResponseError> {
    let position = &params.text_document_position;
    let uri = &position.text_document.uri;
    let found = lookup(ctx, uri, position.position)?;
    let declarations = params.context.include_declaration;
    let locations: Vec<Location> = found
        .related
        .iter()
        .filter(|h| declarations || h.role == Role::Reference)
        .filter_map(|h| location(ctx, uri, &h.path, h.span.clone()))
        .collect();
    Ok((!locations.is_empty()).then_some(locations))
}

/// Why the name under the cursor can't be renamed, if it can't: a variable nginx defines, or
/// an envsubst placeholder.
fn refusal(found: &Lookup) -> Option<String> {
    let first = found.under.first()?;
    let name = &first.name;
    match first.resolution {
        Resolution::Embedded => {
            Some(format!("`${name}` is a variable nginx defines; it can't be renamed"))
        }
        Resolution::Placeholder => {
            Some(format!(
                "`${name}` is an envsubst placeholder, replaced from the container's environment"
            ))
        }
        _ => None,
    }
}

pub fn prepare_rename(
    ctx: &Ctx<'_>, params: &TextDocumentPositionParams,
) -> Result<Option<PrepareRenameResponse>, ResponseError> {
    let uri = &params.text_document.uri;
    let found = lookup(ctx, uri, params.position)?;
    if let Some(why) = refusal(&found) {
        return Err(error(ErrorCode::RequestFailed, why));
    }
    let here = ctx.ws.path_of(uri).unwrap_or_else(|| Path::new(""));
    let Some(first) = found.under.iter().find(|h| h.path == here) else {
        return Ok(None);
    };
    let document = ctx.document(uri)?;
    Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
        range:       document.lines(ctx.encoding).range(first.range.clone()),
        placeholder: first.name.clone(),
    }))
}

pub fn rename(
    ctx: &Ctx<'_>, params: &RenameParams,
) -> Result<Option<WorkspaceEdit>, ResponseError> {
    let position = &params.text_document_position;
    let uri = &position.text_document.uri;
    let found = lookup(ctx, uri, position.position)?;
    if let Some(why) = refusal(&found) {
        return Err(error(ErrorCode::RequestFailed, why));
    }
    let Some(first) = found.under.first() else {
        return Ok(None);
    };
    let new_name = valid_name(first.key.kind, &params.new_name)
        .map_err(|why| error(ErrorCode::InvalidParams, why))?;
    #[expect(clippy::mutable_key_type, reason = "`Uri` is never mutated")]
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for hit in &found.related {
        let Some(at) = location(ctx, uri, &hit.path, hit.range.clone()) else {
            continue;
        };
        changes.entry(at.uri).or_default().push(TextEdit {
            range:    at.range,
            new_text: new_name.clone(),
        });
    }
    Ok(Some(WorkspaceEdit {
        changes: Some(changes),
        ..WorkspaceEdit::default()
    }))
}

/// `new_name` as the new name of a `kind`, without a `$` or `@` the user typed, or why it can't
/// be one.
fn valid_name(kind: Kind, new_name: &str) -> Result<String, String> {
    let name = match kind {
        Kind::Variable => new_name.strip_prefix('$').unwrap_or(new_name),
        Kind::NamedLocation => new_name.strip_prefix('@').unwrap_or(new_name),
        Kind::Upstream | Kind::Ref(_) => new_name,
    };
    let bad = |what: &str| Err(format!("`{new_name}` is no {} name: {what}", kind.describe()));
    if name.is_empty() {
        return bad("it is empty");
    }
    match kind {
        Kind::Variable if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            bad("only letters, digits and `_`")
        }
        Kind::Variable if name.starts_with(|c: char| c.is_ascii_digit()) => {
            bad("`$1` and the like are regex captures")
        }
        _ if name.contains(|c: char| c.is_whitespace() || ";{}\"'$\\#".contains(c)) => {
            bad("no spaces, quotes, `$`, `#` or `;{}`")
        }
        Kind::Upstream | Kind::Ref(_) if name.contains([':', '/']) => bad("no `:` or `/`"),
        _ => Ok(name.to_owned()),
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "every handler has the shape `answer` takes"
)]
pub fn workspace_symbols(
    ctx: &Ctx<'_>, params: &WorkspaceSymbolParams,
) -> Result<Option<WorkspaceSymbolResponse>, ResponseError> {
    let query = params.query.to_lowercase();
    let mut seen: Vec<(PathBuf, Range<usize>)> = Vec::new();
    let mut found = Vec::new();
    for (tree, symbols) in ctx.ws.trees() {
        let mut push = |name: String, kind: SymbolKind, path: &Path, range: Range<usize>| {
            if !name.to_lowercase().contains(&query) {
                return;
            }
            let key = (path.to_path_buf(), range.clone());
            if seen.contains(&key) {
                return;
            }
            let Some(location) = ctx.ws.locate(path, range, ctx.encoding) else {
                return;
            };
            seen.push(key);
            found.push(WorkspaceSymbol {
                name,
                kind,
                tags: None,
                container_name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
                location: OneOf::Left(location),
                data: None,
            });
        };
        for (id, node) in tree.nodes() {
            if let Some(label) = server_label(tree, id) {
                push(label, SymbolKind::NAMESPACE, tree.path(node.file), node.name_range());
            }
        }
        for symbol in symbols.all() {
            let (kind, label) = match symbol.key.kind {
                Kind::Upstream => (SymbolKind::INTERFACE, format!("upstream {}", symbol.name)),
                Kind::NamedLocation => (SymbolKind::FUNCTION, format!("@{}", symbol.name)),
                Kind::Variable | Kind::Ref(_) => continue,
            };
            if symbol.role == Role::Definition {
                push(label, kind, tree.path(symbol.file), symbol.span.clone());
            }
        }
    }
    Ok(Some(WorkspaceSymbolResponse::Nested(found)))
}

/// The label of a virtual server: `server` and its names, or its first `listen` address when it
/// has no `server_name`. `None` for anything else.
fn server_label(tree: &ConfigTree, id: NodeId) -> Option<String> {
    let node = tree.node(id);
    let Place::Directives(contexts) = node.place else {
        return None;
    };
    let virtual_server = node.name == "server"
        && node.directive.block().is_some()
        && (contexts.contains(Context::Http) || contexts.contains(Context::Stream))
        && Protocol::of(contexts).is_some();
    if !virtual_server {
        return None;
    }
    let level = tree.level(&node.children, None);
    let args = |name: &str| -> Vec<String> {
        level
            .iter()
            .map(|(child, _)| tree.node(*child))
            .filter(|child| child.name == name)
            .flat_map(|child| child.directive.args().map(|a| a.text()))
            .collect()
    };
    let names = args("server_name");
    if !names.is_empty() {
        return Some(format!("server {}", names.join(" ")));
    }
    Some(
        args("listen")
            .first()
            .map_or_else(|| "server".to_owned(), |address| format!("server {address}")),
    )
}

#[cfg(test)]
mod tests {
    use nginx_conf_lang::db::RefKind;

    use super::*;

    #[test]
    fn new_names_are_checked_for_their_kind() {
        assert_eq!(valid_name(Kind::Variable, "$a_1").as_deref(), Ok("a_1"));
        assert!(valid_name(Kind::Variable, "1st").is_err());
        assert!(valid_name(Kind::Variable, "a-b").is_err());
        assert_eq!(valid_name(Kind::NamedLocation, "@fb").as_deref(), Ok("fb"));
        assert!(valid_name(Kind::Upstream, "b:80").is_err());
        assert!(valid_name(Kind::Ref(RefKind::ProxyCacheZone), "a b").is_err());
        assert_eq!(
            valid_name(Kind::Ref(RefKind::LogFormat), "main_json").as_deref(),
            Ok("main_json")
        );
        assert!(valid_name(Kind::Upstream, "").is_err());
    }
}
