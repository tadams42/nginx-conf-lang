//! The include graph of one root (`workspace-model.md`, "Include graph").
//!
//! Built by walking the root's directives depth first. Each `include` resolves against the root's
//! directory, the prefix, after the root's path mappings. The file it names is walked with the
//! include site's [`Place`] as its top level, so a file included in `server` holds `server`'s
//! directives and one included in `map` holds map entries. A file included from several places is
//! walked once per place.

use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::fs::{FileSystem, Kind};
use super::{Root, glob};
use crate::analysis::context::{Place, body_place, name};
use crate::db::{Context, ContextSet, Database};
use crate::syntax::ast::{self, AstNode};
use crate::syntax::{Parse, SyntaxKind};

/// Where an `include` is and what it means: the file it is in, the range of the directive, and
/// the place it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// The including file, by its canonical path.
    pub file:  PathBuf,
    /// The `include` directive.
    pub range: Range<usize>,
    /// What may appear where it is, and so at the top level of the file it includes.
    pub place: Place,
}

/// An `include` followed to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub site:   Site,
    /// The included file, by its canonical path.
    pub target: PathBuf,
}

/// Something the graph itself finds wrong, at an `include` (or at the root's start for a root
/// that can't be read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The file it is in, by its canonical path.
    pub file:  PathBuf,
    /// The `include` directive.
    pub range: Range<usize>,
    pub kind:  ProblemKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProblemKind {
    /// A plain path names nothing (`include-not-found`).
    NotFound(PathBuf),
    /// The file is already being included further up (`include-cycle`): its path. The edge is not
    /// followed.
    Cycle(PathBuf),
    /// The path names a directory, which nginx can't read as a file.
    Directory(PathBuf),
    /// The file exists but can't be read, or isn't UTF-8.
    Unreadable { path: PathBuf, error: String },
    /// An absolute path no path mapping covers resolves to nothing (`root-unmapped`). Only the
    /// first such `include` of a root gets it, and none of them gets [`Self::NotFound`]: the
    /// configuration is meant for another machine, and one hint about `pathMappings` says so.
    Unmapped(PathBuf),
}

impl ProblemKind {
    /// The diagnostic code (`language-server.md`, "Diagnostics catalogue").
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) | Self::Directory(_) | Self::Unreadable { .. } => "include-not-found",
            Self::Cycle(_) => "include-cycle",
            Self::Unmapped(_) => "root-unmapped",
        }
    }

    /// The message shown for it.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NotFound(path) => format!("{} doesn't exist", path.display()),
            Self::Cycle(path) => {
                format!("{} is already being included here: an include cycle", path.display())
            }
            Self::Directory(path) => format!("{} is a directory, not a file", path.display()),
            Self::Unreadable { path, error } => {
                format!("{} can't be read: {error}", path.display())
            }
            Self::Unmapped(path) => {
                format!(
                    "{} doesn't exist here: the configuration may be meant for another machine. \
                     Set `pathMappings` to map its directory into the workspace",
                    path.display()
                )
            }
        }
    }
}

/// The parsed files the graph is built from, by canonical path; `Err` for one that can't be read.
pub trait Sources {
    /// The tree of the file at canonical path `path`, reading it if need be.
    ///
    /// # Errors
    ///
    /// Why it can't be read.
    fn parse(&mut self, path: &Path) -> Result<Parse, String>;
}

/// The include graph of one root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludeGraph {
    pub root:     Root,
    /// Every file the root reaches, itself included, by canonical path.
    pub files:    BTreeSet<PathBuf>,
    /// Every `include` followed, once per place its file was walked in.
    pub edges:    Vec<Edge>,
    pub problems: Vec<Problem>,
    /// Paths whose appearing would change the graph: missing include targets and the directories
    /// globs listed.
    pub watch:    BTreeSet<PathBuf>,
}

impl IncludeGraph {
    /// Walks `root`'s includes.
    pub fn build(
        root: &Root, fs: &dyn FileSystem, sources: &mut dyn Sources, db: &Database,
    ) -> Self {
        let mut walk = Walk {
            fs,
            sources,
            db,
            prefix: root.path.parent().map_or_default(Path::to_path_buf),
            root: root.clone(),
            graph: Self {
                root:     root.clone(),
                files:    BTreeSet::new(),
                edges:    Vec::new(),
                problems: Vec::new(),
                watch:    BTreeSet::new(),
            },
            stack: Vec::new(),
            walked: HashSet::new(),
            unmapped_reported: false,
            seen_problems: HashSet::new(),
        };
        let main = Place::Directives(ContextSet::EMPTY.with(Context::Main));
        let file = fs.canonicalize(&root.path);
        match walk.sources.parse(&file) {
            Ok(_) => walk.file(&file, main),
            Err(error) => {
                walk.problem(
                    &file,
                    0..0,
                    ProblemKind::Unreadable {
                        path: root.path.clone(),
                        error,
                    },
                );
            }
        }
        walk.graph
    }

    /// The places `file` is included in, with their sites.
    pub fn sites_of<'a>(&'a self, file: &'a Path) -> impl Iterator<Item = &'a Site> + 'a {
        self.edges
            .iter()
            .filter(move |e| e.target == file)
            .map(|e| &e.site)
    }
}

struct Walk<'a> {
    fs:                &'a dyn FileSystem,
    sources:           &'a mut dyn Sources,
    db:                &'a Database,
    prefix:            PathBuf,
    root:              Root,
    graph:             IncludeGraph,
    /// The files being walked, outermost first.
    stack:             Vec<PathBuf>,
    /// The (file, place) pairs walked already.
    walked:            HashSet<(PathBuf, PlaceKey)>,
    unmapped_reported: bool,
    seen_problems:     HashSet<(PathBuf, Range<usize>, String)>,
}

/// [`Place`] as a hash key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PlaceKey {
    Directives(ContextSet),
    Table(crate::db::TableKind),
    Raw,
}

impl From<Place> for PlaceKey {
    fn from(place: Place) -> Self {
        match place {
            Place::Directives(set) => Self::Directives(set),
            Place::Table(kind) => Self::Table(kind),
            Place::Raw => Self::Raw,
        }
    }
}

impl Walk<'_> {
    fn problem(&mut self, file: &Path, range: Range<usize>, kind: ProblemKind) {
        let key = (file.to_path_buf(), range.clone(), kind.code().to_owned());
        if self.seen_problems.insert(key) {
            self.graph.problems.push(Problem {
                file: file.to_path_buf(),
                range,
                kind,
            });
        }
    }

    /// Walks `file` (canonical, readable) with its top level in `place`.
    fn file(&mut self, file: &Path, place: Place) {
        self.graph.files.insert(file.to_path_buf());
        if !self.walked.insert((file.to_path_buf(), place.into())) {
            return;
        }
        let Ok(parse) = self.sources.parse(file) else {
            return;
        };
        self.stack.push(file.to_path_buf());
        self.level(file, parse.tree().directives(), place);
        self.stack.pop();
    }

    fn level(
        &mut self, file: &Path, directives: impl Iterator<Item = ast::Directive>, place: Place,
    ) {
        for directive in directives {
            if name(&directive).as_deref() == Some("include") && !matches!(place, Place::Raw) {
                self.include(file, &directive, place);
                continue;
            }
            let (Some(block), Place::Directives(contexts)) = (directive.block(), place) else {
                continue;
            };
            let inner = body_place(self.db, &directive, contexts);
            self.level(file, block.directives(), inner);
        }
    }

    fn include(&mut self, file: &Path, directive: &ast::Directive, place: Place) {
        let range = directive.syntax().text_range();
        let range = usize::from(range.start())..usize::from(range.end());
        let mut args = directive.args();
        let (Some(arg), None) = (args.next(), args.next()) else {
            return;
        };
        let written = word(&arg);
        if written.is_empty() {
            return;
        }
        let (path, mapped) = self.root.mappings.apply(Path::new(&written));
        let absolute = Path::new(&written).is_absolute();
        let path = self.prefix.join(path);
        let site = Site {
            file: file.to_path_buf(),
            range: range.clone(),
            place,
        };
        if glob::is_glob(&written) {
            let expansion = glob::expand(self.fs, &path);
            self.graph.watch.extend(expansion.listed);
            if expansion.matches.is_empty() && absolute && !mapped {
                self.unmapped(file, range, path);
                return;
            }
            for target in expansion.matches {
                self.follow(&site, &target);
            }
            return;
        }
        match self.fs.kind(&path) {
            None => {
                self.graph.watch.insert(path.clone());
                if absolute && !mapped {
                    self.unmapped(file, range, path);
                } else {
                    self.problem(file, range, ProblemKind::NotFound(path));
                }
            }
            Some(_) => self.follow(&site, &path),
        }
    }

    fn unmapped(&mut self, file: &Path, range: Range<usize>, path: PathBuf) {
        if !self.unmapped_reported {
            self.unmapped_reported = true;
            self.problem(file, range, ProblemKind::Unmapped(path));
        }
    }

    fn follow(&mut self, site: &Site, path: &Path) {
        let range = site.range.clone();
        if self.fs.kind(path) == Some(Kind::Dir) {
            self.problem(&site.file, range, ProblemKind::Directory(path.to_path_buf()));
            return;
        }
        let target = self.fs.canonicalize(path);
        if self.stack.contains(&target) {
            self.problem(&site.file, range, ProblemKind::Cycle(path.to_path_buf()));
            return;
        }
        if let Err(error) = self.sources.parse(&target) {
            self.problem(
                &site.file,
                range,
                ProblemKind::Unreadable {
                    path: path.to_path_buf(),
                    error,
                },
            );
            return;
        }
        let edge = Edge {
            site:   site.clone(),
            target: target.clone(),
        };
        if !self.graph.edges.contains(&edge) {
            self.graph.edges.push(edge);
        }
        self.file(&target, site.place);
    }
}

/// The value of an argument as nginx reads it: without its quotes, with `\"`, `\'` and `\\`
/// unescaped.
fn word(arg: &ast::Arg) -> String {
    let token = arg.token();
    let text = token.text();
    let inner = match token.kind() {
        SyntaxKind::QuotedString if text.len() >= 2 => text.get(1..text.len() - 1).unwrap_or(text),
        _ => text,
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(escaped @ ('"' | '\'' | '\\')) => out.push(escaped),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
