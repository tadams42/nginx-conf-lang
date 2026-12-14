//! Which directives may appear where in a file.
//!
//! The context of a block comes from the directive that opens it: `server` in `http` opens
//! `http-server`, and `if` opens `http-if-in-server` or `http-if-in-location` depending on where
//! it is. The top level of a file is the open question: a file is often included somewhere
//! (`conf.d/*.conf` into `http`), and the workspace model (`crate::workspace`) tells where. For a
//! file no root includes, the file's own [`pragma`], a template's suffix ([`template`]) or
//! [`infer`] give it (`workspace-model.md`, "Orphans").

use std::path::Path;

use crate::db::{Body, Context, ContextSet, Database, Directive, TableKind};
use crate::syntax::ast::{self, AstNode};
use crate::syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// What may appear at a place in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

/// What a walk over one level does with a directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// An `include` to follow: the files it names continue the level.
    Include,
    /// A block of directives to walk, in its place.
    Block(ast::Block, Place),
    /// Nothing below it holds directives: no block, a table block, a raw block.
    Leaf,
}

/// Whether a directive named `name` in `place` is an `include` that brings in files: not inside a
/// raw block, where it is not nginx syntax.
#[must_use]
pub fn is_include(name: &str, place: Place) -> bool { name == "include" && place != Place::Raw }

/// What to do with `directive`, named `name`, in `place`, when walking a level as nginx reads it.
/// The include graph, the resolved configuration and its checks all walk this way.
#[must_use]
pub fn step(db: &Database, directive: &ast::Directive, name: &str, place: Place) -> Step {
    if is_include(name, place) {
        return Step::Include;
    }
    match (directive.block(), place) {
        (Some(block), Place::Directives(contexts)) => {
            Step::Block(block, body_place(db, directive, contexts))
        }
        _ => Step::Leaf,
    }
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

/// What may appear at byte `offset` of `file`, whose top level is `top`: in the innermost block
/// whose braces enclose it, or at the top level.
#[must_use]
pub fn place_at(db: &Database, file: &ast::SourceFile, offset: usize, top: Place) -> Place {
    let mut place = top;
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

/// The contexts a `# nginx-conf: context=...` pragma names: those of the data files
/// (`http-server`), and for the http contexts also the name without `http-` (`server`).
///
/// # Errors
///
/// The first name that is no context.
pub fn parse_contexts(list: &str) -> Result<ContextSet, String> {
    let mut set = ContextSet::EMPTY;
    for name in list.split(',').map(str::trim) {
        let context = name
            .parse::<Context>()
            .or_else(|_| format!("http-{name}").parse::<Context>())
            .map_err(|_unknown| format!("unknown context {name:?}"))?;
        set = set.with(context);
    }
    Ok(set)
}

/// A `# nginx-conf: context=...` pragma before the first directive of `file` (A33), with the byte
/// range of its comment: the contexts it names, or why it names none.
#[must_use]
pub fn pragma(
    file: &ast::SourceFile,
) -> Option<(std::ops::Range<usize>, Result<ContextSet, String>)> {
    for element in file.syntax().children_with_tokens() {
        let token = match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::Directive => return None,
            NodeOrToken::Node(_) => continue,
            NodeOrToken::Token(token) => token,
        };
        if token.kind() != SyntaxKind::Comment {
            continue;
        }
        let Some(rest) = crate::fmt::control(token.text()) else {
            continue;
        };
        let Some(list) = rest.trim().strip_prefix("context") else {
            continue;
        };
        let Some(list) = list.trim_start().strip_prefix('=') else {
            continue;
        };
        let range = usize::from(token.text_range().start())..usize::from(token.text_range().end());
        return Some((range, parse_contexts(list)));
    }
    None
}

/// Whether `file` doesn't look like nginx configuration, as when the editor claims an Apache or
/// supervisor file by its name (A125): its first directive's name can't be an nginx directive's,
/// all of which are lowercase words. A name with `<`, `[` or `/` in it, or with an uppercase letter
/// (`<VirtualHost`, `<?xml`, `[program:x]`, `/usr/lib`, `Listen`) gives it away.
#[must_use]
pub fn foreign(file: &ast::SourceFile) -> bool {
    file.directives()
        .next()
        .and_then(|d| name(&d))
        .is_some_and(|name| {
            name.chars()
                .any(|c| matches!(c, '<' | '[' | '/') || c.is_uppercase())
        })
}

/// The default context of a Docker template no root includes (A67): `http` for `*.template`,
/// `stream` for `*.stream-template`.
#[must_use]
pub fn template(path: &Path) -> Option<Context> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".stream-template") {
        Some(Context::Stream)
    } else if name.ends_with(".template") {
        Some(Context::Http)
    } else {
        None
    }
}

/// The contexts of an orphan's top level, inferred from its contents (`workspace-model.md`,
/// "Orphans"). [`ContextSet::ANY`] is `Unknown`: nothing tells.
///
/// In order: a directive allowed only in `main` (`events`, `http`, `worker_processes`) makes
/// `main`; `server` blocks make `http`, or `stream` if they hold stream markers and no
/// `location`; `location`, `listen` or `server_name` make `http-server`, or `stream-server` with
/// stream markers and no `location`; `upstream`, `map` or `log_format` make `http`, or `stream`
/// with markers. Anything else gets the contexts every directive at its top level allows
/// ([`file_contexts`]), the http ones when that leaves both http and stream ones, unless there are
/// stream markers. The stream markers are `proxy_pass` with an address but no scheme and `listen`
/// with `udp`.
#[must_use]
pub fn infer(db: &Database, file: &ast::SourceFile) -> ContextSet {
    let top: Vec<(String, ast::Directive)> = file
        .directives()
        .filter_map(|d| Some((name(&d)?, d)))
        .collect();
    let has = |names: &[&str]| top.iter().any(|(n, _)| names.contains(&n.as_str()));
    let main_only = top.iter().any(|(n, d)| {
        let entries = db.named(n);
        !entries.is_empty()
            && entries
                .iter()
                .filter(|e| e.is_block() == has_block(d))
                .all(|e| e.contexts == ContextSet::EMPTY.with(Context::Main))
            && entries.iter().any(|e| e.is_block() == has_block(d))
    });
    if main_only {
        return ContextSet::EMPTY.with(Context::Main);
    }
    let stream = stream_markers(file.syntax());
    let location = file
        .syntax()
        .descendants()
        .filter_map(ast::Directive::cast)
        .any(|d| name(&d).as_deref() == Some("location"));
    let one = |context: Context| ContextSet::EMPTY.with(context);
    let servers = top
        .iter()
        .any(|(n, d)| n == "server" && d.block().is_some());
    if servers {
        return one(if stream && !location {
            Context::Stream
        } else {
            Context::Http
        });
    }
    if has(&["location", "listen", "server_name"]) {
        let context = if stream && !location {
            Context::StreamServer
        } else {
            Context::HttpServer
        };
        return one(context);
    }
    if has(&["upstream", "map", "log_format"]) {
        return one(if stream {
            Context::Stream
        } else {
            Context::Http
        });
    }
    let set = file_contexts(db, file);
    if set.is_any() {
        return set;
    }
    let http: ContextSet = set
        .iter()
        .filter(|c| c.name().starts_with("http"))
        .collect();
    let streams: ContextSet = set
        .iter()
        .filter(|c| c.name().starts_with("stream"))
        .collect();
    match (http.is_empty(), streams.is_empty()) {
        (false, false) if stream => streams,
        (false, false) => http,
        _ => set,
    }
}

/// Whether the tree holds `proxy_pass` to an address without a scheme, or `listen ... udp`: stream
/// configuration, not http.
fn stream_markers(root: &SyntaxNode) -> bool {
    root.descendants()
        .filter_map(ast::Directive::cast)
        .any(|d| {
            let args: Vec<String> = d.args().map(|a| a.text()).collect();
            match name(&d).as_deref() {
                Some("proxy_pass") => {
                    args.first()
                        .is_some_and(|a| !a.contains("://") && !a.starts_with('$'))
                }
                Some("listen") => args.iter().skip(1).any(|a| a == "udp"),
                _ => false,
            }
        })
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
        let file = parse(&text).tree();
        let top = Place::Directives(file_contexts(database(), &file));
        place_at(database(), &file, offset, top)
    }

    fn inferred(text: &str) -> ContextSet { infer(database(), &parse(text).tree()) }

    fn set(names: &[&str]) -> ContextSet { ContextSet::from_names(names).unwrap() }

    #[test]
    fn the_inference_table() {
        assert_eq!(inferred("worker_processes 2;\nevents {}\n"), set(&["main"]));
        assert_eq!(inferred("http { }\n"), set(&["main"]));
        assert_eq!(inferred("server { location / { } }\n"), set(&["http"]));
        // `http` wins when nothing tells.
        assert_eq!(inferred("upstream b { }\nserver { }\n"), set(&["http"]));
        assert_eq!(
            inferred("server { listen 53 udp; proxy_pass dns; }\n"),
            set(&["stream"])
        );
        assert_eq!(inferred("location / { }\n"), set(&["http-server"]));
        assert_eq!(inferred("listen 80;\nserver_name a;\n"), set(&["http-server"]));
        assert_eq!(
            inferred("listen 53 udp;\nproxy_pass b:53;\n"),
            set(&["stream-server"])
        );
        assert_eq!(inferred("map $a $b { }\n"), set(&["http"]));
        assert_eq!(inferred("log_format x '$a';\n"), set(&["http"]));
        assert_eq!(
            inferred("proxy_set_header A b;\nadd_header B c;\n"),
            set(&["http", "http-server", "http-location"])
        );
        // Http wins over the stream contexts `proxy_connect_timeout` also has.
        assert_eq!(
            inferred("proxy_connect_timeout 1s;\n"),
            set(&["http", "http-server", "http-location"])
        );
        assert_eq!(
            inferred("proxy_connect_timeout 1s;\nproxy_pass b:1;\n"),
            set(&["stream-server"])
        );
        assert!(inferred("").is_any());
        assert!(inferred("include a.conf;\n").is_any());
    }

    fn pragma_of(text: &str) -> Option<Result<ContextSet, String>> {
        pragma(&parse(text).tree()).map(|(_, contexts)| contexts)
    }

    #[test]
    fn the_context_pragma() {
        assert_eq!(
            pragma_of("# nginx-conf: context=server\nroot /;\n"),
            Some(Ok(set(&["http-server"])))
        );
        assert_eq!(
            pragma_of("# licence\n\n#nginx-conf: context = http, stream-server\n"),
            Some(Ok(set(&["http", "stream-server"])))
        );
        assert_eq!(
            pragma_of("# nginx-conf: context=location,http-location"),
            Some(Ok(set(&["http-location"])))
        );
        assert_eq!(
            pragma_of("# nginx-conf: context=srever\n"),
            Some(Err("unknown context \"srever\"".to_owned()))
        );
        // Only before the first directive.
        assert_eq!(pragma_of("root /;\n# nginx-conf: context=server\n"), None);
        assert_eq!(pragma_of("# nginx-conf: allow(x)\n"), None);
    }

    #[test]
    fn template_suffixes() {
        assert_eq!(template(Path::new("/t/default.conf.template")), Some(Context::Http));
        assert_eq!(template(Path::new("/t/dns.stream-template")), Some(Context::Stream));
        assert_eq!(template(Path::new("/t/default.conf")), None);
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
