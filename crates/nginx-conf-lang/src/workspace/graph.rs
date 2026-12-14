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
use crate::analysis::args::unquote;
use crate::analysis::context::{Place, Step, name, step};
use crate::code::Code;
use crate::db::{Context, ContextSet, Database};
use crate::syntax::Parse;
use crate::syntax::ast::{self, AstNode};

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
    /// No path mapping covers the absolute path, but its end exists under the root's directory,
    /// so `deployed` is taken to be that directory for the rest of the root
    /// (`mapping-assumed`, A121). Only the `include` the mapping was guessed from gets it.
    Assumed {
        deployed: PathBuf,
        local:    PathBuf,
    },
}

/// What a configuration the server can't see whole goes without (A106), for the messages of the
/// problems that make it so.
const NOT_CHECKED: &str = "until it is found, `unknown-variable` and `unknown-named-location` \
                           are not checked in this root";

impl ProblemKind {
    /// The diagnostic code (`language-server.md`, "Diagnostics catalogue").
    #[must_use]
    pub const fn code(&self) -> Code {
        match self {
            Self::NotFound(_) | Self::Directory(_) | Self::Unreadable { .. } => {
                Code::IncludeNotFound
            }
            Self::Cycle(_) => Code::IncludeCycle,
            Self::Unmapped(_) => Code::RootUnmapped,
            Self::Assumed { .. } => Code::MappingAssumed,
        }
    }

    /// The message shown for it.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NotFound(path) => format!("{} doesn't exist; {NOT_CHECKED}", path.display()),
            Self::Cycle(path) => {
                format!("{} is already being included here: an include cycle", path.display())
            }
            Self::Directory(path) => {
                format!("{} is a directory, not a file; {NOT_CHECKED}", path.display())
            }
            Self::Unreadable { path, error } => {
                format!("{} can't be read: {error}; {NOT_CHECKED}", path.display())
            }
            Self::Unmapped(path) => {
                format!(
                    "{} doesn't exist here: the configuration may be meant for another machine. \
                     Set `pathMappings` to map its directory into the workspace; {NOT_CHECKED}",
                    path.display()
                )
            }
            Self::Assumed { deployed, local } => {
                format!(
                    "assumed {} is {} here, since what this includes is there. Set \
                     `pathMappings` if it isn't",
                    deployed.display(),
                    local.display()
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
    /// The path mapping guessed for the root's absolute includes no set mapping covers, `deployed
    /// → local` (A121).
    pub assumed:  Option<(PathBuf, PathBuf)>,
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
                assumed:  None,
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
    seen_problems:     HashSet<(PathBuf, Range<usize>, Code)>,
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
        let key = (file.to_path_buf(), range.clone(), kind.code());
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
            let name = name(&directive).unwrap_or_default();
            match step(self.db, &directive, &name, place) {
                Step::Include => self.include(file, &directive, place),
                Step::Block(block, inner) => self.level(file, block.directives(), inner),
                Step::Leaf => {}
            }
        }
    }

    fn include(&mut self, file: &Path, directive: &ast::Directive, place: Place) {
        let range = directive.syntax().text_range();
        let range = usize::from(range.start())..usize::from(range.end());
        let mut args = directive.args();
        let (Some(arg), None) = (args.next(), args.next()) else {
            return;
        };
        let written = unquote(&arg);
        if written.is_empty() {
            return;
        }
        let absolute = Path::new(&written).is_absolute();
        let (mut path, mut mapped) = self.root.mappings.apply(Path::new(&written));
        if absolute && !mapped {
            if self.graph.assumed.is_none()
                && let Some((deployed, local)) = self.guess(Path::new(&written))
            {
                let kind = ProblemKind::Assumed {
                    deployed: deployed.clone(),
                    local:    local.clone(),
                };
                self.problem(file, range.clone(), kind);
                self.graph.assumed = Some((deployed, local));
            }
            if let Some((deployed, local)) = &self.graph.assumed
                && let Ok(rest) = Path::new(&written).strip_prefix(deployed)
            {
                path = local.join(rest);
                mapped = true;
            }
        }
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

    /// A mapping for the absolute path `written`, which no set mapping covers, from the root's
    /// layout (A121): the longest end of `written` that exists under the root's directory, the
    /// rest of it being the deployed directory. For a glob the end's directories before the first
    /// wildcard must exist, and there must be one, so `/etc/nginx/*.conf` guesses nothing: it
    /// would take in every file beside the root, the root itself too.
    fn guess(&self, written: &Path) -> Option<(PathBuf, PathBuf)> {
        let parts: Vec<&std::ffi::OsStr> = written
            .components()
            .filter_map(|c| {
                match c {
                    std::path::Component::Normal(part) => Some(part),
                    _ => None,
                }
            })
            .collect();
        if !self.prefix.is_absolute() {
            return None;
        }
        (1..parts.len()).find_map(|skip| {
            let (deployed, end) = parts.split_at(skip);
            let fixed: PathBuf = end
                .iter()
                .take_while(|p| !glob::is_glob(&p.to_string_lossy()))
                .collect();
            let exists = if fixed.components().count() == end.len() {
                self.fs.kind(&self.prefix.join(&fixed)).is_some()
            } else {
                !fixed.as_os_str().is_empty()
                    && self.fs.kind(&self.prefix.join(&fixed)) == Some(Kind::Dir)
            };
            exists.then(|| {
                let deployed: PathBuf = std::iter::once(std::ffi::OsStr::new("/"))
                    .chain(deployed.iter().copied())
                    .collect();
                (deployed, self.prefix.clone())
            })
        })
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
