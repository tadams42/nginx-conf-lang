//! The correctness diagnostics of the resolved configuration (`language-server.md`, "Diagnostics
//! catalogue"): `unknown-directive`, `plus-only`, `wrong-context`, `block-shape`, `arity`,
//! `duplicate` and `invalid-value`, then `unknown-variable` and `unknown-named-location`.
//!
//! Each directive gets at most one of the first seven, in the order `nginx -t` checks it
//! (`ngx_conf_handler`): the name, the context, the block shape, the argument count, then the
//! handler's own checks (duplicate, value). So the diagnostic is the error nginx would stop at.
//! The names it uses are checked after, as nginx checks variables once the whole configuration
//! is read, and only in a [`ConfigTree::complete`] tree (A106).
//!
//! A file included in several places is checked once in each, as it appears in each
//! [`ConfigTree`]. A diagnostic found in only some of them names the include sites it comes from,
//! so `listen` in a file included in `server` and in `http` says where it is wrong.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::symbols::{Key, Resolution, Symbols};
use super::tree::{ConfigTree, FileId, Node, NodeId};
use crate::analysis::args::{unquote, variables};
use crate::analysis::availability::{embedded, enabled};
use crate::analysis::context::{self, Place, template};
use crate::analysis::symbols::{Kind, Protocol, Role};
use crate::code::Code;
use crate::db::{ArgKind, Arity, Context, ContextSet, Database, Directive, Source};
use crate::settings::Settings;
use crate::syntax::ast::{self, AstNode};
use crate::syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use crate::workspace::{ContextSource, FileContext};

/// A diagnostic in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The file, by canonical path.
    pub file:    PathBuf,
    pub range:   Range<usize>,
    /// What it is, and so its default severity.
    pub code:    Code,
    pub message: String,
    /// Other places that explain it: the first of two duplicates, the include sites it is
    /// found under.
    pub related: Vec<Related>,
    /// Ways to mend it, each a quick fix in the editor.
    pub fixes:   Vec<Fix>,
}

/// A quick fix: edits to the file a finding is in, made together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    /// What the editor offers, such as `Change to "gzip"`.
    pub title: String,
    pub edits: Vec<Edit>,
}

/// One replacement of a [`Fix`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text:  String,
}

impl Fix {
    /// A fix that replaces `range` with `text`.
    #[must_use]
    pub fn replace(title: String, range: Range<usize>, text: String) -> Self {
        Self {
            title,
            edits: vec![Edit { range, text }],
        }
    }
}

/// A place in a file that explains a [`Finding`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Related {
    pub file:    PathBuf,
    pub range:   Range<usize>,
    pub message: String,
    /// What to add to the diagnostic's message when the editor can't show related information,
    /// with where it is; `None` when the message says it already.
    pub inline:  Option<String>,
}

/// Where one copy of a file sits in a configuration: as a root, or at the end of a chain of
/// `include`s from the root, outermost first. Two copies brought in by the same `include` are
/// still two sites when they got there through different chains.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Site {
    Root(PathBuf),
    Include(Vec<Hop>),
}

/// One `include` of a [`Site`]'s chain: its file and byte range.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Hop {
    file:  PathBuf,
    start: usize,
    end:   usize,
}

/// How a [`Site`] is named in messages, `nginx.conf:3 → a.conf:2`, and where its `include`s are.
#[derive(Debug, Clone)]
struct Label {
    /// The file and line of each `include`, outermost first; none for a root.
    places:  Vec<(PathBuf, usize)>,
    related: Vec<Related>,
}

impl Label {
    /// The label's text, paths relative to `base`.
    fn text(&self, base: &Path) -> String {
        if self.places.is_empty() {
            return "as the root".to_owned();
        }
        self.places
            .iter()
            .map(|(file, line)| {
                let shown = file.strip_prefix(base).unwrap_or(file);
                format!("{}:{line}", shown.display())
            })
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

/// A finding still gathering sites, with the name it suggests (`did you mean`) and the fix that
/// writes it, kept only while every configuration suggests the same.
#[derive(Debug)]
struct Pending {
    finding:  Finding,
    hint:     Option<Box<Hint>>,
    first_at: Option<Box<(PathBuf, usize)>>,
    sites:    BTreeSet<Site>,
}

/// A suggested name and the fix that writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hint {
    name: String,
    fix:  Fix,
}

/// The deepest directory holding every one of `dirs`.
fn common_dir<'p>(dirs: impl IntoIterator<Item = &'p PathBuf>) -> PathBuf {
    let mut dirs = dirs.into_iter();
    let Some(first) = dirs.next() else {
        return PathBuf::new();
    };
    let mut common = first.clone();
    for dir in dirs {
        while !dir.starts_with(&common) {
            if !common.pop() {
                break;
            }
        }
    }
    common
}

/// The diagnostics of one or more [`ConfigTree`]s, gathered per file.
#[derive(Debug, Default)]
pub struct Checks {
    /// Every site each file appears at.
    instances: HashMap<PathBuf, BTreeSet<Site>>,
    labels:    HashMap<Site, Label>,
    /// Each finding with the sites it was found at.
    found:     BTreeMap<FindingKey, Pending>,
    /// The directories of the roots checked, which labels are shown relative to the common
    /// directory of.
    dirs:      BTreeSet<PathBuf>,
}

impl Checks {
    #[must_use]
    pub fn new() -> Self { Self::default() }

    /// Checks `tree` under `settings` (the settings of its root).
    pub fn add(&mut self, tree: &ConfigTree, db: &Database, settings: &Settings) {
        self.add_with(tree, &Symbols::build(tree, db, settings), db, settings);
    }

    /// Checks `tree`, whose symbol table is `symbols`, under `settings` (the settings of its
    /// root).
    pub fn add_with(
        &mut self, tree: &ConfigTree, symbols: &Symbols, db: &Database, settings: &Settings,
    ) {
        let mut walk = Walk {
            tree,
            db,
            settings,
            checks: self,
            symbols,
            names: None,
            sites: vec![Site::Root(tree.root.clone())],
            includes: HashMap::new(),
            met: HashSet::new(),
        };
        walk.checks
            .dirs
            .insert(tree.root.parent().map_or_default(Path::to_path_buf));
        walk.checks
            .labels
            .entry(Site::Root(tree.root.clone()))
            .or_insert_with(|| {
                Label {
                    places:  Vec::new(),
                    related: Vec::new(),
                }
            });
        walk.level(tree.top(), SiteId(0));
        let Walk {
            met, sites, checks, ..
        } = walk;
        for (file, site) in met {
            if let Some(site) = sites.get(site.0) {
                checks
                    .instances
                    .entry(tree.path(file).to_path_buf())
                    .or_default()
                    .insert(site.clone());
            }
        }
    }

    /// The diagnostics, by file, each list ordered by position.
    #[must_use]
    pub fn finish(self) -> HashMap<PathBuf, Vec<Finding>> {
        let mut out: HashMap<PathBuf, Vec<Finding>> = HashMap::new();
        let base = common_dir(&self.dirs);
        for pending in self.found.into_values() {
            let Pending {
                mut finding,
                hint,
                first_at,
                sites,
            } = pending;
            if let (Some(first), Some(related)) = (first_at, finding.related.first_mut()) {
                let (file, line) = *first;
                let shown = file.strip_prefix(&base).unwrap_or(&file);
                related.inline = Some(format!("the first is at {}:{line}", shown.display()));
            }
            if let Some(hint) = hint {
                finding.message = format!("{}, did you mean \"{}\"?", finding.message, hint.name);
                finding.fixes.insert(0, hint.fix);
            }
            let everywhere = self
                .instances
                .get(&finding.file)
                .is_none_or(|all| sites.is_superset(all));
            if !everywhere {
                let labels: Vec<&Label> = sites.iter().filter_map(|s| self.labels.get(s)).collect();
                let names: Vec<String> = labels.iter().map(|l| l.text(&base)).collect();
                let names = names.join(", ");
                if sites.iter().all(|s| matches!(s, Site::Include(_))) {
                    finding.message = format!("{} (when included from {names})", finding.message);
                } else {
                    finding.message = format!("{} ({names})", finding.message);
                }
                finding
                    .related
                    .extend(labels.into_iter().flat_map(|l| l.related.iter().cloned()));
            }
            out.entry(finding.file.clone()).or_default().push(finding);
        }
        for findings in out.values_mut() {
            findings.sort_by_key(|f| (f.range.start, f.range.end));
        }
        out
    }
}

struct Walk<'a> {
    tree:     &'a ConfigTree,
    db:       &'a Database,
    settings: &'a Settings,
    checks:   &'a mut Checks,
    /// The names the tree defines and uses.
    symbols:  &'a Symbols,
    /// Every directive name, sorted, for "did you mean".
    names:    Option<Vec<&'a str>>,
    /// The sites met so far, by [`SiteId`], and the site of the files each `include` met brings
    /// in.
    sites:    Vec<Site>,
    includes: HashMap<NodeId, SiteId>,
    /// Which files appear at which sites.
    met:      HashSet<(FileId, SiteId)>,
}

/// A [`Site`] of one walk, by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SiteId(usize);

/// What a directive is made of, read in one pass over its children.
struct Shape {
    /// Its name.
    name:       Range<usize>,
    args:       Vec<ast::Arg>,
    /// Whether it ends with `;`, a block or a raw block.
    terminated: bool,
    /// Whether it has a block or a raw block.
    block:      bool,
}

impl Shape {
    fn of(directive: &ast::Directive) -> Self {
        let whole = directive.syntax().text_range();
        let mut shape = Self {
            name:       usize::from(whole.start())..usize::from(whole.end()),
            args:       Vec::new(),
            terminated: false,
            block:      false,
        };
        for child in directive.syntax().children_with_tokens() {
            match child.kind() {
                SyntaxKind::Name => {
                    let range = child.text_range();
                    shape.name = usize::from(range.start())..usize::from(range.end());
                }
                SyntaxKind::Arg => {
                    shape
                        .args
                        .extend(child.into_node().and_then(ast::Arg::cast));
                }
                SyntaxKind::Semicolon => shape.terminated = true,
                SyntaxKind::Block | SyntaxKind::RawBlock => {
                    shape.terminated = true;
                    shape.block = true;
                }
                _ => {}
            }
        }
        shape
    }
}

/// A diagnostic before it knows its file and site.
struct Issue {
    range:    Range<usize>,
    code:     Code,
    message:  String,
    related:  Vec<Related>,
    fixes:    Vec<Fix>,
    /// A name it suggests, which depends on the configuration: added to the message and the
    /// fixes only where every configuration agrees.
    hint:     Option<Box<Hint>>,
    /// Where the first of a duplicate is, by file and line, which its related place's inline
    /// note names once every root is checked and paths can be shown.
    first_at: Option<Box<(PathBuf, usize)>>,
}

impl Issue {
    const fn new(range: Range<usize>, code: Code, message: String) -> Self {
        Self {
            range,
            code,
            message,
            related: Vec::new(),
            fixes: Vec::new(),
            hint: None,
            first_at: None,
        }
    }

    /// With `did you mean "name"?` and the fix that replaces `range` with `name`.
    fn with_suggestion(mut self, range: Range<usize>, name: &str) -> Self {
        let title = format!("Change to \"{name}\"");
        self.hint = Some(Box::new(Hint {
            name: name.to_owned(),
            fix:  Fix::replace(title, range, name.to_owned()),
        }));
        self
    }

    /// With the fix that replaces `range` with `text`.
    fn with_change(mut self, range: Range<usize>, text: &str) -> Self {
        let title = format!("Change to \"{text}\"");
        self.fixes.push(Fix::replace(title, range, text.to_owned()));
        self
    }
}

/// A finding by file, range, code, message (without a suggested name) and related places, which a
/// file in several places finds once. A duplicate whose first copy differs between roots is one
/// finding per first copy.
type FindingKey = (PathBuf, usize, usize, Code, String, Vec<(PathBuf, usize, usize)>);

impl<'a> Walk<'a> {
    /// Checks one level: `ids` and what their includes bring in. `site` is where the file of
    /// `ids` sits.
    fn level(&mut self, ids: &[NodeId], site: SiteId) {
        // The first directive of each non-repeatable name, for `duplicate`.
        let mut seen: HashMap<&'a str, NodeId> = HashMap::new();
        let tree = self.tree;
        for (id, via) in tree.level(ids, None) {
            // An `include` comes before the directives it brings in, so its site is known.
            let site =
                via.map_or(site, |include| self.includes.get(&include).copied().unwrap_or(site));
            let node = tree.node(id);
            if node.is_include() {
                self.site_of(id, site);
            }
            self.met.insert((node.file, site));
            let descend = self.directive(id, node, site, &mut seen);
            if tree.complete {
                self.names(id, node, site);
            }
            if descend && !node.is_include() && !node.children.is_empty() {
                self.level(&node.children, site);
            }
        }
    }

    /// Registers the site of the files `include` brings in: the chain of `within`, the site of
    /// the file the `include` is in, and the `include` itself.
    fn site_of(&mut self, include: NodeId, within: SiteId) {
        if self.includes.contains_key(&include) {
            return;
        }
        let node = self.tree.node(include);
        let file = self.tree.path(node.file).to_path_buf();
        let range = node.range();
        let hop = Hop {
            file:  file.clone(),
            start: range.start,
            end:   range.end,
        };
        let outer = self.sites.get(within.0).cloned();
        let mut hops = match &outer {
            Some(Site::Include(hops)) => hops.clone(),
            _ => Vec::new(),
        };
        hops.push(hop);
        let site = Site::Include(hops);
        if !self.checks.labels.contains_key(&site) {
            // A chain continues its outer site's label; the root's starts none.
            let mut label = match &outer {
                Some(outer @ Site::Include(_)) => self.checks.labels.get(outer).cloned(),
                _ => None,
            }
            .unwrap_or_else(|| {
                Label {
                    places:  Vec::new(),
                    related: Vec::new(),
                }
            });
            label.places.push((file.clone(), line_of(node)));
            label.related.push(Related {
                file,
                range: node.name_range(),
                message: "included here".to_owned(),
                inline: None,
            });
            self.checks.labels.insert(site.clone(), label);
        }
        let id = SiteId(self.sites.len());
        self.sites.push(site);
        self.includes.insert(include, id);
    }
    fn report(&mut self, node: &Node, issue: Issue, site: SiteId) {
        let site = self
            .sites
            .get(site.0)
            .cloned()
            .unwrap_or_else(|| Site::Root(PathBuf::new()));
        let file = self.tree.path(node.file).to_path_buf();
        let places = issue
            .related
            .iter()
            .map(|r| (r.file.clone(), r.range.start, r.range.end))
            .collect();
        let key = (
            file.clone(),
            issue.range.start,
            issue.range.end,
            issue.code,
            issue.message.clone(),
            places,
        );
        let hint = issue.hint.clone();
        let entry = self.checks.found.entry(key).or_insert_with(|| {
            Pending {
                finding:  Finding {
                    file,
                    range: issue.range,
                    code: issue.code,
                    message: issue.message,
                    related: issue.related,
                    fixes: issue.fixes,
                },
                hint:     issue.hint,
                first_at: issue.first_at,
                sites:    BTreeSet::new(),
            }
        });
        if entry.hint != hint {
            // Configurations that suggest different names, or only some of them one: none.
            entry.hint = None;
        }
        entry.sites.insert(site);
    }

    /// Checks one directive, and says whether the directives of its block get checked too: not
    /// those of a directive nothing is known about.
    fn directive(
        &mut self, id: NodeId, node: &'a Node, site: SiteId, seen: &mut HashMap<&'a str, NodeId>,
    ) -> bool {
        let Place::Directives(contexts) = node.place else {
            return false;
        };
        let shape = Shape::of(&node.directive);
        if !shape.terminated || node.name.is_empty() {
            // A syntax error, reported as such.
            return false;
        }
        let enabled = match self.known(node, &shape, contexts) {
            Ok(enabled) => enabled,
            Err((issue, descend)) => {
                if let Some(issue) = issue {
                    self.report(node, issue, site);
                }
                return descend;
            }
        };
        let issue = match self.placed(id, node, &shape, contexts, &enabled, seen) {
            Ok(agreeing) => {
                match agreeing.as_slice() {
                    [entry] => self.values(node, entry, &shape.args),
                    _ => None,
                }
            }
            Err(issue) => Some(issue),
        };
        if let Some(issue) = issue {
            self.report(node, issue, site);
        }
        true
    }

    /// `unknown-variable` and `unknown-named-location` for the names directive `id` uses.
    fn names(&mut self, id: NodeId, node: &Node, site: SiteId) {
        for symbol in self.symbols.of_node(id) {
            if symbol.role != Role::Reference
                || self
                    .symbols
                    .resolve(self.tree, symbol, self.db, self.settings)
                    != Resolution::Unknown
            {
                continue;
            }
            let issue = match symbol.key.kind {
                Kind::Variable => {
                    let name = &symbol.name;
                    let message = format!("unknown \"{name}\" variable");
                    let issue = Issue::new(symbol.span.clone(), Code::UnknownVariable, message);
                    match self.suggest_variable(&symbol.key) {
                        Some(close) => issue.with_suggestion(symbol.range.clone(), &close),
                        None => issue,
                    }
                }
                Kind::NamedLocation => {
                    let message = format!(
                        "named location \"@{}\" is not defined in this server",
                        symbol.name
                    );
                    Issue::new(symbol.span.clone(), Code::UnknownNamedLocation, message)
                }
                Kind::Upstream | Kind::Ref(_) => continue,
            };
            self.report(node, issue, site);
        }
    }

    /// The variable closest to the unknown `key`'s name, at most two edits away: one the
    /// configuration defines for its protocol, or an embedded one.
    fn suggest_variable(&self, key: &Key) -> Option<String> {
        let db = self.db;
        let defined = self.symbols.variables(key.protocol);
        let embedded = db
            .variables()
            .iter()
            .filter(|v| !v.prefix && Protocol::of_module(&v.module) == key.protocol)
            .map(|v| v.name.as_str());
        defined
            .chain(embedded)
            .filter_map(|candidate| {
                Some((edit_distance(&key.name, candidate, 2)?, candidate.to_owned()))
            })
            .min()
            .map(|(_, name)| name)
    }

    /// The database entries of the directive whose modules are enabled, or why there are none:
    /// an unknown name, NGINX Plus, a module the settings leave out.
    fn known(
        &mut self, node: &Node, shape: &Shape, contexts: ContextSet,
    ) -> Result<Vec<&'a Directive>, (Option<Issue>, bool)> {
        let name = node.name.as_str();
        let at = shape.name.clone();
        let entries = self.db.named(name);
        if entries.is_empty() {
            let message = format!("unknown directive \"{name}\"");
            let issue = Issue::new(at.clone(), Code::UnknownDirective, message);
            let issue = match self.suggest(name, contexts) {
                Some(close) => {
                    let close = close.to_owned();
                    issue.with_suggestion(at, &close)
                }
                None => issue,
            };
            return Err((Some(issue), false));
        }
        if entries.iter().all(|e| e.source == Source::NginxPlus) {
            let message = format!("\"{name}\" is an NGINX Plus directive, not in nginx");
            return Err((Some(Issue::new(at, Code::PlusOnly, message)), true));
        }
        let found: Vec<&Directive> = entries
            .iter()
            .filter(|e| enabled(&e.source, self.settings))
            .collect();
        if found.is_empty() {
            let project = entries
                .iter()
                .find_map(|e| {
                    match &e.source {
                        Source::ThirdParty(project) => Some(project.as_str()),
                        _ => None,
                    }
                })
                .unwrap_or_default();
            let message = format!(
                "unknown directive \"{name}\": it is from {project}, which the `modules` setting \
                 doesn't enable"
            );
            return Err((Some(Issue::new(at, Code::UnknownDirective, message)), false));
        }
        Ok(found)
    }

    /// What is wrong with a known directive where it is: its context, its block shape, its
    /// argument count, or that it repeats one at its level that may not repeat. Otherwise the
    /// entries it can be.
    fn placed(
        &self, id: NodeId, node: &'a Node, shape: &Shape, contexts: ContextSet,
        enabled: &[&'a Directive], seen: &mut HashMap<&'a str, NodeId>,
    ) -> Result<Vec<&'a Directive>, Issue> {
        let name = node.name.as_str();
        let at = shape.name.clone();
        let here: Vec<&Directive> = enabled
            .iter()
            .copied()
            .filter(|e| !e.contexts.intersection(contexts).is_empty())
            .collect();
        if here.is_empty() {
            let allowed = enabled
                .iter()
                .fold(ContextSet::EMPTY, |set, e| set.union(e.contexts));
            let names: Vec<&str> = allowed.iter().map(Context::name).collect();
            let message = format!(
                "\"{name}\" directive is not allowed here, only in {}",
                names.join(", ")
            );
            return Err(Issue::new(at, Code::WrongContext, message));
        }
        let block = shape.block;
        let agreeing: Vec<&Directive> = here
            .iter()
            .copied()
            .filter(|e| e.is_block() == block)
            .collect();
        if agreeing.is_empty() {
            let message = if block {
                format!("directive \"{name}\" is not terminated by \";\": it takes no block")
            } else {
                format!("directive \"{name}\" has no opening \"{{\": it takes a block")
            };
            return Err(Issue::new(at, Code::BlockShape, message));
        }
        let count = shape.args.len();
        let arities: Vec<&Arity> = agreeing.iter().filter_map(|e| e.arity.as_ref()).collect();
        if arities.len() == agreeing.len() && !arities.iter().any(|a| a.allows(count)) {
            let takes = arities.first().map_or_default(|a| takes(a));
            let message = format!("invalid number of arguments in \"{name}\" directive: {takes}");
            return Err(Issue::new(at, Code::Arity, message));
        }
        if agreeing.iter().all(|e| e.repeatable == Some(false)) {
            if let Some(first) = seen.get(name) {
                let first = self.tree.node(*first);
                let file = self.tree.path(first.file).to_path_buf();
                let message = format!("\"{name}\" directive is duplicate");
                let fix = Fix::replace(
                    format!("Remove this \"{name}\""),
                    removal(node.directive.syntax()),
                    String::new(),
                );
                return Err(Issue {
                    related: vec![Related {
                        file:    file.clone(),
                        range:   first.name_range(),
                        message: format!("the first \"{name}\""),
                        inline:  None,
                    }],
                    fixes: vec![fix],
                    first_at: Some(Box::new((file, line_of(first)))),
                    ..Issue::new(at, Code::Duplicate, message)
                });
            }
            seen.insert(name, id);
        }
        Ok(agreeing)
    }

    /// The first argument whose value its kind rejects, if any.
    fn values(&self, node: &Node, entry: &Directive, args: &[ast::Arg]) -> Option<Issue> {
        let is_template = template(self.tree.path(node.file)).is_some();
        let name = node.name.as_str();
        for (index, arg) in args.iter().enumerate() {
            let Some(kind) = entry.arg(index) else {
                continue;
            };
            let value = unquote(arg);
            if is_template && self.has_placeholder(node, &value) {
                continue;
            }
            let message = match kind {
                ArgKind::Flag if !["on", "off"].iter().any(|v| v.eq_ignore_ascii_case(&value)) => {
                    format!(
                        "invalid value \"{value}\" in \"{name}\" directive, it must be \"on\" or \
                         \"off\""
                    )
                }
                ArgKind::Enum(values)
                    if !values.is_empty()
                        && !values.iter().any(|v| v.eq_ignore_ascii_case(&value)) =>
                {
                    format!(
                        "invalid value \"{value}\" in \"{name}\" directive, it must be one of {}",
                        values.join(", ")
                    )
                }
                // A size argument may be a complex value (`limit_rate $rate`).
                ArgKind::Size if !value.contains('$') && !is_size(&value) => {
                    format!(
                        "\"{name}\" directive invalid value \"{value}\": a size is a number with \
                         an optional k, m or g (16k, 1m)"
                    )
                }
                ArgKind::Time if !is_time(&value) => {
                    format!(
                        "\"{name}\" directive invalid value \"{value}\": a time is numbers with \
                         units from y down to ms (30s, 1h30m, 500ms)"
                    )
                }
                ArgKind::Number if !is_digits(&value) => {
                    format!("\"{name}\" directive invalid number \"{value}\"")
                }
                _ => continue,
            };
            let range = arg.syntax().text_range();
            let range = usize::from(range.start())..usize::from(range.end());
            let issue = Issue::new(range.clone(), Code::InvalidValue, message);
            let values: &[String] = match kind {
                ArgKind::Flag => &[],
                ArgKind::Enum(values) => values,
                _ => return Some(issue),
            };
            let flag = ["on".to_owned(), "off".to_owned()];
            let values = if values.is_empty() { &flag[..] } else { values };
            let lower = value.to_ascii_lowercase();
            let nearest = values
                .iter()
                .filter_map(|v| Some((edit_distance(&lower, &v.to_ascii_lowercase(), 2)?, v)))
                .min_by_key(|(distance, _)| *distance);
            return Some(match nearest {
                // Inside the quotes, if it has them.
                Some((_, close)) if arg.token().kind() == SyntaxKind::QuotedString => {
                    issue.with_change(range.start + 1..range.end - 1, close)
                }
                Some((_, close)) => issue.with_change(range, close),
                None => issue,
            });
        }
        None
    }

    /// Whether `value`, an argument of `node`, holds an envsubst placeholder: a variable neither
    /// the database nor the tree defines (`workspace-model.md`, "Docker templates").
    fn has_placeholder(&self, node: &Node, value: &str) -> bool {
        let Place::Directives(contexts) = node.place else {
            return false;
        };
        let protocol = Protocol::of(contexts).unwrap_or(Protocol::Http);
        variables(value, 0).iter().any(|v| {
            let name = v.name.to_ascii_lowercase();
            let key = Key {
                kind: Kind::Variable,
                protocol,
                scope: None,
                name,
            };
            !embedded(self.db, self.settings, protocol, &key.name) && !self.symbols.is_defined(&key)
        })
    }

    /// The known directive closest to `name`, at most two edits away, preferring those allowed
    /// in `contexts`.
    fn suggest(&mut self, name: &str, contexts: ContextSet) -> Option<&str> {
        let db = self.db;
        let names = self.names.get_or_insert_with(|| {
            let mut names: Vec<&str> = db.directives().iter().map(|d| d.name.as_str()).collect();
            names.dedup();
            names
        });
        names
            .iter()
            .filter_map(|candidate| {
                let distance = edit_distance(name, candidate, 2)?;
                let here = db
                    .named(candidate)
                    .iter()
                    .any(|d| !d.contexts.intersection(contexts).is_empty());
                Some((distance, !here, *candidate))
            })
            .min()
            .map(|(_, _, candidate)| candidate)
    }
}

/// The diagnostics of a file's `# nginx-conf: context=...` pragma (A33): `context-pragma`, an
/// error, when it names no context, and `context-pragma-ignored`, a hint, when the file is a root
/// or included somewhere else than it says, since the include sites win.
#[must_use]
pub fn pragma(path: &Path, file: &ast::SourceFile, context: &FileContext) -> Vec<Finding> {
    let Some((range, contexts)) = context::pragma(file) else {
        return Vec::new();
    };
    let finding = |code, message| {
        Finding {
            file: path.to_path_buf(),
            range: range.clone(),
            code,
            message,
            related: Vec::new(),
            fixes: Vec::new(),
        }
    };
    match contexts {
        Err(error) => {
            let names: Vec<&str> = Context::ALL.iter().map(|c| c.name()).collect();
            vec![finding(
                Code::ContextPragma,
                format!("{error}: the contexts are {}", names.join(", ")),
            )]
        }
        Ok(set) => {
            let ignored = match context.source {
                ContextSource::Root => {
                    Some("the file is a root, so its top level is main".to_owned())
                }
                ContextSource::Include if context.top != Place::Directives(set) => {
                    let place = match context.top {
                        Place::Directives(set) => {
                            let names: Vec<&str> = set.iter().map(Context::name).collect();
                            names.join(", ")
                        }
                        Place::Table(kind) => format!("a {} block", kind.name()),
                        Place::Raw => "a raw block".to_owned(),
                    };
                    Some(format!("the file is included in {place}, and its include sites win"))
                }
                _ => None,
            };
            ignored
                .map(|why| {
                    finding(
                        Code::ContextPragmaIgnored,
                        format!("this context pragma is ignored: {why}"),
                    )
                })
                .into_iter()
                .collect()
        }
    }
}

/// How many arguments `arity` allows, in words.
fn takes(arity: &Arity) -> String {
    let plural = |n: u8| if n == 1 { "" } else { "s" };
    if let Some(counts) = &arity.counts {
        let counts: Vec<String> = counts.iter().map(u8::to_string).collect();
        return format!("it takes {} arguments", counts.join(" or "));
    }
    match arity.max {
        Some(0) => "it takes no arguments".to_owned(),
        Some(max) if max == arity.min => format!("it takes {max} argument{}", plural(max)),
        Some(max) => format!("it takes {} to {max} arguments", arity.min),
        None => format!("it takes at least {} argument{}", arity.min, plural(arity.min)),
    }
}

/// `ngx_atoi`: digits only.
fn is_digits(value: &str) -> bool { !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) }

/// `ngx_parse_size` and `ngx_parse_offset`: digits and an optional `k`, `m` or `g`. Only an
/// offset takes `g`, but the database doesn't tell the two apart, so both accept it.
fn is_size(value: &str) -> bool {
    let digits = value
        .strip_suffix(['k', 'K', 'm', 'M', 'g', 'G'])
        .unwrap_or(value);
    is_digits(digits)
}

/// `ngx_parse_time`: numbers followed by units in strictly falling order (`y`, `M`, `w`, `d`,
/// `h`, `m`, `s`, `ms`), and spaces; a last number without a unit is allowed. A milliseconds
/// slot rejects `y` and `M`, a seconds slot `ms`, but the database doesn't tell the two apart,
/// so both accept all units.
fn is_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut digits = false;
    let mut last = u8::MAX;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        i += 1;
        let rank = match b {
            b'0'..=b'9' => {
                digits = true;
                continue;
            }
            b' ' => continue,
            b'y' => 7,
            b'M' => 6,
            b'w' => 5,
            b'd' => 4,
            b'h' => 3,
            b'm' if bytes.get(i) == Some(&b's') => {
                i += 1;
                0
            }
            b'm' => 2,
            b's' => 1,
            _ => return false,
        };
        if rank >= last {
            return false;
        }
        last = rank;
    }
    digits
}

/// The bytes to delete to remove `directive`: its whole line when nothing else is on it, else the
/// directive with the spaces that follow it, or those before it at the end of a line.
fn removal(directive: &SyntaxNode) -> Range<usize> {
    let range = directive.text_range();
    let (start, end) = (usize::from(range.start()), usize::from(range.end()));
    let spaces = |token: &Option<SyntaxToken>| {
        token
            .as_ref()
            .filter(|t| t.kind() == SyntaxKind::Whitespace)
            .cloned()
    };
    let before = directive.first_token().and_then(|t| t.prev_token());
    let lead = spaces(&before);
    let lead_start = lead
        .as_ref()
        .map_or(start, |t| usize::from(t.text_range().start()));
    let at_line_start = lead
        .as_ref()
        .map_or(before.clone(), SyntaxToken::prev_token)
        .is_none_or(|t| t.kind() == SyntaxKind::Newline);
    let after = directive.last_token().and_then(|t| t.next_token());
    let trail = spaces(&after);
    let trail_end = trail
        .as_ref()
        .map_or(end, |t| usize::from(t.text_range().end()));
    let next = trail.as_ref().map_or(after, SyntaxToken::next_token);
    match next {
        Some(newline) if newline.kind() == SyntaxKind::Newline && at_line_start => {
            lead_start..usize::from(newline.text_range().end())
        }
        None if at_line_start => lead_start..trail_end,
        Some(newline) if newline.kind() == SyntaxKind::Newline => lead_start..end,
        None => lead_start..end,
        Some(_) => start..trail_end,
    }
}

/// The edit distance between `a` and `b`, if at most `limit`.
fn edit_distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitute = previous.get(j).copied().unwrap_or_default() + usize::from(ca != cb);
            let delete = previous.get(j + 1).copied().unwrap_or_default() + 1;
            let insert = current.get(j).copied().unwrap_or_default() + 1;
            current.push(substitute.min(delete).min(insert));
        }
        previous = current;
    }
    previous.last().copied().filter(|d| *d <= limit)
}

#[cfg(test)]
mod tests;

/// The line of `node`'s start in its file, from 1.
fn line_of(node: &Node) -> usize {
    let start = node.range().start;
    let root = node.directive.syntax().ancestors().last();
    root.map_or(1, |root| {
        let text = root.text().to_string();
        text.get(..start)
            .map_or(0, |before| before.matches('\n').count())
            + 1
    })
}
