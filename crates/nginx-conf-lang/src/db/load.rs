//! Reading `nginx.json` and merging the TOML files into it.
//!
//! Two kinds of TOML files share one schema (`directive-db.md`, "Overlays and module files"):
//!
//! - an **overlay** patches entries that already exist. An entry naming a `(module, name)` that
//!   doesn't exist is an error, which catches typos and entries a regeneration made stale.
//! - a **module file** adds the directives of one module that `nginx.json` doesn't have (a
//!   third-party module, later the user's `extraDirectives`). Redefining an entry is an error.

use std::fmt;

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::model::{
    ArgKind, Arity, Body, ContextSet, Deprecation, Directive, Inherit, Module, OptionSpec, RefKind,
    Source, TableKind, Variable,
};
use super::{Database, Version};

/// A data file could not be read or merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    /// The file, as given to the loader.
    pub file:    String,
    pub message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.message)
    }
}

impl std::error::Error for LoadError {}

/// A TOML file and the name it is reported under.
#[derive(Debug, Clone, Copy)]
pub struct DataFile<'a> {
    pub path: &'a str,
    pub text: &'a str,
}

// ---------------------------------------------------------------------------------------------
// nginx.json, as `cargo xtask gen-db` writes it. Unknown fields are errors, so a change of the
// generator's output can't be silently ignored here.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonDb {
    #[serde(rename = "generated_by")]
    _generated_by:  IgnoredAny,
    #[serde(rename = "sources")]
    _sources:       IgnoredAny,
    nginx_versions: Vec<Version>,
    modules:        Vec<JsonModule>,
    directives:     Vec<JsonDirective>,
    variables:      Vec<JsonVariable>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonModule {
    name:    String,
    url:     String,
    source:  JsonSource,
    package: Option<String>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum JsonSource {
    NginxOss,
    NginxPlus,
}

impl From<JsonSource> for Source {
    fn from(source: JsonSource) -> Self {
        match source {
            JsonSource::NginxOss => Self::NginxOss,
            JsonSource::NginxPlus => Self::NginxPlus,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonDirective {
    name:          String,
    module:        String,
    c_module:      Option<String>,
    source:        JsonSource,
    package:       Option<String>,
    documented:    bool,
    contexts:      Vec<String>,
    block:         bool,
    body:          Option<BodyData>,
    arity:         Option<ArityData>,
    #[serde(rename = "handler")]
    _handler:      Option<IgnoredAny>,
    arg:           Option<String>,
    values:        Option<Vec<String>>,
    repeatable:    Option<bool>,
    #[serde(default)]
    syntax:        Vec<String>,
    default:       Option<String>,
    since:         Option<Version>,
    package_since: Option<Version>,
    deprecated:    Option<DeprecationData>,
    removed:       Option<Version>,
    doc:           Option<String>,
    doc_url:       Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonVariable {
    name:    String,
    module:  String,
    source:  JsonSource,
    package: Option<String>,
    prefix:  bool,
    doc:     Option<String>,
    doc_url: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Shared by JSON and TOML.

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum BodyData {
    None,
    Directives { contexts: Vec<String> },
    Table { table: TableKind },
    Raw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArityData {
    min:    u8,
    max:    Option<u8>,
    counts: Option<Vec<u8>>,
}

impl From<ArityData> for Arity {
    fn from(a: ArityData) -> Self {
        Self {
            min:    a.min,
            max:    a.max,
            counts: a.counts,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeprecationData {
    since:       Option<Version>,
    replacement: Option<String>,
}

impl From<DeprecationData> for Deprecation {
    fn from(d: DeprecationData) -> Self {
        Self {
            since:       d.since,
            replacement: d.replacement,
        }
    }
}

fn contexts(names: &[String]) -> Result<ContextSet, String> { ContextSet::from_names(names) }

fn body(data: Option<BodyData>, block: bool) -> Result<Body, String> {
    Ok(match data {
        None if block => Body::Unknown,
        Some(BodyData::None) | None => Body::None,
        Some(BodyData::Directives { contexts: c }) => Body::Directives(contexts(&c)?),
        Some(BodyData::Table { table }) => Body::Table(table),
        Some(BodyData::Raw) => Body::Raw,
    })
}

// ---------------------------------------------------------------------------------------------
// The TOML files.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlFile {
    module:    Option<TomlModule>,
    #[serde(default)]
    directive: Vec<TomlDirective>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlModule {
    name:    String,
    /// The third-party project, which becomes [`Source::ThirdParty`].
    project: String,
    url:     String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlDirective {
    module:          Option<String>,
    name:            String,
    /// Why the entry exists. Not loaded.
    #[serde(rename = "note")]
    _note:           Option<IgnoredAny>,
    contexts:        Option<Vec<String>>,
    body:            Option<BodyData>,
    arity:           Option<ArityData>,
    args:            Option<Vec<ArgData>>,
    rest:            Option<ArgData>,
    syntax:          Option<Vec<String>>,
    default:         Option<String>,
    repeatable:      Option<bool>,
    inherit:         Option<Inherit>,
    since:           Option<Version>,
    package_since:   Option<Version>,
    deprecated:      Option<DeprecationData>,
    removed:         Option<Version>,
    package_removed: Option<Version>,
    doc:             Option<String>,
    doc_url:         Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
enum ArgData {
    Flag,
    Enum { values: Vec<String> },
    Size,
    Time,
    Number,
    Path,
    Url,
    VariableDef,
    Regex,
    Ref { kind: RefKind },
    Define { kind: RefKind },
    Options { options: Vec<OptionData> },
    Complex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionData {
    name:  String,
    value: Option<ArgData>,
}

impl From<ArgData> for ArgKind {
    fn from(arg: ArgData) -> Self {
        match arg {
            ArgData::Flag => Self::Flag,
            ArgData::Enum { values } => Self::Enum(values),
            ArgData::Size => Self::Size,
            ArgData::Time => Self::Time,
            ArgData::Number => Self::Number,
            ArgData::Path => Self::Path,
            ArgData::Url => Self::Url,
            ArgData::VariableDef => Self::VariableDef,
            ArgData::Regex => Self::Regex,
            ArgData::Ref { kind } => Self::Ref(kind),
            ArgData::Define { kind } => Self::Define(kind),
            ArgData::Options { options } => {
                Self::Options(
                    options
                        .into_iter()
                        .map(|o| {
                            OptionSpec {
                                name:  o.name,
                                value: o.value.map(Self::from),
                            }
                        })
                        .collect(),
                )
            }
            ArgData::Complex => Self::Complex,
        }
    }
}

// ---------------------------------------------------------------------------------------------

/// The argument kinds `gen-db` read from a directive's C handler (`arg` and `values`).
fn args_of_handler(
    arg: Option<&str>, values: Option<Vec<String>>,
) -> (Vec<ArgKind>, Option<ArgKind>) {
    let values = values.unwrap_or_default();
    match arg {
        Some("flag") => (vec![ArgKind::Flag], None),
        Some("enum") => (vec![ArgKind::Enum(values)], None),
        // `_bitmask_slot` ORs every argument into one value.
        Some("bitmask") => (Vec::new(), Some(ArgKind::Enum(values))),
        Some("size" | "complex-size") => (vec![ArgKind::Size], None),
        Some("time") => (vec![ArgKind::Time], None),
        Some("number") => (vec![ArgKind::Number], None),
        Some("path") => (vec![ArgKind::Path], None),
        Some("complex") => (vec![ArgKind::Complex], None),
        Some("bufs") => (vec![ArgKind::Number, ArgKind::Size], None),
        Some("keyval") => (vec![ArgKind::Complex, ArgKind::Complex], None),
        Some("predicate") => (Vec::new(), Some(ArgKind::Complex)),
        // `string` takes no variables, `access` is `user:rw`, `mime-types` a list of types: none
        // of the kinds fits, so they stay unknown.
        _ => (Vec::new(), None),
    }
}

impl Database {
    /// Builds the database from `nginx.json`, then applies `overlays` and adds `modules`, in
    /// order.
    ///
    /// # Errors
    ///
    /// The first problem found, in `nginx.json` or a TOML file.
    pub fn from_sources(
        json: &str, overlays: &[DataFile<'_>], modules: &[DataFile<'_>],
    ) -> Result<Self, LoadError> {
        let mut db = Self::from_json(json).map_err(|message| {
            LoadError {
                file: "nginx.json".to_owned(),
                message,
            }
        })?;
        for file in overlays {
            db.apply(file, Kind::Overlay)?;
        }
        for file in modules {
            db.apply(file, Kind::Module)?;
        }
        Ok(db)
    }

    /// Adds the directives of a module file, the way `extraDirectives` files are read.
    ///
    /// # Errors
    ///
    /// The file is not valid, or redefines a directive or module that exists.
    pub fn add_module_file(&mut self, file: &DataFile<'_>) -> Result<(), LoadError> {
        self.apply(file, Kind::Module)
    }

    fn from_json(json: &str) -> Result<Self, String> {
        let raw: JsonDb = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let modules = raw
            .modules
            .into_iter()
            .map(|m| {
                Module {
                    name:    m.name,
                    source:  m.source.into(),
                    package: m.package,
                    url:     m.url,
                }
            })
            .collect();
        let directives = raw
            .directives
            .into_iter()
            .map(|d| {
                let id = format!("{} {}", d.module, d.name);
                let (args, rest) = args_of_handler(d.arg.as_deref(), d.values);
                Ok(Directive {
                    contexts: contexts(&d.contexts).map_err(|e| format!("{id}: {e}"))?,
                    body: body(d.body, d.block).map_err(|e| format!("{id}: {e}"))?,
                    name: d.name,
                    module: d.module,
                    c_module: d.c_module,
                    source: d.source.into(),
                    package: d.package,
                    documented: d.documented,
                    arity: d.arity.map(Arity::from),
                    args,
                    rest,
                    syntax: d.syntax,
                    default: d.default,
                    repeatable: d.repeatable,
                    inherit: None,
                    since: d.since,
                    package_since: d.package_since,
                    deprecated: d.deprecated.map(Deprecation::from),
                    removed: d.removed,
                    package_removed: None,
                    doc: d.doc,
                    doc_url: d.doc_url,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let variables = raw
            .variables
            .into_iter()
            .map(|v| {
                Variable {
                    name:    v.name,
                    module:  v.module,
                    source:  v.source.into(),
                    package: v.package,
                    prefix:  v.prefix,
                    doc:     v.doc,
                    doc_url: v.doc_url,
                }
            })
            .collect();
        let mut db = Self {
            directives,
            variables,
            modules,
            nginx_versions: raw.nginx_versions,
        };
        db.sort();
        Ok(db)
    }

    fn sort(&mut self) {
        self.directives
            .sort_by(|a, b| (&a.name, &a.module).cmp(&(&b.name, &b.module)));
    }

    fn apply(&mut self, file: &DataFile<'_>, kind: Kind) -> Result<(), LoadError> {
        let error = |message: String| {
            LoadError {
                file: file.path.to_owned(),
                message,
            }
        };
        let toml: TomlFile = toml::from_str(file.text).map_err(|e| error(e.to_string()))?;
        match kind {
            Kind::Overlay => {
                if toml.module.is_some() {
                    return Err(error("an overlay has no [module] table".to_owned()));
                }
                for entry in toml.directive {
                    self.patch(entry).map_err(error)?;
                }
            }
            Kind::Module => {
                let module = toml
                    .module
                    .ok_or_else(|| error("a module file needs a [module] table".to_owned()))?;
                if self.module(&module.name).is_some() {
                    return Err(error(format!("module {} exists already", module.name)));
                }
                let source = Source::ThirdParty(module.project);
                // Built on the side, so a file that fails partway leaves the database as it was.
                let mut added = Vec::with_capacity(toml.directive.len());
                for entry in toml.directive {
                    let directive = self
                        .new_directive(entry, &module.name, &source, &added)
                        .map_err(error)?;
                    added.push(directive);
                }
                self.directives.append(&mut added);
                self.modules.push(Module {
                    name: module.name,
                    source,
                    package: None,
                    url: module.url,
                });
                self.sort();
            }
        }
        Ok(())
    }

    fn patch(&mut self, entry: TomlDirective) -> Result<(), String> {
        let module = entry
            .module
            .as_deref()
            .ok_or_else(|| format!("{}: an overlay entry needs `module`", entry.name))?;
        let id = format!("{module} {}", entry.name);
        let target = self
            .directives
            .iter_mut()
            .find(|d| d.module == module && d.name == entry.name)
            .ok_or_else(|| format!("{id}: no such directive to patch"))?;
        update(target, entry).map_err(|e| format!("{id}: {e}"))
    }

    /// The directive a module file's `entry` defines. `added` holds the file's earlier entries.
    fn new_directive(
        &self, entry: TomlDirective, module: &str, source: &Source, added: &[Directive],
    ) -> Result<Directive, String> {
        let id = format!("{module} {}", entry.name);
        if entry.module.as_deref().is_some_and(|m| m != module) {
            return Err(format!("{id}: `module` differs from the file's [module]"));
        }
        if entry.contexts.as_ref().is_none_or(Vec::is_empty) {
            return Err(format!("{id}: a new directive needs `contexts`"));
        }
        if self
            .directives
            .iter()
            .chain(added)
            .any(|d| d.module == module && d.name == entry.name)
        {
            return Err(format!("{id}: exists already"));
        }
        let mut directive = Directive {
            name:            entry.name.clone(),
            module:          module.to_owned(),
            c_module:        None,
            source:          source.clone(),
            package:         None,
            documented:      true,
            contexts:        ContextSet::EMPTY,
            body:            Body::None,
            arity:           None,
            args:            Vec::new(),
            rest:            None,
            syntax:          Vec::new(),
            default:         None,
            repeatable:      None,
            inherit:         None,
            since:           None,
            package_since:   None,
            deprecated:      None,
            removed:         None,
            package_removed: None,
            doc:             None,
            doc_url:         None,
        };
        update(&mut directive, entry).map_err(|e| format!("{id}: {e}"))?;
        let nginx_deprecation = directive
            .deprecated
            .as_ref()
            .is_some_and(|d| d.since.is_some());
        if matches!(directive.source, Source::ThirdParty(_))
            && (directive.since.is_some() || directive.removed.is_some() || nginx_deprecation)
        {
            // Third-party modules don't follow nginx versions (directive-db.md, "Versions").
            return Err(format!("{id}: a third-party directive has no nginx versions"));
        }
        Ok(directive)
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Overlay,
    Module,
}

/// Sets every field `entry` has on `d`.
fn update(d: &mut Directive, entry: TomlDirective) -> Result<(), String> {
    if let Some(c) = entry.contexts {
        d.contexts = contexts(&c)?;
    }
    if let Some(b) = entry.body {
        d.body = body(Some(b), true)?;
    }
    if let Some(a) = entry.arity {
        d.arity = Some(a.into());
    }
    if let Some(args) = entry.args {
        d.args = args.into_iter().map(ArgKind::from).collect();
    }
    if let Some(rest) = entry.rest {
        d.rest = Some(rest.into());
    }
    if let Some(syntax) = entry.syntax {
        d.syntax = syntax;
    }
    if let Some(default) = entry.default {
        d.default = Some(default);
    }
    if let Some(repeatable) = entry.repeatable {
        d.repeatable = Some(repeatable);
    }
    if let Some(inherit) = entry.inherit {
        d.inherit = Some(inherit);
    }
    if let Some(deprecated) = entry.deprecated {
        d.deprecated = Some(deprecated.into());
    }
    if let Some(doc) = entry.doc {
        d.doc = Some(doc);
    }
    if let Some(doc_url) = entry.doc_url {
        d.doc_url = Some(doc_url);
    }
    // `since` and `removed` are compared with the nginx `version` setting, so a package's
    // directive (njs, nginx-acme, nginx-otel) only takes package versions (A42).
    let package = d.package.is_some();
    for (set, nginx_version) in [
        (entry.since.is_some() || entry.removed.is_some(), true),
        (
            entry.package_since.is_some() || entry.package_removed.is_some(),
            false,
        ),
    ] {
        if set && package == nginx_version {
            return Err(if package {
                "a package's directive takes `package_since`/`package_removed`".to_owned()
            } else {
                "only a package's directive takes `package_since`/`package_removed`".to_owned()
            });
        }
    }
    d.since = entry.since.or(d.since);
    d.removed = entry.removed.or(d.removed);
    d.package_since = entry.package_since.or(d.package_since);
    d.package_removed = entry.package_removed.or(d.package_removed);
    if let Some(Deprecation { since: Some(_), .. }) = &d.deprecated
        && package
    {
        return Err("a package's directive has no nginx `deprecated.since`".to_owned());
    }
    Ok(())
}
