//! The whole workspace checked: every root's resolved configuration, its names and what the
//! checks found, and from those the findings and diagnostics of any one file. The language server
//! and `nginx-conf check` both go through here, so they show the same diagnostics for a file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::check::{self, Checks, Finding};
use super::diagnostics::{self, Diagnostic, Found};
use super::symbols::Symbols;
use super::tree::ConfigTree;
use crate::db::Database;
use crate::settings::Settings;
use crate::syntax::Parse;
use crate::workspace::{ContextSource, Sources, Workspace};

/// Every root's resolved configuration with its names, and what the checks found in them.
#[derive(Debug, Default)]
pub struct Checked {
    trees:    Vec<(ConfigTree, Symbols)>,
    /// By file.
    findings: HashMap<PathBuf, Vec<Finding>>,
}

impl Checked {
    /// Resolves and checks the configuration of each root of `workspace`, under `settings_for`
    /// the root's path.
    pub fn build(
        workspace: &Workspace, sources: &mut dyn Sources, db: &Database,
        settings_for: &dyn Fn(&Path) -> Settings,
    ) -> Self {
        let mut checks = Checks::new();
        let mut trees = Vec::new();
        for graph in workspace.graphs() {
            let tree = ConfigTree::build(graph, sources, db);
            let settings = settings_for(&tree.root);
            let symbols = Symbols::build(&tree, db, &settings);
            checks.add_with(&tree, &symbols, db, &settings);
            trees.push((tree, symbols));
        }
        Self {
            trees,
            findings: checks.finish(),
        }
    }

    /// Every root's resolved configuration and its names.
    #[must_use]
    pub fn trees(&self) -> &[(ConfigTree, Symbols)] { &self.trees }

    /// What the checks find in the file at canonical path `path` (empty for a document that is
    /// no file), whose tree is `parse`: the roots' findings if a root reaches it, else those of
    /// the file alone in its own context under `settings`; then its context pragma's.
    #[must_use]
    pub fn findings(
        &self, workspace: &Workspace, db: &Database, path: &Path, parse: &Parse,
        settings: &Settings,
    ) -> Vec<Finding> {
        let context = workspace.file_context(db, path, parse);
        let mut found = if context.roots.is_empty() {
            let tree = ConfigTree::single(path, parse, context.top, db);
            let mut checks = Checks::new();
            checks.add(&tree, db, settings);
            checks.finish().remove(path).unwrap_or_default()
        } else {
            self.findings.get(path).cloned().unwrap_or_default()
        };
        found.extend(check::pragma(path, &parse.tree(), &context));
        found
    }

    /// The diagnostics of the file at canonical path `path`, whose tree is `parse`, under
    /// `settings`: its own, its include graphs' and the checks', as [`diagnostics::of_file`] puts
    /// them together. A file no root reaches that isn't nginx configuration has none (A125).
    #[must_use]
    pub fn diagnostics(
        &self, workspace: &Workspace, db: &Database, path: &Path, parse: &Parse,
        settings: &Settings,
    ) -> Vec<Diagnostic> {
        if workspace.file_context(db, path, parse).source == ContextSource::Foreign {
            return Vec::new();
        }
        let problems = workspace.problems_in(path);
        let findings = self.findings(workspace, db, path, parse, settings);
        let found = Found {
            problems: &problems,
            findings: &findings,
        };
        diagnostics::of_file(path, parse, found, settings)
    }
}
