//! The directive and variable database. Design: `directive-db.md`.
//!
//! [`database`] is the embedded data: `data/nginx.json` (written by `cargo xtask gen-db`) with
//! the TOML files of `data/overlays/` and `data/modules/` merged in, read once on first use.
//! [`Database::from_sources`] builds one from other inputs, and [`Database::add_module_file`]
//! adds a module file to it (the `extraDirectives` setting).

mod load;
mod model;
mod version;

use std::sync::LazyLock;

pub use load::{DataFile, LoadError, Sources};
pub use model::{
    ArgKind, Arity, Body, Context, ContextSet, Deprecation, Directive, Inherit, Module, OptionSpec,
    RefKind, Source, TableKind, Variable,
};
pub use version::{BadVersion, Version};

/// Every directive, variable and module nginx-conf knows.
#[derive(Debug, Clone)]
pub struct Database {
    /// Sorted by `(name, module)`, which is unique.
    directives:     Vec<Directive>,
    variables:      Vec<Variable>,
    modules:        Vec<Module>,
    nginx_versions: Vec<Version>,
}

/// The embedded `nginx.json`.
const JSON: &str = include_str!("../data/nginx.json");

/// The embedded overlays, applied in this order. A test checks that this lists every file of
/// `data/overlays/`.
const OVERLAYS: &[DataFile<'static>] = &[
    DataFile {
        path: "overlays/cross-check.toml",
        text: include_str!("../data/overlays/cross-check.toml"),
    },
    DataFile {
        path: "overlays/inherit.toml",
        text: include_str!("../data/overlays/inherit.toml"),
    },
    DataFile {
        path: "overlays/args.toml",
        text: include_str!("../data/overlays/args.toml"),
    },
    DataFile {
        path: "overlays/repeatable.toml",
        text: include_str!("../data/overlays/repeatable.toml"),
    },
    DataFile {
        path: "overlays/variables.toml",
        text: include_str!("../data/overlays/variables.toml"),
    },
];

/// The embedded third-party modules. A test checks that this lists every file of
/// `data/modules/`.
const MODULES: &[DataFile<'static>] = &[
    DataFile {
        path: "modules/lua-nginx-module.toml",
        text: include_str!("../data/modules/lua-nginx-module.toml"),
    },
    DataFile {
        path: "modules/headers-more-nginx-module.toml",
        text: include_str!("../data/modules/headers-more-nginx-module.toml"),
    },
];

static DATABASE: LazyLock<Database> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "embedded data, loaded by the tests")]
    Database::from_sources(&embedded_sources()).expect("the embedded database loads")
});

/// The embedded database, loaded on first use.
#[must_use]
pub fn database() -> &'static Database { &DATABASE }

/// The inputs of [`database`]. Public for the load benchmark and the tests only.
#[doc(hidden)]
#[must_use]
pub const fn embedded_sources() -> Sources<'static> {
    Sources {
        json:     JSON,
        overlays: OVERLAYS,
        modules:  MODULES,
    }
}

impl Database {
    /// Every directive, sorted by name and module.
    #[must_use]
    pub fn directives(&self) -> &[Directive] { &self.directives }

    /// Every directive named `name`, of any module and context, removed ones included.
    #[must_use]
    pub fn named(&self, name: &str) -> &[Directive] {
        let start = self.directives.partition_point(|d| d.name.as_str() < name);
        let len = self
            .directives
            .get(start..)
            .unwrap_or_default()
            .partition_point(|d| d.name == name);
        self.directives.get(start..start + len).unwrap_or_default()
    }

    /// The directives named `name` that may appear in `context`.
    pub fn lookup<'a>(
        &'a self, name: &str, context: Context,
    ) -> impl Iterator<Item = &'a Directive> + use<'a> {
        self.named(name)
            .iter()
            .filter(move |d| d.contexts.contains(context))
    }

    /// The directive `name` of `module`.
    #[must_use]
    pub fn directive(&self, module: &str, name: &str) -> Option<&Directive> {
        self.named(name).iter().find(|d| d.module == module)
    }

    /// Every embedded variable and variable family, sorted by name and module.
    #[must_use]
    pub fn variables(&self) -> &[Variable] { &self.variables }

    /// The variables `$name` (without `$`) means: the plain variables of that name if there are
    /// any, otherwise the families with the longest prefix of it. A family's bare prefix (`$arg_`)
    /// is one of it, as for nginx.
    #[must_use]
    pub fn variable(&self, name: &str) -> Vec<&Variable> {
        let start = self.variables.partition_point(|v| v.name.as_str() < name);
        let exact: Vec<&Variable> = self
            .variables
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take_while(|v| v.name == name)
            .filter(|v| !v.prefix)
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        let families = self
            .variables
            .iter()
            .filter(|v| v.prefix && name.starts_with(v.name.as_str()));
        let longest = families.clone().map(|v| v.name.len()).max();
        families.filter(|v| Some(v.name.len()) == longest).collect()
    }

    #[must_use]
    pub fn modules(&self) -> &[Module] { &self.modules }

    #[must_use]
    pub fn module(&self, name: &str) -> Option<&Module> {
        self.modules.iter().find(|m| m.name == name)
    }

    /// Every nginx release, oldest first.
    #[must_use]
    pub fn nginx_versions(&self) -> &[Version] { &self.nginx_versions }
}
