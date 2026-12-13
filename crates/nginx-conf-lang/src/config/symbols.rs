//! The symbol table of a resolved configuration (`workspace-model.md`, "The resolved
//! configuration"): every name [`analysis::symbols`](crate::analysis::symbols) finds in a
//! [`ConfigTree`]'s directives, with where it is, keyed so that the names one definition covers
//! share a [`Key`].
//!
//! - Variables, upstreams, zones and `log_format` names are one namespace per protocol: a `set` in
//!   one `location` defines the variable everywhere in `http`, and nowhere in `stream`.
//! - Named locations are one namespace per `server`, which holds them in nginx.
//! - Variables, upstreams and `log_format` names ignore case, as nginx compares them.
//!
//! A file included in two places appears twice, so a name in it may have a key in each.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use super::tree::{ConfigTree, FileId, NodeId};
use crate::analysis::context::{Place, template};
use crate::analysis::symbols::{Kind, Protocol, Role, occurrences_named};
use crate::db::{Context, Database, Source};
use crate::settings::Settings;

/// What makes two names the same name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub kind:     Kind,
    pub protocol: Protocol,
    /// For a named location, the `server` holding it; `None` outside any.
    pub scope:    Option<NodeId>,
    /// The name, lowercased for a kind that ignores case.
    pub name:     String,
}

/// A name in the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub key:   Key,
    pub role:  Role,
    /// The name as written.
    pub name:  String,
    /// The directive it is in.
    pub node:  NodeId,
    pub file:  FileId,
    /// The bytes of the name.
    pub range: Range<usize>,
    /// The bytes of the whole reference, `$name` or `@name`.
    pub span:  Range<usize>,
}

/// Every name of one [`ConfigTree`].
#[derive(Debug, Clone, Default)]
pub struct Symbols {
    symbols: Vec<Symbol>,
    /// The symbols of each node: a range of `symbols`.
    by_node: HashMap<NodeId, Range<usize>>,
    defined: HashSet<Key>,
}

impl Symbols {
    /// The names in `tree`'s directives.
    #[must_use]
    pub fn build(tree: &ConfigTree, db: &Database) -> Self {
        let mut table = Self::default();
        for (id, node) in tree.nodes() {
            let Some(protocol) = protocol(tree, id) else {
                continue;
            };
            let start = table.symbols.len();
            for occurrence in occurrences_named(db, &node.directive, &node.name, node.place) {
                let scope = match occurrence.kind {
                    Kind::NamedLocation => server(tree, id),
                    _ => None,
                };
                let name = if occurrence.kind.ignores_case() {
                    occurrence.name.to_ascii_lowercase()
                } else {
                    occurrence.name.clone()
                };
                let key = Key {
                    kind: occurrence.kind,
                    protocol,
                    scope,
                    name,
                };
                if occurrence.role == Role::Definition {
                    table.defined.insert(key.clone());
                }
                table.symbols.push(Symbol {
                    key,
                    role: occurrence.role,
                    name: occurrence.name,
                    node: id,
                    file: node.file,
                    range: occurrence.range,
                    span: occurrence.span,
                });
            }
            if table.symbols.len() > start {
                table.by_node.insert(id, start..table.symbols.len());
            }
        }
        table
    }

    /// Every symbol, in tree order.
    #[must_use]
    pub fn all(&self) -> &[Symbol] { &self.symbols }

    /// The symbols in the directive `id`.
    #[must_use]
    pub fn of_node(&self, id: NodeId) -> &[Symbol] {
        self.by_node
            .get(&id)
            .and_then(|range| self.symbols.get(range.clone()))
            .unwrap_or_default()
    }

    /// Whether something defines `key`.
    #[must_use]
    pub fn is_defined(&self, key: &Key) -> bool { self.defined.contains(key) }

    /// The symbols at byte `offset` of the file `path`: those whose span holds it or ends there
    /// (the cursor right after a name). One per place the file appears in.
    #[must_use]
    pub fn at<'a>(&'a self, tree: &ConfigTree, path: &Path, offset: usize) -> Vec<&'a Symbol> {
        self.symbols
            .iter()
            .filter(|s| s.span.start <= offset && offset <= s.span.end)
            .filter(|s| tree.path(s.file) == path)
            .collect()
    }

    /// The symbols with `key`.
    pub fn with_key<'a>(&'a self, key: &'a Key) -> impl Iterator<Item = &'a Symbol> + 'a {
        self.symbols.iter().filter(move |s| &s.key == key)
    }

    /// The names of the variables the configuration defines for `protocol`, lowercased.
    pub fn variables(&self, protocol: Protocol) -> impl Iterator<Item = &str> {
        self.defined
            .iter()
            .filter(move |k| k.kind == Kind::Variable && k.protocol == protocol)
            .map(|k| k.name.as_str())
    }

    /// The names of `kind` the configuration defines for `protocol`, as first written, each
    /// once, sorted. Named locations are those of the `server` holding the directive at byte
    /// `offset` of the file `path`, or of every `server` outside one, where nginx looks them up
    /// per request.
    #[must_use]
    pub fn defined_names(
        &self, tree: &ConfigTree, kind: Kind, protocol: Protocol, path: &Path, offset: usize,
    ) -> Vec<&str> {
        let scopes: HashSet<NodeId> = if kind == Kind::NamedLocation {
            tree.nodes()
                .filter(|(_, n)| tree.path(n.file) == path && n.range().contains(&offset))
                .filter_map(|(id, _)| server(tree, id))
                .collect()
        } else {
            HashSet::new()
        };
        let mut seen = HashSet::new();
        let mut names: Vec<&str> = self
            .symbols
            .iter()
            .filter(|s| s.role == Role::Definition)
            .filter(|s| s.key.kind == kind && s.key.protocol == protocol)
            .filter(|s| scopes.is_empty() || s.key.scope.is_some_and(|id| scopes.contains(&id)))
            .filter(|s| seen.insert(&s.key))
            .map(|s| s.name.as_str())
            .collect();
        names.sort_unstable();
        names
    }

    /// What `symbol`, a reference, refers to, as far as `unknown-variable` and
    /// `unknown-named-location` care: [`Resolution::Unknown`] is reported.
    #[must_use]
    pub fn resolve(
        &self, tree: &ConfigTree, symbol: &Symbol, db: &Database, settings: &Settings,
    ) -> Resolution {
        if symbol.role == Role::Definition || self.is_defined(&symbol.key) {
            return Resolution::Defined;
        }
        match symbol.key.kind {
            Kind::Variable => {
                if embedded(db, settings, symbol.key.protocol, &symbol.key.name) {
                    Resolution::Embedded
                } else if template(tree.path(symbol.file)).is_some() {
                    Resolution::Placeholder
                } else {
                    Resolution::Unknown
                }
            }
            // At `http` level each server resolves it among its own, when a request needs it.
            Kind::NamedLocation if symbol.key.scope.is_none() => Resolution::Elsewhere,
            Kind::NamedLocation => Resolution::Unknown,
            // Nothing reports these yet: a hostname may be an upstream's place.
            Kind::Upstream | Kind::Ref(_) => Resolution::Elsewhere,
        }
    }
}

/// What a reference refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// A definition in the configuration.
    Defined,
    /// An embedded variable, or one of a family (`$http_...`), of an enabled module.
    Embedded,
    /// An envsubst placeholder: a variable nothing defines, in a Docker template (A67).
    Placeholder,
    /// Nothing that could be checked: an upstream name may be a hostname, a named location used
    /// outside any `server` is looked up in the server a request reaches.
    Elsewhere,
    /// Nothing at all.
    Unknown,
}

/// Whether `name` (lowercased) is an embedded variable of `protocol`, of a module `settings`
/// enable.
#[must_use]
pub fn embedded(db: &Database, settings: &Settings, protocol: Protocol, name: &str) -> bool {
    db.variable(name).iter().any(|v| {
        let enabled = match &v.source {
            Source::ThirdParty(project) => settings.module_enabled(project),
            _ => true,
        };
        enabled && Protocol::of_module(&v.module) == protocol
    })
}

/// The protocol of the node `id`: of its own place, or for a table entry, of the block it is
/// in.
fn protocol(tree: &ConfigTree, id: NodeId) -> Option<Protocol> {
    let mut current = Some(id);
    while let Some(id) = current {
        let node = tree.node(id);
        if let Place::Directives(contexts) = node.place {
            return Protocol::of(contexts);
        }
        current = node.parent;
    }
    None
}

/// The `server` block of `http` holding the node `id`, through any `include`s.
fn server(tree: &ConfigTree, id: NodeId) -> Option<NodeId> {
    let mut current = tree.node(id).parent;
    while let Some(id) = current {
        let node = tree.node(id);
        let in_http = matches!(node.place, Place::Directives(set) if set.contains(Context::Http));
        if node.name == "server" && in_http && node.directive.block().is_some() {
            return Some(id);
        }
        current = node.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::db::database;
    use crate::workspace::fs::MemoryFs;
    use crate::workspace::{Cache, Scope, Workspace};

    /// The tree and symbols of the root `/w/nginx.conf` with `files` next to it.
    fn build(files: &[(&str, &str)]) -> (ConfigTree, Symbols) {
        let mut fs = MemoryFs::new();
        for (path, text) in files {
            fs.file(format!("/w/{path}"), *text);
        }
        let mut cache = Cache::default();
        let scope = Scope {
            dir: PathBuf::from("/w"),
            folder: true,
            ..Scope::default()
        };
        let workspace = Workspace::build(&fs, &mut cache.sources(&fs), database(), &[scope], &[]);
        let graph = &workspace.graphs()[0];
        let tree = ConfigTree::build(graph, &mut cache.sources(&fs), database());
        let symbols = Symbols::build(&tree, database());
        (tree, symbols)
    }

    #[test]
    fn variables_are_per_protocol_and_ignore_case() {
        let (tree, symbols) = build(&[(
            "nginx.conf",
            "events {}\nhttp { server { set $Foo 1; return 200 $foo; } }\n\
             stream { server { listen 1; return $foo; } }\n",
        )]);
        assert!(tree.complete);
        let refs: Vec<(Protocol, Resolution)> = symbols
            .all()
            .iter()
            .filter(|s| s.role == Role::Reference)
            .map(|s| {
                (
                    s.key.protocol,
                    symbols.resolve(&tree, s, database(), &Settings::default()),
                )
            })
            .collect();
        assert_eq!(
            refs,
            [
                (Protocol::Http, Resolution::Defined),
                (Protocol::Stream, Resolution::Unknown),
            ]
        );
    }

    #[test]
    fn defined_names_per_kind_and_server() {
        let text = "events {}\nhttp {\n  upstream back { server 127.0.0.1; }\n  \
                    server { location @a { } location / { try_files $uri @a; } }\n  \
                    server { listen 81; location @b { } }\n}\nstream { upstream s { server \
                    127.0.0.1:1; } }\n";
        let (tree, symbols) = build(&[("nginx.conf", text)]);
        let path = Path::new("/w/nginx.conf");
        let names =
            |kind, protocol, offset| symbols.defined_names(&tree, kind, protocol, path, offset);
        assert_eq!(names(Kind::Upstream, Protocol::Http, 0), ["back"]);
        assert_eq!(names(Kind::Upstream, Protocol::Stream, 0), ["s"]);
        let in_first = text.find("try_files").unwrap();
        assert_eq!(names(Kind::NamedLocation, Protocol::Http, in_first), ["a"]);
        assert_eq!(names(Kind::NamedLocation, Protocol::Http, 0), ["a", "b"]);
    }

    #[test]
    fn named_locations_are_per_server_through_includes() {
        let (tree, symbols) = build(&[
            (
                "nginx.conf",
                "events {}\nhttp {\n  server { include loc.conf; location @a { } }\n  \
                 server { listen 81; include loc.conf; }\n}\n",
            ),
            ("loc.conf", "location / { try_files $uri @a; }\n"),
        ]);
        let resolved: Vec<Resolution> = symbols
            .all()
            .iter()
            .filter(|s| s.key.kind == Kind::NamedLocation && s.role == Role::Reference)
            .map(|s| symbols.resolve(&tree, s, database(), &Settings::default()))
            .collect();
        assert_eq!(resolved, [Resolution::Defined, Resolution::Unknown]);
        // The same bytes of loc.conf, once per server.
        let at = symbols.at(&tree, Path::new("/w/loc.conf"), 30);
        assert_eq!(at.len(), 2);
        assert_ne!(at[0].key, at[1].key);
    }

    #[test]
    fn a_missing_include_makes_the_tree_incomplete() {
        let (tree, _) = build(&[("nginx.conf", "events {}\nhttp { include missing.conf; }\n")]);
        assert!(!tree.complete);
        // A glob matching nothing is no gap.
        let (tree, _) = build(&[("nginx.conf", "events {}\nhttp { include none/*.conf; }\n")]);
        assert!(tree.complete);
    }
}
