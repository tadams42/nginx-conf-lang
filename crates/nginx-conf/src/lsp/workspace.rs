//! The workspace model in the server (`workspace-model.md`): the library's [`Workspace`] over the
//! real disk, with the editor's text for open documents.
//!
//! Every change marks the model stale ([`WorkspaceState::dirty`]); the server rebuilds it before
//! the next request or diagnostics run. A rebuild re-walks the include graphs over cached trees:
//! a file is read from disk once, and again only after a watched-file event names it. The scan
//! of the workspace folders is cached too ([`Disk`]), until an `nginx.conf` appears or goes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use lsp_types::{FileChangeType, Location, Uri};
use nginx_conf_lang::analysis::context::Place;
use nginx_conf_lang::config::check::Finding;
use nginx_conf_lang::config::checked::Checked;
use nginx_conf_lang::config::diagnostics::Diagnostic;
use nginx_conf_lang::config::symbols::Symbols;
use nginx_conf_lang::config::tree::ConfigTree;
use nginx_conf_lang::db::Database;
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::syntax::Parse;
use nginx_conf_lang::text::Encoding;
use nginx_conf_lang::workspace::fs::{FileSystem, ROOT_NAME};
use nginx_conf_lang::workspace::{
    Cache, ContextSource, DirEntry, FileContext, Problem, Root, Scope, Workspace, path_entries,
};
use serde::Serialize;

use super::document::Positions;
use super::extend_unique;
use super::uri::{path_to_uri, uri_to_path};
use crate::disk::Disk;

#[derive(Debug, Default)]
pub struct WorkspaceState {
    disk:      Disk,
    cache:     Cache,
    model:     Workspace,
    /// Whether something changed since the last [`Self::rebuild`].
    pub dirty: bool,
    /// The canonical path of each open document that is a local file.
    paths:     HashMap<Uri, PathBuf>,
    /// Directories with a watcher already.
    watched:   HashSet<PathBuf>,
    /// Each root's resolved configuration, its names, and what the checks found in it.
    checked:   Checked,
    /// Each scope directory that resolves to another path (a link, macOS's `/var`), by its
    /// resolved path, deepest first: files under it get URIs under the path the editor knows.
    aliases:   Vec<(PathBuf, PathBuf)>,
}

/// The workspace part of `nginx/status`: the roots reaching a document and its top-level
/// context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextStatus {
    /// Where the context came from.
    pub source:   ContextSource,
    /// The contexts its top level is in; empty for a file of table entries or `unknown`.
    pub contexts: Vec<&'static str>,
    /// The table block whose entries the file holds (`map`, `types`, ...), if it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table:    Option<&'static str>,
}

impl WorkspaceState {
    /// A document opened, or its text changed: the editor's tree replaces the disk's.
    pub fn set_text(&mut self, uri: &Uri, parse: &Parse) {
        let path = if let Some(path) = self.paths.get(uri) {
            path.clone()
        } else {
            let Some(path) = uri_to_path(uri.as_str()) else {
                return;
            };
            let path = self.disk.canonicalize(&path);
            self.paths.insert(uri.clone(), path.clone());
            path
        };
        self.cache.open(path, parse.clone());
        self.dirty = true;
    }

    /// A document closed: the disk's text counts again.
    pub fn close(&mut self, uri: &Uri) {
        if let Some(path) = self.paths.remove(uri) {
            self.cache.close(&path);
            self.cache.forget(&path);
        }
        self.dirty = true;
    }

    /// A watched file changed on disk. Only a change the graphs can see marks the model stale:
    /// to a file they reach or miss, in a directory a glob lists, or to an `nginx.conf`. Others,
    /// which the `**/*` watcher of editors without relative patterns reports too, are ignored.
    pub fn file_changed(&mut self, uri: &Uri, kind: FileChangeType) {
        let Some(path) = uri_to_path(uri.as_str()) else {
            return;
        };
        let canonical = self.disk.canonicalize(&path);
        let root_name = path.file_name().is_some_and(|n| n == ROOT_NAME);
        let watched = self.model.watched();
        let seen =
            |p: &Path| watched.contains(p) || p.parent().is_some_and(|d| watched.contains(d));
        if !(root_name || seen(&path) || seen(&canonical)) {
            return;
        }
        self.cache.forget(&path);
        self.cache.forget(&canonical);
        if kind != FileChangeType::CHANGED && root_name {
            self.disk.forget_scans();
        }
        self.dirty = true;
    }

    /// `nginx/reloadWorkspace`: every file read again, every folder scanned again.
    pub fn reload(&mut self) {
        self.cache.forget_all();
        self.disk.forget_scans();
        self.dirty = true;
    }

    /// Finds the roots and builds their graphs again, then checks each root's resolved
    /// configuration under `settings_for` its path.
    pub fn rebuild(
        &mut self, db: &Database, scopes: &[Scope], settings_for: &dyn Fn(&Path) -> Settings,
    ) {
        let mut open: Vec<PathBuf> = self.paths.values().cloned().collect();
        open.sort();
        self.aliases = scopes
            .iter()
            .filter_map(|s| {
                let canonical = self.disk.canonicalize(&s.dir);
                (canonical != s.dir).then(|| (canonical, s.dir.clone()))
            })
            .collect();
        self.aliases
            .sort_by_key(|(canonical, _)| std::cmp::Reverse(canonical.components().count()));
        self.model =
            Workspace::build(&self.disk, &mut self.cache.sources(&self.disk), db, scopes, &open);
        self.checked =
            Checked::build(&self.model, &mut self.cache.sources(&self.disk), db, settings_for);
        for missing in self.model.missing_roots() {
            tracing::warn!("`roots` lists {}, which is no file", missing.display());
        }
        for ignored in self.model.ignored_roots() {
            tracing::warn!(
                "`roots` lists {}, in the scope of a settings file nested below: ignored",
                ignored.display()
            );
        }
        tracing::debug!(
            "workspace: {} root(s), {} file(s)",
            self.model.graphs().len(),
            self.model.reachable().len()
        );
        self.dirty = false;
    }

    /// The top level of the open document `uri`, whose tree is `parse`.
    pub fn context(&self, db: &Database, uri: &Uri, parse: &Parse) -> FileContext {
        let path = self.paths.get(uri).cloned().unwrap_or_default();
        self.model.file_context(db, &path, parse)
    }

    /// What `nginx/status` says about the open document `uri`.
    pub fn status(&self, db: &Database, uri: &Uri, parse: &Parse) -> (Vec<Uri>, ContextStatus) {
        let context = self.context(db, uri, parse);
        let roots = context
            .roots
            .iter()
            .filter_map(|r| self.uri_of(r))
            .collect();
        let (contexts, table) = match context.top {
            Place::Directives(set) if set.is_any() => (Vec::new(), None),
            Place::Directives(set) => {
                (set.iter().map(nginx_conf_lang::db::Context::name).collect(), None)
            }
            Place::Table(kind) => (Vec::new(), Some(kind.name())),
            Place::Raw => (Vec::new(), None),
        };
        (
            roots,
            ContextStatus {
                source: context.source,
                contexts,
                table,
            },
        )
    }

    /// The graph's problems in the file at canonical path `path`.
    pub fn problems_in(&self, path: &Path) -> Vec<&Problem> { self.model.problems_in(path) }

    /// What the checks find in the file at canonical path `path` (`None` for a document that is no
    /// local file), whose tree is `parse`: the roots' findings if a root reaches it, else those of
    /// the file alone in its own context; then its context pragma's.
    pub fn findings(
        &self, db: &Database, path: Option<&Path>, parse: &Parse, settings: &Settings,
    ) -> Vec<Finding> {
        let path = path.unwrap_or_else(|| Path::new(""));
        self.checked
            .findings(&self.model, db, path, parse, settings)
    }

    /// The diagnostics of the file at canonical path `path` (`None` for a document that is no
    /// local file), whose tree is `parse`, under `settings`.
    pub fn diagnostics(
        &self, db: &Database, path: Option<&Path>, parse: &Parse, settings: &Settings,
    ) -> Vec<Diagnostic> {
        let path = path.unwrap_or_else(|| Path::new(""));
        self.checked
            .diagnostics(&self.model, db, path, parse, settings)
    }

    /// Every root's resolved configuration and its names.
    pub fn trees(&self) -> &[(ConfigTree, Symbols)] { self.checked.trees() }

    /// The resolved configurations the file at canonical path `path` (`None` for a document that
    /// is no local file), whose tree is `parse`, is part of: each root's that reaches it, or for a
    /// file no root reaches, its own alone, read under the file's `settings`.
    pub fn configurations(
        &self, db: &Database, path: Option<&Path>, parse: &Parse, settings: &Settings,
    ) -> Configurations<'_> {
        let path = path.unwrap_or_else(|| Path::new(""));
        let roots: Vec<&(ConfigTree, Symbols)> = self.trees_reaching(path).collect();
        if roots.is_empty() {
            let top = self.model.file_context(db, path, parse).top;
            let tree = ConfigTree::single(path, parse, top, db);
            let symbols = Symbols::build(&tree, db, settings);
            Configurations::Alone(Box::new((tree, symbols)))
        } else {
            Configurations::Roots(roots)
        }
    }

    /// The files the `include` at byte `offset` of the file at canonical path `path` brings in,
    /// in nginx's order, each once.
    pub fn include_targets(&self, path: &Path, offset: usize) -> Vec<&Path> {
        let mut targets: Vec<&Path> = Vec::new();
        let edges = self.model.graphs().iter().flat_map(|g| &g.edges);
        for edge in edges.filter(|e| {
            e.site.file == path && e.site.range.start <= offset && offset <= e.site.range.end
        }) {
            if !targets.contains(&edge.target.as_path()) {
                targets.push(&edge.target);
            }
        }
        targets
    }

    /// The `include`s in the file at canonical path `path`, by the range of the directive, each
    /// with the files it brings in, in nginx's order.
    pub fn include_sites(&self, path: &Path) -> Vec<(std::ops::Range<usize>, Vec<&Path>)> {
        let mut sites: Vec<(std::ops::Range<usize>, Vec<&Path>)> = Vec::new();
        let edges = self.model.graphs().iter().flat_map(|g| &g.edges);
        for edge in edges.filter(|e| e.site.file == path) {
            let target = edge.target.as_path();
            match sites
                .iter_mut()
                .find(|(range, _)| *range == edge.site.range)
            {
                Some((_, targets)) if !targets.contains(&target) => targets.push(target),
                Some(_) => {}
                None => sites.push((edge.site.range.clone(), vec![target])),
            }
        }
        sites
    }

    /// The file an absolute path argument `value` names in the configuration of the root at
    /// `root`, through the root's path mappings. `None` for a relative path, which nginx resolves
    /// against its compiled-in prefix, unknown here, and when that is no file on disk.
    pub fn path_argument(&self, root: &Path, value: &str) -> Option<PathBuf> {
        let graph = self.model.graphs().iter().find(|g| g.root.path == root)?;
        let value = Path::new(value);
        if !value.is_absolute() {
            return None;
        }
        let path = graph.root.mappings.apply(value).0;
        (self.disk.kind(&path) == Some(nginx_conf_lang::workspace::fs::Kind::File)).then_some(path)
    }

    /// The resolved configuration and names of each root that reaches the file at canonical path
    /// `path`.
    fn trees_reaching<'s, 'p>(
        &'s self, path: &'p Path,
    ) -> impl Iterator<Item = &'s (ConfigTree, Symbols)> + use<'s, 'p> {
        self.checked
            .trees()
            .iter()
            .filter(move |(tree, _)| tree.files().iter().any(|f| f == path))
    }

    /// The roots that reach the file at canonical path `path`.
    fn roots_reaching(&self, path: &Path) -> Vec<&Root> {
        let mut roots = Vec::new();
        for (tree, _) in self.trees_reaching(path) {
            if let Some(graph) = self
                .model
                .graphs()
                .iter()
                .find(|g| g.root.path == tree.root)
            {
                roots.push(&graph.root);
            }
        }
        roots
    }

    /// The entries of the directory a path argument being typed in the file at canonical path
    /// `path` names (`workspace::path_entries`), through each root reaching the file, or the disk
    /// alone for a file no root reaches. Each name once.
    pub fn path_entries(
        &self, path: Option<&Path>, dir: &str, relative: bool, typed: &str,
    ) -> Vec<DirEntry> {
        let roots: Vec<&Root> = path.map_or_else(Vec::new, |path| self.roots_reaching(path));
        if roots.is_empty() {
            return path_entries(&self.disk, None, dir, relative, typed);
        }
        let mut entries: Vec<DirEntry> = Vec::new();
        for root in roots {
            extend_unique(
                &mut entries,
                path_entries(&self.disk, Some(root), dir, relative, typed),
            );
        }
        entries
    }

    /// The editor's location of `range` in the file at canonical path `path`.
    pub fn locate(
        &self, path: &Path, range: std::ops::Range<usize>, encoding: Encoding,
    ) -> Option<Location> {
        let uri = self.uri_of(path)?;
        let text = self.cache.get(path)?.syntax().to_string();
        Some(Location::new(uri, Positions::new(&text, encoding).range(range)))
    }

    /// The URI of the file at canonical path `path`, under the path the editor knows its scope
    /// directory by: a linked workspace folder's, not its target's.
    pub fn uri_of(&self, path: &Path) -> Option<Uri> {
        for (canonical, editor) in &self.aliases {
            if let Ok(rest) = path.strip_prefix(canonical) {
                return path_to_uri(&editor.join(rest));
            }
        }
        path_to_uri(path)
    }

    /// The canonical path of the open document `uri`.
    pub fn path_of(&self, uri: &Uri) -> Option<&Path> { self.paths.get(uri).map(PathBuf::as_path) }

    /// Every file a root reaches that isn't open, with its tree.
    pub fn closed_files(&self) -> Vec<(&Path, &Parse)> {
        let open: HashSet<&PathBuf> = self.paths.values().collect();
        self.model
            .reachable()
            .into_iter()
            .filter(|p| !open.contains(&p.to_path_buf()))
            .filter_map(|p| Some((p, self.cache.get(p)?)))
            .collect()
    }

    /// Directories holding watched paths that have no watcher yet. Watching a directory's
    /// children covers a file in it changing, appearing or going.
    pub fn new_watch_dirs(&mut self) -> Vec<PathBuf> {
        let dirs: BTreeSet<PathBuf> = self
            .model
            .watched()
            .into_iter()
            .filter_map(|p| {
                if self.disk.kind(p) == Some(nginx_conf_lang::workspace::fs::Kind::Dir) {
                    Some(p.to_path_buf())
                } else {
                    p.parent().map(Path::to_path_buf)
                }
            })
            .collect();
        dirs.into_iter()
            .filter(|d| self.watched.insert(d.clone()))
            .collect()
    }
}

/// The resolved configurations a file is part of: borrowed from the last rebuild, or built for a
/// file no root reaches.
pub enum Configurations<'a> {
    Roots(Vec<&'a (ConfigTree, Symbols)>),
    Alone(Box<(ConfigTree, Symbols)>),
}

impl Configurations<'_> {
    pub fn iter(&self) -> impl Iterator<Item = (&ConfigTree, &Symbols)> {
        let (roots, alone) = match self {
            Self::Roots(roots) => (roots.as_slice(), None),
            Self::Alone(both) => (&[][..], Some(&**both)),
        };
        roots
            .iter()
            .copied()
            .chain(alone)
            .map(|(tree, symbols)| (tree, symbols))
    }
}
