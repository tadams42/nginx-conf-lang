//! The workspace model (`workspace-model.md`): which files are roots, what each root includes,
//! and so which context each file's top level is in.
//!
//! Everything reads the disk through [`fs::FileSystem`], so tests run on in-memory trees
//! ([`fs::MemoryFs`]). [`Workspace::build`] finds the roots in the documented order (the `roots`
//! setting, the scan of each workspace folder, the walk up from files no root reaches), builds an
//! [`IncludeGraph`] for each, and [`Workspace::file_context`] answers where a file is included,
//! falling back to the orphan rules: the pragma, a template's suffix, inference.

pub mod fs;
pub mod glob;
pub mod graph;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use self::fs::{FileSystem, Kind, ROOT_NAME, normalize};
pub use self::graph::{Edge, IncludeGraph, Problem, ProblemKind, Site, Sources};
use crate::analysis::context::{self, Place};
use crate::db::{ContextSet, Database};
use crate::settings::Settings;
use crate::syntax::Parse;

/// The `pathMappings` of a root: deployed prefixes and the local directories they map to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathMappings(Vec<(PathBuf, PathBuf)>);

impl PathMappings {
    /// From `deployed → local` pairs. Both should be absolute; others are dropped.
    #[must_use]
    pub fn new(pairs: impl IntoIterator<Item = (PathBuf, PathBuf)>) -> Self {
        let mut pairs: Vec<(PathBuf, PathBuf)> = pairs
            .into_iter()
            .filter(|(deployed, local)| deployed.is_absolute() && local.is_absolute())
            .map(|(deployed, local)| (normalize(&deployed), normalize(&local)))
            .collect();
        // The longest prefix wins.
        pairs.sort_by_key(|(deployed, _)| std::cmp::Reverse(deployed.components().count()));
        Self(pairs)
    }

    /// `path` with the longest deployed prefix that covers it, whole components only, replaced by
    /// its local directory, and whether one did.
    #[must_use]
    pub fn apply(&self, path: &Path) -> (PathBuf, bool) {
        for (deployed, local) in &self.0 {
            if let Ok(rest) = path.strip_prefix(deployed) {
                return (local.join(rest), true);
            }
        }
        (path.to_path_buf(), false)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool { self.0.is_empty() }
}

/// An entry of a directory, for completing a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub dir:  bool,
}

/// The entries of the directory `dir` names, for a path argument being typed: `dir` is what was
/// typed up to its last `/`. An absolute `dir` is a deployed path, which `root`'s mappings take to
/// the local disk. A relative one is listed only when `relative` is set (`include`), against the
/// root's directory, the prefix nginx resolves `include` against. Names starting with `.` are left
/// out unless `typed`, the start of the name, starts with one.
#[must_use]
pub fn path_entries(
    fs: &dyn FileSystem, root: Option<&Root>, dir: &str, relative: bool, typed: &str,
) -> Vec<DirEntry> {
    let deployed = Path::new(if dir.is_empty() { "." } else { dir });
    let local = if deployed.is_absolute() {
        root.map_or_else(|| deployed.to_path_buf(), |r| r.mappings.apply(deployed).0)
    } else {
        match root.and_then(|r| r.path.parent()) {
            Some(prefix) if relative => normalize(&prefix.join(deployed)),
            _ => return Vec::new(),
        }
    };
    let Ok(mut names) = fs.list(&local) else {
        return Vec::new();
    };
    names.sort();
    names
        .into_iter()
        .filter(|name| !name.starts_with('.') || typed.starts_with('.'))
        .map(|name| {
            let dir = fs.kind(&local.join(&name)) == Some(Kind::Dir);
            DirEntry { name, dir }
        })
        .collect()
}

/// How a root was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// Listed in the `roots` setting.
    Setting,
    /// An `nginx.conf` in a workspace folder.
    Scan,
    /// An `nginx.conf` found walking up from a file no other root reaches.
    WalkUp,
    /// A file named to `nginx-conf check` that no other root reaches and whose own top level is
    /// `main` (A122).
    Given,
}

/// A main configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// The path nginx would be started with. Its directory is the prefix.
    pub path:     PathBuf,
    pub origin:   Origin,
    pub mappings: PathMappings,
}

/// What kind of directory a [`Scope`] is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScopeKind {
    /// A workspace folder (or the current directory of `nginx-conf check`): scanned for roots,
    /// and the walk up from a file in it stops at its top.
    Folder,
    /// The directory of a settings file inside a folder (A133): it owns its subtree, which the
    /// folder's scan leaves to it. Scanned, and the walk up stops at its top, as for a folder.
    Nested,
    /// The directory of the settings file covering files outside every folder (D64): not
    /// scanned, and the walk up from a file in it runs to the file system root.
    #[default]
    Outside,
}

/// A directory whose settings say where roots are: a workspace folder, the directory of a
/// settings file inside one, or that of the settings file covering files outside every folder.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub dir:      PathBuf,
    /// The `roots` setting. When set, nothing is discovered for files in the scope.
    pub roots:    Option<Vec<PathBuf>>,
    pub mappings: PathMappings,
    pub kind:     ScopeKind,
    /// The settings in effect in the scope, which `roots` and `mappings` were taken from.
    pub settings: Settings,
}

impl Scope {
    /// The scope of `dir` under its `settings`: relative `roots` and `pathMappings` values
    /// resolve against `dir`, and a leading `${workspaceFolder}` is `dir` too.
    /// (the settings file already resolved its own against its directory.)
    #[must_use]
    pub fn new(dir: &Path, kind: ScopeKind, settings: &Settings) -> Self {
        let resolve = |path: &str| {
            let path = path.strip_prefix("${workspaceFolder}").map_or_else(
                || PathBuf::from(path),
                |rest| dir.join(rest.trim_start_matches(['/', '\\'])),
            );
            dir.join(path)
        };
        Self {
            dir: dir.to_path_buf(),
            roots: settings
                .roots
                .as_ref()
                .filter(|r| !r.is_empty())
                .map(|r| r.iter().map(|p| resolve(p)).collect()),
            mappings: PathMappings::new(
                settings
                    .path_mappings
                    .iter()
                    .flatten()
                    .map(|(deployed, local)| (PathBuf::from(deployed), resolve(local))),
            ),
            kind,
            settings: settings.clone(),
        }
    }

    /// Whether the scope is scanned for roots and bounds the walk up.
    const fn bounded(&self) -> bool { !matches!(self.kind, ScopeKind::Outside) }
}

/// Where a file's top-level context came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextSource {
    /// The file is a root: `main`.
    Root,
    /// Its include sites.
    Include,
    /// A `# nginx-conf: context=...` pragma.
    Pragma,
    /// A Docker template's suffix.
    Template,
    /// Inferred from its contents.
    Inferred,
    /// Its contents don't look like nginx configuration (A125): it gets no diagnostics and isn't
    /// formatted. Its top level is any context.
    Foreign,
    /// Nothing tells: any context.
    Unknown,
}

/// What a file's top level is, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContext {
    /// What may appear at the top level: the union of the include sites' places.
    pub top:    Place,
    pub source: ContextSource,
    /// The roots reaching the file.
    pub roots:  Vec<PathBuf>,
    /// The include sites, each with the root it was reached from.
    pub sites:  Vec<(PathBuf, Site)>,
}

/// The parsed files: the editor's text of open documents, the disk's of the rest, cached.
#[derive(Debug, Default)]
pub struct Cache {
    open: HashMap<PathBuf, Parse>,
    disk: HashMap<PathBuf, Result<Parse, String>>,
}

impl Cache {
    /// Uses the editor's text for the file at canonical path `path`.
    pub fn open(&mut self, path: PathBuf, parse: Parse) { self.open.insert(path, parse); }

    /// Goes back to the disk's text for `path`.
    pub fn close(&mut self, path: &Path) { self.open.remove(path); }

    /// Reads `path` from disk again when it is next needed.
    pub fn forget(&mut self, path: &Path) { self.disk.remove(path); }

    /// Reads every file from disk again when it is next needed.
    pub fn forget_all(&mut self) { self.disk.clear(); }

    /// The tree of `path` as last read, if it was.
    #[must_use]
    pub fn get(&self, path: &Path) -> Option<&Parse> {
        self.open
            .get(path)
            .or_else(|| self.disk.get(path).and_then(|r| r.as_ref().ok()))
    }

    /// The cache as [`Sources`], reading missing files from `fs`.
    pub fn sources<'a>(&'a mut self, fs: &'a dyn FileSystem) -> impl Sources + 'a {
        CacheSources { cache: self, fs }
    }
}

struct CacheSources<'a> {
    cache: &'a mut Cache,
    fs:    &'a dyn FileSystem,
}

impl Sources for CacheSources<'_> {
    fn parse(&mut self, path: &Path) -> Result<Parse, String> {
        if let Some(parse) = self.cache.open.get(path) {
            return Ok(parse.clone());
        }
        let fs = self.fs;
        self.cache
            .disk
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                fs.read(path)
                    .map(|text| crate::syntax::parse(&text))
                    .map_err(|e| e.to_string())
            })
            .clone()
    }
}

/// The roots and their include graphs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Workspace {
    graphs:        Vec<IncludeGraph>,
    /// Roots from the `roots` setting that name no file.
    missing_roots: Vec<PathBuf>,
    /// Roots from the `roots` setting that are in a scope nested in the one listing them.
    ignored_roots: Vec<PathBuf>,
}

impl Workspace {
    /// Finds the roots and builds their graphs. `open` are the canonical paths of the open files:
    /// a walk up starts from each one no root reaches.
    pub fn build(
        fs: &dyn FileSystem, sources: &mut dyn Sources, db: &Database, scopes: &[Scope],
        open: &[PathBuf],
    ) -> Self {
        let scopes: Vec<Scope> = scopes
            .iter()
            .map(|s| {
                Scope {
                    dir: fs.canonicalize(&s.dir),
                    ..s.clone()
                }
            })
            .collect();
        let mut workspace = Self::default();
        let mut roots: BTreeMap<PathBuf, Root> = BTreeMap::new();
        let add = |roots: &mut BTreeMap<PathBuf, Root>, root: Root| {
            roots.entry(fs.canonicalize(&root.path)).or_insert(root);
        };
        for scope in &scopes {
            match &scope.roots {
                Some(listed) => {
                    for path in listed {
                        let path = normalize(&scope.dir.join(path));
                        // A file in a nested scope is that scope's: its mappings, not these (A133).
                        if innermost(&scopes, &path).is_some_and(|owner| {
                            owner.dir != scope.dir && owner.dir.starts_with(&scope.dir)
                        }) {
                            workspace.ignored_roots.push(path);
                        } else if fs.kind(&path) == Some(Kind::File) {
                            add(
                                &mut roots,
                                Root {
                                    path,
                                    origin: Origin::Setting,
                                    mappings: scope.mappings.clone(),
                                },
                            );
                        } else {
                            workspace.missing_roots.push(path);
                        }
                    }
                }
                None if scope.bounded() => {
                    // The scan doesn't enter a nested scope: what it finds there is that scope's.
                    let mut found: Vec<PathBuf> = fs
                        .scan(&scope.dir)
                        .into_iter()
                        .filter(|path| innermost(&scopes, path).is_some_and(|s| s.dir == scope.dir))
                        .collect();
                    found.sort();
                    for path in found {
                        add(
                            &mut roots,
                            Root {
                                path,
                                origin: Origin::Scan,
                                mappings: scope.mappings.clone(),
                            },
                        );
                    }
                }
                None => {}
            }
        }
        for root in roots.into_values() {
            workspace
                .graphs
                .push(IncludeGraph::build(&root, fs, sources, db));
        }
        for file in open {
            if workspace.graphs.iter().any(|g| g.files.contains(file)) {
                continue;
            }
            let scope = innermost(&scopes, file);
            if scope.is_some_and(|s| s.roots.is_some()) {
                continue;
            }
            let stop = scope.filter(|s| s.bounded()).map(|s| s.dir.as_path());
            let Some(path) = walk_up(fs, file, stop) else {
                continue;
            };
            let canonical = fs.canonicalize(&path);
            if workspace
                .graphs
                .iter()
                .any(|g| fs.canonicalize(&g.root.path) == canonical)
            {
                continue;
            }
            let root = Root {
                mappings: innermost(&scopes, &canonical).map_or_default(|s| s.mappings.clone()),
                path,
                origin: Origin::WalkUp,
            };
            workspace
                .graphs
                .push(IncludeGraph::build(&root, fs, sources, db));
        }
        workspace
    }

    /// Adds `root`, unless it is one already, and builds its graph.
    pub fn add_root(
        &mut self, root: &Root, fs: &dyn FileSystem, sources: &mut dyn Sources, db: &Database,
    ) {
        let canonical = fs.canonicalize(&root.path);
        if self
            .graphs
            .iter()
            .all(|g| fs.canonicalize(&g.root.path) != canonical)
        {
            self.graphs.push(IncludeGraph::build(root, fs, sources, db));
        }
    }

    #[must_use]
    pub fn graphs(&self) -> &[IncludeGraph] { &self.graphs }

    /// Roots the `roots` setting lists that name no file.
    #[must_use]
    pub fn missing_roots(&self) -> &[PathBuf] { &self.missing_roots }

    /// Roots the `roots` setting lists that are ignored, being in a scope nested in the one
    /// listing them (A133).
    #[must_use]
    pub fn ignored_roots(&self) -> &[PathBuf] { &self.ignored_roots }

    /// Every file some root reaches.
    #[must_use]
    pub fn reachable(&self) -> BTreeSet<&Path> {
        self.graphs
            .iter()
            .flat_map(|g| g.files.iter().map(PathBuf::as_path))
            .collect()
    }

    /// What the include graphs found in the file at canonical path `path`.
    #[must_use]
    pub fn problems_in(&self, path: &Path) -> Vec<&Problem> {
        self.graphs
            .iter()
            .flat_map(|g| &g.problems)
            .filter(|p| p.file == path)
            .collect()
    }

    /// Paths whose change on disk can change the graphs: every file reached, every missing
    /// include target, every directory a glob listed.
    #[must_use]
    pub fn watched(&self) -> BTreeSet<&Path> {
        self.graphs
            .iter()
            .flat_map(|g| g.files.iter().chain(&g.watch).map(PathBuf::as_path))
            .collect()
    }

    /// The top level of the file at canonical path `path`, whose tree is `parse`: from where the
    /// roots include it, else from its pragma, its name or its contents, which may also show that
    /// it isn't nginx configuration at all (A125).
    #[must_use]
    pub fn file_context(&self, db: &Database, path: &Path, parse: &Parse) -> FileContext {
        let roots: Vec<PathBuf> = self
            .graphs
            .iter()
            .filter(|g| g.files.contains(path))
            .map(|g| g.root.path.clone())
            .collect();
        let sites: Vec<(PathBuf, Site)> = self
            .graphs
            .iter()
            .flat_map(|g| g.sites_of(path).map(|s| (g.root.path.clone(), s.clone())))
            .collect();
        let context = |top, source| {
            FileContext {
                top,
                source,
                roots: roots.clone(),
                sites: sites.clone(),
            }
        };
        if self
            .graphs
            .iter()
            .any(|g| g.files.contains(path) && g.sites_of(path).next().is_none())
        {
            let main = ContextSet::EMPTY.with(crate::db::Context::Main);
            let top = sites
                .iter()
                .fold(Place::Directives(main), |top, (_, s)| union(top, s.place));
            return context(top, ContextSource::Root);
        }
        if let Some(top) = sites.iter().map(|(_, s)| s.place).reduce(union) {
            return context(top, ContextSource::Include);
        }
        let file = parse.tree();
        if let Some((_, Ok(set))) = context::pragma(&file) {
            return context(Place::Directives(set), ContextSource::Pragma);
        }
        if let Some(template) = context::template(path) {
            let set = ContextSet::EMPTY.with(template);
            return context(Place::Directives(set), ContextSource::Template);
        }
        if context::foreign(&file) {
            return context(Place::Directives(ContextSet::ANY), ContextSource::Foreign);
        }
        let set = context::infer(db, &file);
        let source = if set.is_any() {
            ContextSource::Unknown
        } else {
            ContextSource::Inferred
        };
        context(Place::Directives(set), source)
    }
}

/// Two places a file is included in, as one: their contexts together, or the table if one is.
fn union(a: Place, b: Place) -> Place {
    match (a, b) {
        (Place::Directives(a), Place::Directives(b)) => Place::Directives(a.union(b)),
        (table @ Place::Table(_), _) | (_, table @ Place::Table(_)) => table,
        (Place::Raw, other) | (other, Place::Raw) => other,
    }
}

/// The names the editor treats as nginx configuration: the `filenames` of the VS Code
/// extension's `package.json`.
const EDITOR_NAMES: [&str; 7] = [
    ROOT_NAME,
    "mime.types",
    "fastcgi_params",
    "fastcgi.conf",
    "scgi_params",
    "uwsgi_params",
    "proxy_params",
];

/// Whether the editor treats the file at `path` as nginx configuration: the `filenames` and
/// `filenamePatterns` of the VS Code extension's `package.json`, which this must follow.
/// `nginx-conf check` lists the files it claims that no root reaches, as not checked.
#[must_use]
pub fn editor_claims(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let dirs: Vec<&str> = path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    let parent = dirs.last().copied().unwrap_or_default();
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    let under_nginx = dirs.contains(&"nginx");
    EDITOR_NAMES.contains(&name)
        || matches!(extension, Some("nginx" | "nginxconf"))
        || matches!(parent, "sites-available" | "sites-enabled")
        || (extension == Some("conf") && (matches!(parent, "conf.d" | "snippets") || under_nginx))
        || (extension == Some("template") && under_nginx)
}

/// The innermost scope holding `path`: the one whose settings a file at `path` takes.
#[must_use]
pub fn innermost<'a>(scopes: &'a [Scope], path: &Path) -> Option<&'a Scope> {
    scopes
        .iter()
        .filter(|s| path.starts_with(&s.dir))
        .max_by_key(|s| s.dir.components().count())
}

/// The nearest `nginx.conf` in the directory of `file` or above it, up to `stop` (inclusive) or
/// the file system root.
#[must_use]
pub fn walk_up(fs: &dyn FileSystem, file: &Path, stop: Option<&Path>) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(current) = dir {
        let candidate = current.join(ROOT_NAME);
        if fs.kind(&candidate) == Some(Kind::File) {
            return Some(candidate);
        }
        if stop.is_some_and(|s| s == current) {
            return None;
        }
        dir = current.parent();
    }
    None
}

#[cfg(test)]
mod tests;
