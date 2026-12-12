//! Which directives may appear where, from one file alone.
//!
//! The context of a block comes from the directive that opens it: `server` in `http` opens
//! `http-server`, and `if` opens `http-if-in-server` or `http-if-in-location` depending on where
//! it is. The top level of a file is the open question: a file is often included somewhere
//! (`conf.d/*.conf` into `http`), and only the workspace model can tell where. Until then
//! [`file_contexts`] infers it from what the file itself holds.

use crate::db::{Body, Context, ContextSet, Database, Directive, TableKind};
use crate::syntax::ast::{self, AstNode};
use crate::syntax::{SyntaxKind, SyntaxNode};

/// What may appear at a place in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Directives of any of these contexts.
    Directives(ContextSet),
    /// The entries of a table block (`map`, `types`, ...), which are no directives.
    Table(TableKind),
    /// The body of a raw block (`content_by_lua_block`): not nginx syntax at all.
    Raw,
}

/// A directive's name without its quotes (D22: `"listen"` is `listen`).
#[must_use]
pub fn name(directive: &ast::Directive) -> Option<String> {
    let token = directive.name()?.token();
    let text = token.text();
    let unquoted = match token.kind() {
        SyntaxKind::QuotedString => {
            text.get(1..text.len().saturating_sub(1).max(1))
                .unwrap_or_default()
        }
        _ => text,
    };
    Some(unquoted.to_owned())
}

/// Whether the directive has a block or a raw block, finished or not.
fn has_block(directive: &ast::Directive) -> bool {
    directive.block().is_some() || directive.raw_block().is_some()
}

/// The database entries `directive` can be in a place of `contexts`. Entries that agree with
/// whether it has a block come first: `server` with a block in `http` is the virtual server, not
/// the upstream's `server`. If none agree, the ones that disagree, so hover still has docs for a
/// directive written wrong.
#[must_use]
pub fn resolve<'a>(
    db: &'a Database, directive: &ast::Directive, contexts: ContextSet,
) -> Vec<&'a Directive> {
    let Some(name) = name(directive) else {
        return Vec::new();
    };
    let here: Vec<&Directive> = db
        .named(&name)
        .iter()
        .filter(|d| !d.contexts.intersection(contexts).is_empty())
        .collect();
    let block = has_block(directive);
    let agreeing: Vec<&Directive> = here
        .iter()
        .copied()
        .filter(|d| d.is_block() == block)
        .collect();
    if agreeing.is_empty() { here } else { agreeing }
}

/// What may appear in the block of `directive`, which is in a place of `contexts`.
///
/// A block no data describes (an unknown directive, or one whose body is
/// [`Body::Unknown`]) may hold anything.
#[must_use]
pub fn body_place(db: &Database, directive: &ast::Directive, contexts: ContextSet) -> Place {
    let mut set = ContextSet::EMPTY;
    let mut table = None;
    let mut raw = false;
    for entry in resolve(db, directive, contexts) {
        match &entry.body {
            Body::Directives(body) => {
                for context in entry.contexts.intersection(contexts).iter() {
                    set = set.union(narrow(*body, context));
                }
            }
            Body::Table(kind) => table = Some(*kind),
            Body::Raw => raw = true,
            Body::Unknown => set = ContextSet::ANY,
            Body::None => {}
        }
    }
    if directive.raw_block().is_some() || (raw && set.is_empty()) {
        return Place::Raw;
    }
    if !set.is_empty() {
        return Place::Directives(set);
    }
    table.map_or(Place::Directives(ContextSet::ANY), Place::Table)
}

/// The contexts a block of `body` opens when its directive is in `context`: `if` opens the `if`
/// context of where it is.
fn narrow(body: ContextSet, context: Context) -> ContextSet {
    let other = match context {
        Context::HttpServer => Context::HttpIfInLocation,
        Context::HttpLocation => Context::HttpIfInServer,
        _ => return body,
    };
    body.iter().filter(|c| *c != other).collect()
}

/// The contexts the top level of `file` may be, inferred from its own directives: those where
/// every directive found there is allowed. A directive that would leave none is skipped, as it is
/// misplaced wherever the file goes. An empty file, or one of directives valid anywhere
/// (`include`), may be any context.
#[must_use]
pub fn file_contexts(db: &Database, file: &ast::SourceFile) -> ContextSet {
    let mut set = ContextSet::ANY;
    for directive in file.directives() {
        let Some(name) = name(&directive) else {
            continue;
        };
        let entries = db.named(&name);
        let block = has_block(&directive);
        let agreeing = entries.iter().filter(|d| d.is_block() == block);
        let mut allowed = agreeing.fold(ContextSet::EMPTY, |set, d| set.union(d.contexts));
        if allowed.is_empty() {
            allowed = entries
                .iter()
                .fold(ContextSet::EMPTY, |set, d| set.union(d.contexts));
        }
        let narrowed = set.intersection(allowed);
        if !narrowed.is_empty() {
            set = narrowed;
        }
    }
    set
}

/// What may appear at byte `offset` of `file`: in the innermost block whose braces enclose it,
/// or at the top level.
#[must_use]
pub fn place_at(db: &Database, file: &ast::SourceFile, offset: usize) -> Place {
    let mut place = Place::Directives(file_contexts(db, file));
    let mut level: Vec<ast::Directive> = file.directives().collect();
    loop {
        let Place::Directives(contexts) = place else {
            return place;
        };
        let Some(directive) = level.iter().find(|d| encloses(d, offset)) else {
            return place;
        };
        place = body_place(db, directive, contexts);
        level = directive
            .block()
            .map_or_default(|block| block.directives().collect());
    }
}

/// Whether `offset` is between the braces of the directive's block or raw block: after `{`, and
/// before `}` or anywhere after `{` if the block is still open.
fn encloses(directive: &ast::Directive, offset: usize) -> bool {
    let node: Option<SyntaxNode> = directive
        .block()
        .map(|block| block.syntax().clone())
        .or_else(|| directive.raw_block().map(|raw| raw.syntax().clone()));
    let Some(node) = node else {
        return false;
    };
    let mut tokens = node
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token);
    let Some(l_brace) = tokens.find(|t| t.kind() == SyntaxKind::LBrace) else {
        return false;
    };
    let r_brace = node
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|t| t.kind() == SyntaxKind::RBrace);
    let after = usize::from(l_brace.text_range().end()) <= offset;
    let before = r_brace.is_none_or(|r| offset <= usize::from(r.text_range().start()));
    after && before
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database;
    use crate::syntax::parse;

    /// The place at `$0` in `fixture`.
    fn place(fixture: &str) -> Place {
        let offset = fixture.find("$0").unwrap();
        let text = fixture.replacen("$0", "", 1);
        place_at(database(), &parse(&text).tree(), offset)
    }

    fn contexts(names: &[&str]) -> Place {
        Place::Directives(ContextSet::from_names(names).unwrap())
    }

    #[test]
    fn blocks_open_the_contexts_of_their_directive() {
        let main = "events {}\nhttp { server { location / { $0 } } }";
        assert_eq!(place(main), contexts(&["http-location"]));
        let server = "events {}\nhttp { server { $0 } }";
        assert_eq!(place(server), contexts(&["http-server"]));
        let stream = "stream { server { $0 } }";
        assert_eq!(place(stream), contexts(&["stream-server"]));
        assert_eq!(place("events {}\n$0"), contexts(&["main"]));
    }

    #[test]
    fn if_opens_the_if_context_of_where_it_is() {
        assert_eq!(
            place("http { server { if ($a) { $0 } } }"),
            contexts(&["http-if-in-server"])
        );
        assert_eq!(
            place("http { server { location / { if ($a) { $0 } } } }"),
            contexts(&["http-if-in-location"])
        );
    }

    #[test]
    fn tables_and_raw_blocks_hold_no_directives() {
        assert_eq!(place("http { map $a $b { $0 } }"), Place::Table(TableKind::Map));
        assert_eq!(place("http { types { $0 } }"), Place::Table(TableKind::Types));
        assert_eq!(
            place("http { server { location / { content_by_lua_block { $0 } } } }"),
            Place::Raw
        );
    }

    #[test]
    fn unclosed_blocks_run_to_the_end() {
        assert_eq!(place("http { server { serv$0"), contexts(&["http-server"]));
        assert_eq!(place("http { server { } $0"), contexts(&["http"]));
    }

    #[test]
    fn the_braces_bound_a_block() {
        assert_eq!(place("events {}\nhttp $0{ }"), contexts(&["main"]));
        assert_eq!(place("events {}\nhttp {$0}"), contexts(&["http"]));
        assert_eq!(place("events {}\nhttp { }$0"), contexts(&["main"]));
    }

    #[test]
    fn the_top_level_is_inferred_from_the_file() {
        // A virtual host for `conf.d/`: `server` and `upstream` with blocks are in `http` or
        // `stream`.
        let both = contexts(&["http", "stream"]);
        assert_eq!(place("upstream b { }\nserver { }\n$0"), both);
        // `location` only goes into servers and locations.
        assert_eq!(
            place("location / { }\n$0"),
            contexts(&["http-server", "http-location"])
        );
        // Nothing to go by.
        assert_eq!(place("$0"), Place::Directives(ContextSet::ANY));
        assert_eq!(place("include x;\n$0"), Place::Directives(ContextSet::ANY));
        // An unknown directive and a misplaced one change nothing.
        assert_eq!(place("events {}\nfoo_bar 1;\nlocation / {}\n$0"), contexts(&["main"]));
    }

    #[test]
    fn unknown_blocks_may_hold_anything() {
        assert_eq!(
            place("events {}\nhttp { foo_bar { $0 } }"),
            Place::Directives(ContextSet::ANY)
        );
    }

    #[test]
    fn quoted_names_are_names() {
        assert_eq!(place("events {}\n\"http\" { $0 }"), contexts(&["http"]));
    }
}
