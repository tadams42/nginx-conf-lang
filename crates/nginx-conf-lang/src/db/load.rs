//! Reading `nginx.json` and merging the TOML files into it.
//!
//! Two kinds of TOML files share one schema (`directive-db.md`, "Overlays and module files"):
//!
//! - an **overlay** patches entries that already exist. An entry naming a `(module, name)` that
//!   doesn't exist is an error, which catches typos and entries a regeneration made stale.
//! - a **module file** adds the directives of one module that `nginx.json` doesn't have (a
//!   third-party module, later the user's `extraDirectives`). Redefining an entry is an error.

use std::collections::BTreeMap;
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
    pub file:      String,
    /// The entry the problem is in, as `<module> <name>` (just `<name>` for an overlay entry
    /// without `module`), if it is in one.
    pub directive: Option<String>,
    pub message:   String,
}

impl LoadError {
    fn new(file: &str, message: impl Into<String>) -> Self {
        Self {
            file:      file.to_owned(),
            directive: None,
            message:   message.into(),
        }
    }

    fn in_entry(file: &str, entry: EntryError) -> Self {
        Self {
            file:      file.to_owned(),
            directive: Some(entry.directive),
            message:   entry.message,
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.directive {
            Some(directive) => write!(f, "{}: {directive}: {}", self.file, self.message),
            None => write!(f, "{}: {}", self.file, self.message),
        }
    }
}

impl std::error::Error for LoadError {}

/// A problem with one directive entry, before the file it is in is known.
struct EntryError {
    /// `<module> <name>`.
    directive: String,
    message:   String,
}

impl EntryError {
    fn new(directive: &str, message: impl Into<String>) -> Self {
        Self {
            directive: directive.to_owned(),
            message:   message.into(),
        }
    }
}

/// The inputs a [`Database`] is built from: `nginx.json`, then the overlays applied in order,
/// then the module files added in order.
#[derive(Debug, Clone, Copy)]
pub struct Sources<'a> {
    pub json:     &'a str,
    pub overlays: &'a [DataFile<'a>],
    pub modules:  &'a [DataFile<'a>],
}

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

fn body(data: Option<BodyData>, block: bool) -> Result<Body, String> {
    Ok(match data {
        None if block => Body::Unknown,
        Some(BodyData::None) | None => Body::None,
        Some(BodyData::Directives { contexts: c }) => Body::Directives(ContextSet::from_names(&c)?),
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
    /// Embedded variables the documentation leaves out. Overlays only.
    #[serde(default)]
    variable:  Vec<TomlVariable>,
}

/// An embedded variable an overlay adds to a module.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlVariable {
    module:  String,
    name:    String,
    /// Why the entry exists. Not loaded.
    #[serde(rename = "note")]
    _note:   Option<IgnoredAny>,
    #[serde(default)]
    prefix:  bool,
    doc:     Option<String>,
    doc_url: Option<String>,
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

/// The argument kinds of nginx's slot handlers, by the `arg` that `gen-db` records for a
/// directive's C handler. `cargo xtask draft-module` reads the same table.
const HANDLER_ARGS: &str = include_str!("../../data/handler-args.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandlerArgs {
    #[serde(default)]
    args: Vec<ArgData>,
    rest: Option<ArgData>,
}

/// `(args, rest)` by handler `arg`. An empty [`ArgKind::Enum`] takes the handler's values.
type HandlerKinds = BTreeMap<String, (Vec<ArgKind>, Option<ArgKind>)>;

fn handler_kinds() -> Result<HandlerKinds, String> {
    let table: BTreeMap<String, HandlerArgs> =
        toml::from_str(HANDLER_ARGS).map_err(|e| e.to_string())?;
    Ok(table
        .into_iter()
        .map(|(arg, h)| {
            let args = h.args.into_iter().map(ArgKind::from).collect();
            (arg, (args, h.rest.map(ArgKind::from)))
        })
        .collect())
}

/// The argument kinds of a directive whose C handler `gen-db` recorded as `arg`.
fn args_of_handler(
    kinds: &HandlerKinds, arg: Option<&str>, values: Option<Vec<String>>,
) -> (Vec<ArgKind>, Option<ArgKind>) {
    let Some((args, rest)) = arg.and_then(|arg| kinds.get(arg)) else {
        return (Vec::new(), None);
    };
    let values = values.unwrap_or_default();
    let fill = |kind: &ArgKind| {
        match kind {
            ArgKind::Enum(v) if v.is_empty() => ArgKind::Enum(values.clone()),
            kind => kind.clone(),
        }
    };
    (args.iter().map(fill).collect(), rest.as_ref().map(fill))
}

impl Database {
    /// Builds the database from `sources`.
    ///
    /// # Errors
    ///
    /// The first problem found, in `nginx.json` or a TOML file.
    pub fn from_sources(sources: &Sources<'_>) -> Result<Self, LoadError> {
        let mut db = Self::from_json(sources.json)?;
        for file in sources.overlays {
            db.apply(file, FileKind::Overlay)?;
        }
        for file in sources.modules {
            db.apply(file, FileKind::Module)?;
        }
        Ok(db)
    }

    /// Adds the directives of a module file, the way `extraDirectives` files are read.
    ///
    /// # Errors
    ///
    /// The file is not valid, or redefines a directive or module that exists.
    pub fn add_module_file(&mut self, file: &DataFile<'_>) -> Result<(), LoadError> {
        self.apply(file, FileKind::Module)
    }

    fn from_json(json: &str) -> Result<Self, LoadError> {
        const FILE: &str = "nginx.json";
        let kinds = handler_kinds().map_err(|e| LoadError::new("handler-args.toml", e))?;
        let raw: JsonDb =
            serde_json::from_str(json).map_err(|e| LoadError::new(FILE, e.to_string()))?;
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
                let at = |message| LoadError::in_entry(FILE, EntryError::new(&id, message));
                let (args, rest) = args_of_handler(&kinds, d.arg.as_deref(), d.values);
                Ok(Directive {
                    contexts: ContextSet::from_names(&d.contexts).map_err(at)?,
                    body: body(d.body, d.block).map_err(at)?,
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
            .collect::<Result<Vec<_>, LoadError>>()?;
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
        self.variables
            .sort_by(|a, b| (&a.name, &a.module).cmp(&(&b.name, &b.module)));
    }

    fn apply(&mut self, file: &DataFile<'_>, kind: FileKind) -> Result<(), LoadError> {
        let error = |message: String| LoadError::new(file.path, message);
        let in_entry = |entry| LoadError::in_entry(file.path, entry);
        let toml: TomlFile = toml::from_str(file.text).map_err(|e| error(e.to_string()))?;
        match kind {
            FileKind::Overlay => {
                if toml.module.is_some() {
                    return Err(error("an overlay has no [module] table".to_owned()));
                }
                for entry in toml.directive {
                    self.patch(entry).map_err(in_entry)?;
                }
                for entry in toml.variable {
                    self.add_variable(entry).map_err(in_entry)?;
                }
            }
            FileKind::Module => {
                let module = toml
                    .module
                    .ok_or_else(|| error("a module file needs a [module] table".to_owned()))?;
                if !toml.variable.is_empty() {
                    return Err(error("a module file has no [[variable]] entries".to_owned()));
                }
                if self.module(&module.name).is_some() {
                    return Err(error(format!("module {} exists already", module.name)));
                }
                let source = Source::ThirdParty(module.project);
                // Built on the side, so a file that fails partway leaves the database as it was.
                let mut added = Vec::with_capacity(toml.directive.len());
                for entry in toml.directive {
                    let directive = self
                        .new_directive(entry, &module.name, &source, &added)
                        .map_err(in_entry)?;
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

    /// Adds the variable an overlay's `entry` describes to an existing module.
    fn add_variable(&mut self, entry: TomlVariable) -> Result<(), EntryError> {
        let id = format!("{} ${}", entry.module, entry.name);
        let source = self
            .directives
            .iter()
            .find(|d| d.module == entry.module)
            .map(|d| d.source.clone())
            .ok_or_else(|| EntryError::new(&id, "no such module"))?;
        if self
            .variables
            .iter()
            .any(|v| v.module == entry.module && v.name == entry.name)
        {
            return Err(EntryError::new(&id, "exists already"));
        }
        self.variables.push(Variable {
            name: entry.name,
            module: entry.module,
            source,
            package: None,
            prefix: entry.prefix,
            doc: entry.doc,
            doc_url: entry.doc_url,
        });
        self.sort();
        Ok(())
    }

    fn patch(&mut self, entry: TomlDirective) -> Result<(), EntryError> {
        let module = entry
            .module
            .as_deref()
            .ok_or_else(|| EntryError::new(&entry.name, "an overlay entry needs `module`"))?;
        let id = format!("{module} {}", entry.name);
        let target = self
            .directives
            .iter_mut()
            .find(|d| d.module == module && d.name == entry.name)
            .ok_or_else(|| EntryError::new(&id, "no such directive to patch"))?;
        update(target, entry).map_err(|message| EntryError::new(&id, message))
    }

    /// The directive a module file's `entry` defines. `added` holds the file's earlier entries.
    fn new_directive(
        &self, entry: TomlDirective, module: &str, source: &Source, added: &[Directive],
    ) -> Result<Directive, EntryError> {
        let id = format!("{module} {}", entry.name);
        let error = |message: &str| EntryError::new(&id, message);
        if entry.module.as_deref().is_some_and(|m| m != module) {
            return Err(error("`module` differs from the file's [module]"));
        }
        if entry.contexts.as_ref().is_none_or(Vec::is_empty) {
            return Err(error("a new directive needs `contexts`"));
        }
        if self
            .directives
            .iter()
            .chain(added)
            .any(|d| d.module == module && d.name == entry.name)
        {
            return Err(error("exists already"));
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
        update(&mut directive, entry).map_err(|message| EntryError::new(&id, message))?;
        let nginx_deprecation = directive
            .deprecated
            .as_ref()
            .is_some_and(|d| d.since.is_some());
        if matches!(directive.source, Source::ThirdParty(_))
            && (directive.since.is_some() || directive.removed.is_some() || nginx_deprecation)
        {
            // Third-party modules don't follow nginx versions (directive-db.md, "Versions").
            return Err(error("a third-party directive has no nginx versions"));
        }
        Ok(directive)
    }
}

#[derive(Clone, Copy)]
enum FileKind {
    Overlay,
    Module,
}

/// Sets every field `entry` has on `d`.
fn update(d: &mut Directive, entry: TomlDirective) -> Result<(), String> {
    if let Some(c) = entry.contexts {
        d.contexts = ContextSet::from_names(&c)?;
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
