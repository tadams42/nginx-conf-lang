//! The resolved configuration of a root (`workspace-model.md`, "The resolved configuration"): its
//! directives with every `include` replaced by the included files' directives, each node keeping
//! its source file and range.
//!
//! An `include` stays in the tree as a node of its own, whose children are the top-level
//! directives of the files it names, in nginx's order. [`ConfigTree::level`] looks through it, so
//! the directives of a block and of the files included into it are one level, as nginx sees them.
//! A file included in two places appears twice, once under each, each time in the place of its
//! include site.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::analysis::context::{Place, body_place, name};
use crate::db::{Context, ContextSet, Database};
use crate::syntax::Parse;
use crate::syntax::ast::{self, AstNode};
use crate::workspace::{IncludeGraph, Sources};

/// A node of a [`ConfigTree`], by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(u32);

impl NodeId {
    #[expect(clippy::as_conversions, reason = "u32 to usize never truncates here")]
    const fn index(self) -> usize { self.0 as usize }
}

/// A file of a [`ConfigTree`], by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    #[expect(clippy::as_conversions, reason = "u32 to usize never truncates here")]
    const fn index(self) -> usize { self.0 as usize }
}

/// One directive where nginx would see it.
#[derive(Debug, Clone)]
pub struct Node {
    /// The file it is written in.
    pub file:      FileId,
    pub directive: ast::Directive,
    /// Its name without quotes.
    pub name:      String,
    /// What may appear where it is.
    pub place:     Place,
    /// The directive whose block holds it, or the `include` that brought its file in.
    pub parent:    Option<NodeId>,
    /// The directives of its block, or for an `include`, the top level of each file it names.
    pub children:  Vec<NodeId>,
}

impl Node {
    /// The byte range of the directive in its file.
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        let range = self.directive.syntax().text_range();
        usize::from(range.start())..usize::from(range.end())
    }

    /// The byte range of the directive's name, or of the directive if it has none.
    #[must_use]
    pub fn name_range(&self) -> Range<usize> {
        self.directive.name().map_or_else(
            || self.range(),
            |n| {
                let range = n.syntax().text_range();
                usize::from(range.start())..usize::from(range.end())
            },
        )
    }

    /// Whether this is an `include` the tree looks through.
    #[must_use]
    pub fn is_include(&self) -> bool { self.name == "include" && self.place != Place::Raw }
}

/// The resolved configuration of one root, or of one file no root reaches.
#[derive(Debug, Clone, Default)]
pub struct ConfigTree {
    /// The root, by canonical path.
    pub root: PathBuf,
    files:    Vec<PathBuf>,
    nodes:    Vec<Node>,
    top:      Vec<NodeId>,
}

/// More nodes than this and the tree stops growing: includes repeated in many places could
/// otherwise multiply without bound.
const MAX_NODES: usize = 1 << 20;

impl ConfigTree {
    /// The tree of `graph`'s root, following the includes the graph followed.
    pub fn build(graph: &IncludeGraph, sources: &mut dyn Sources, db: &Database) -> Self {
        let mut edges: HashMap<(&Path, Range<usize>, Place), Vec<&Path>> = HashMap::new();
        for edge in &graph.edges {
            edges
                .entry((edge.site.file.as_path(), edge.site.range.clone(), edge.site.place))
                .or_default()
                .push(edge.target.as_path());
        }
        let root = canonical_root(graph).unwrap_or_else(|| graph.root.path.clone());
        let mut builder = Builder {
            tree: Self {
                root: root.clone(),
                ..Self::default()
            },
            db,
            sources,
            edges,
            stack: Vec::new(),
            file_ids: HashMap::new(),
        };
        let main = Place::Directives(ContextSet::EMPTY.with(Context::Main));
        builder.tree.top = builder.file(&root, main, None);
        builder.tree
    }

    /// The tree of a single file whose top level is `top`, without following its includes: a
    /// file no root reaches, so its includes have no prefix to resolve against.
    #[must_use]
    pub fn single(path: &Path, parse: &Parse, top: Place, db: &Database) -> Self {
        let mut tree = Self {
            root: path.to_path_buf(),
            files: vec![path.to_path_buf()],
            ..Self::default()
        };
        let file = FileId(0);
        tree.top = Builder::level_of(&mut tree, db, file, parse.tree().directives(), top, None);
        tree
    }

    /// The top-level directives of the root, `include`s not looked through.
    #[must_use]
    pub fn top(&self) -> &[NodeId] { &self.top }

    /// # Panics
    ///
    /// For an id of another tree.
    #[must_use]
    #[expect(clippy::indexing_slicing, reason = "ids are only made by this tree")]
    pub fn node(&self, id: NodeId) -> &Node { &self.nodes[id.index()] }

    /// The path of a file of the tree.
    ///
    /// # Panics
    ///
    /// For an id of another tree.
    #[must_use]
    #[expect(clippy::indexing_slicing, reason = "ids are only made by this tree")]
    pub fn path(&self, file: FileId) -> &Path { &self.files[file.index()] }

    /// Every node, in the order they were built (depth first, in file order).
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        (0_u32..).map(NodeId).zip(&self.nodes)
    }

    #[must_use]
    pub fn len(&self) -> usize { self.nodes.len() }

    #[must_use]
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }

    /// The directives of one level as nginx sees it: `ids` with every `include` followed by the
    /// level of the files it names, each with the `include` its file came through (`None` for
    /// `ids` themselves, unless `via` is given).
    #[must_use]
    pub fn level(&self, ids: &[NodeId], via: Option<NodeId>) -> Vec<(NodeId, Option<NodeId>)> {
        let mut out = Vec::with_capacity(ids.len());
        self.flatten(ids, via, &mut out);
        out
    }

    fn flatten(
        &self, ids: &[NodeId], via: Option<NodeId>, out: &mut Vec<(NodeId, Option<NodeId>)>,
    ) {
        for id in ids {
            out.push((*id, via));
            let node = self.node(*id);
            if node.is_include() {
                self.flatten(&node.children, Some(*id), out);
            }
        }
    }
}

/// The root's canonical path: the file the graph reaches that no edge leads to, as the root is
/// always being walked when an include names it.
fn canonical_root(graph: &IncludeGraph) -> Option<PathBuf> {
    graph
        .files
        .iter()
        .find(|f| !graph.edges.iter().any(|e| &e.target == *f))
        .cloned()
}

struct Builder<'a, 'g> {
    tree:     ConfigTree,
    db:       &'a Database,
    sources:  &'a mut dyn Sources,
    edges:    HashMap<(&'g Path, Range<usize>, Place), Vec<&'g Path>>,
    /// The files being walked, outermost first: an include of one of them is not followed again.
    stack:    Vec<PathBuf>,
    file_ids: HashMap<PathBuf, FileId>,
}

impl Builder<'_, '_> {
    fn file_id(&mut self, path: &Path) -> FileId {
        if let Some(id) = self.file_ids.get(path) {
            return *id;
        }
        let id = FileId(u32::try_from(self.tree.files.len()).unwrap_or(u32::MAX));
        self.tree.files.push(path.to_path_buf());
        self.file_ids.insert(path.to_path_buf(), id);
        id
    }

    /// The top level of the file at `path` in `place`, its includes followed.
    fn file(&mut self, path: &Path, place: Place, parent: Option<NodeId>) -> Vec<NodeId> {
        if self.stack.iter().any(|p| p == path) {
            return Vec::new();
        }
        let Ok(parse) = self.sources.parse(path) else {
            return Vec::new();
        };
        let file = self.file_id(path);
        self.stack.push(path.to_path_buf());
        let ids = self.level(file, path, parse.tree().directives(), place, parent);
        self.stack.pop();
        ids
    }

    fn level(
        &mut self, file: FileId, path: &Path, directives: impl Iterator<Item = ast::Directive>,
        place: Place, parent: Option<NodeId>,
    ) -> Vec<NodeId> {
        let mut ids = Vec::new();
        for directive in directives {
            let Some(id) = Self::push(&mut self.tree, file, directive, place, parent) else {
                break;
            };
            ids.push(id);
            let node = self.tree.node(id);
            let (include, range, directive) =
                (node.is_include(), node.range(), node.directive.clone());
            let children = if include {
                let key = (path, range, place);
                let targets: Vec<PathBuf> = self
                    .edges
                    .get(&key)
                    .map_or_default(|t| t.iter().map(|p| p.to_path_buf()).collect());
                let mut children = Vec::new();
                for target in targets {
                    children.extend(self.file(&target, place, Some(id)));
                }
                children
            } else {
                match (directive.block(), place) {
                    (Some(block), Place::Directives(contexts)) => {
                        let inner = body_place(self.db, &directive, contexts);
                        self.level(file, path, block.directives(), inner, Some(id))
                    }
                    _ => Vec::new(),
                }
            };
            if let Some(slot) = self.tree.nodes.get_mut(id.index()) {
                slot.children = children;
            }
        }
        ids
    }

    /// The level of a single file, includes not followed.
    fn level_of(
        tree: &mut ConfigTree, db: &Database, file: FileId,
        directives: impl Iterator<Item = ast::Directive>, place: Place, parent: Option<NodeId>,
    ) -> Vec<NodeId> {
        let mut ids = Vec::new();
        for directive in directives {
            let Some(id) = Self::push(tree, file, directive, place, parent) else {
                break;
            };
            ids.push(id);
            let directive = tree.node(id).directive.clone();
            if let (Some(block), Place::Directives(contexts)) = (directive.block(), place) {
                let inner = body_place(db, &directive, contexts);
                let children = Self::level_of(tree, db, file, block.directives(), inner, Some(id));
                if let Some(slot) = tree.nodes.get_mut(id.index()) {
                    slot.children = children;
                }
            }
        }
        ids
    }

    fn push(
        tree: &mut ConfigTree, file: FileId, directive: ast::Directive, place: Place,
        parent: Option<NodeId>,
    ) -> Option<NodeId> {
        if tree.nodes.len() >= MAX_NODES {
            return None;
        }
        let id = NodeId(u32::try_from(tree.nodes.len()).ok()?);
        tree.nodes.push(Node {
            file,
            name: name(&directive).unwrap_or_default(),
            directive,
            place,
            parent,
            children: Vec::new(),
        });
        Some(id)
    }
}
