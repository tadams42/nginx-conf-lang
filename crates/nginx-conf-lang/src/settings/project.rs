//! The project settings file, `nginx-conf-lang.toml` or `nginx-conf-lang.json`
//! (`language-server.md`, "Project settings file").
//!
//! This module reads its text, in either format, and says which of several files in one
//! directory is used. Finding the file, and reading it from disk, is the binary's job.
//!
//! - TOML spells every key in kebab-case (`check-paths`, `format.indent-style`). The keys are
//!   renamed to the JSON spelling before the settings are read from the parsed tree, which keeps
//!   the position of every value for the errors.
//! - JSON spells them in camelCase, as the editor's settings do. It allows comments and trailing
//!   commas, as VS Code's `jsonc`, and nothing more: `jsonc-parser`'s JSON5 extensions (single
//!   quotes, hex numbers, missing commas, unquoted keys) are turned off, so the server accepts
//!   exactly the files the editor's schema check accepts.

mod json;
mod toml;

use std::ops::Range;
use std::path::{Path, PathBuf};

use super::Settings;

/// The names of the project settings file, in the order they win when one directory holds more
/// than one: TOML before JSON, the hidden name before the plain one.
pub const FILE_NAMES: [&str; 4] = [
    ".nginx-conf-lang.toml",
    "nginx-conf-lang.toml",
    ".nginx-conf-lang.json",
    "nginx-conf-lang.json",
];

/// A glob matching every one of [`FILE_NAMES`], for file watchers.
pub const FILE_PATTERN: &str = "{.nginx-conf-lang,nginx-conf-lang}.{toml,json}";

/// Whether `name` (a file name, not a path) is one of [`FILE_NAMES`].
#[must_use]
pub fn is_file_name(name: &str) -> bool { FILE_NAMES.contains(&name) }

/// The warning on a settings file that `used`, a settings file in the same directory, wins over.
/// The file itself is not read.
#[must_use]
pub fn shadowed(used: &str) -> Problem {
    Problem {
        range:   0..0,
        level:   Level::Warning,
        message: format!("ignored: {used} in the same directory is used instead"),
    }
}

/// The format of a settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Toml,
    Json,
}

impl Format {
    /// The format a path's extension names, `.toml` or `.json`.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "toml" => Some(Self::Toml),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// `name`, a key in the JSON spelling, as this format spells it.
    #[must_use]
    pub fn spell(self, name: &str) -> String {
        match self {
            Self::Json => name.to_owned(),
            Self::Toml => kebab(name),
        }
    }
}

/// `camelCase` as `kebab-case`.
#[must_use]
pub fn kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The keys of the settings object and of each object in it, in the JSON spelling. The keys of
/// `pathMappings` and `diagnostics.severity` are data (paths, diagnostic codes), not settings,
/// and are never renamed.
const OBJECTS: [(&str, &[&str]); 5] = [
    (
        "",
        &[
            "roots",
            "pathMappings",
            "version",
            "modules",
            "extraDirectives",
            "diagnostics",
            "inlayHints",
            "lints",
            "checkPaths",
            "format",
        ],
    ),
    ("diagnostics", &["disabled", "severity", "workspace"]),
    ("inlayHints", &["closingBrace", "effectiveValues"]),
    ("lints", &["enable"]),
    ("format", &["indentStyle", "indentWidth", "lineWidth"]),
];

/// Whether `setting` (top-level, in the JSON spelling) holds settings of its own, whose keys are
/// spelled as the format spells keys. `pathMappings` doesn't: its keys are data.
fn holds_settings(setting: &str) -> bool {
    OBJECTS
        .iter()
        .any(|(at, _)| !at.is_empty() && *at == setting)
}

/// The editor's keys, which the file ignores, by path in the JSON spelling.
const EDITOR_ONLY: [&str; 2] = ["inlayHints", "diagnostics.workspace"];

/// What a key of a settings object (`object`, a path in the JSON spelling, `""` for the top) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// A setting, by its name in the JSON spelling.
    Setting(&'static str),
    /// A setting in the other format's spelling. It is ignored, with a warning.
    Misspelled(&'static str),
    /// Anything else: ignored, as in the editor's settings, so an older server reads a newer file.
    Unknown,
}

fn key(format: Format, object: &str, name: &str) -> Key {
    let Some((_, keys)) = OBJECTS.iter().find(|(at, _)| *at == object) else {
        return Key::Unknown;
    };
    let other = match format {
        Format::Json => Format::Toml,
        Format::Toml => Format::Json,
    };
    for &setting in *keys {
        if format.spell(setting) == name {
            return Key::Setting(setting);
        }
        if other.spell(setting) == name {
            return Key::Misspelled(setting);
        }
    }
    Key::Unknown
}

/// Checks one key of a settings object at `range` of the text, adding the warnings it earns.
/// Returns the setting's name in the JSON spelling when it is one to read.
fn check_key(
    format: Format, object: &str, name: &str, range: Range<usize>, problems: &mut Vec<Problem>,
) -> Option<&'static str> {
    match key(format, object, name) {
        Key::Setting(setting) => {
            let path = if object.is_empty() {
                setting.to_owned()
            } else {
                format!("{object}.{setting}")
            };
            if EDITOR_ONLY.contains(&path.as_str()) {
                problems.push(Problem {
                    range,
                    level: Level::Warning,
                    message: format!("`{name}` is an editor setting, ignored in this file"),
                });
            }
            Some(setting)
        }
        Key::Misspelled(setting) => {
            let (spelled, language) = match format {
                Format::Toml => (kebab(setting), "TOML"),
                Format::Json => (setting.to_owned(), "JSON"),
            };
            problems.push(Problem {
                range,
                level: Level::Warning,
                message: format!("unknown key `{name}`, ignored: {language} spells it `{spelled}`"),
            });
            None
        }
        Key::Unknown => None,
    }
}

/// What reading a settings file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFile {
    /// The settings, with relative paths resolved and editor-only keys dropped. `None` when the
    /// file has an error: it is then ignored as a whole.
    pub settings: Option<Settings>,
    /// Errors and warnings, in text order.
    pub problems: Vec<Problem>,
}

/// An error or a warning about the file, at a byte range of its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub range:   Range<usize>,
    pub level:   Level,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Warning,
    Error,
}

impl ProjectFile {
    /// The worst problem's level, `None` when there is none.
    #[must_use]
    pub fn level(&self) -> Option<Level> { self.problems.iter().map(|p| p.level).max() }
}

/// Reads the text of a settings file held in directory `dir`.
///
/// A file with no value at all (empty, or only comments) sets nothing. Relative paths in
/// `roots`, `extraDirectives` and the values of `pathMappings` are resolved against `dir`. The
/// keys of `pathMappings` are deployed prefixes and stay as written. Editor-only keys, and
/// settings spelled as the other format spells them, get a warning and are dropped.
#[must_use]
pub fn read(text: &str, dir: &Path, format: Format) -> ProjectFile {
    let read = match format {
        Format::Json => json::read(text),
        Format::Toml => toml::read(text),
    };
    let (mut settings, mut problems) = match read {
        Ok(read) => read,
        Err(error) => {
            return ProjectFile {
                settings: None,
                problems: vec![error],
            };
        }
    };
    settings.inlay_hints = super::InlayHintSettings::default();
    settings.diagnostics.workspace = None;

    let resolve = |path: String| resolve(dir, path);
    settings.roots = settings.roots.map(|r| r.into_iter().map(resolve).collect());
    settings.extra_directives = settings
        .extra_directives
        .map(|e| e.into_iter().map(resolve).collect());
    settings.path_mappings = settings.path_mappings.map(|mappings| {
        mappings
            .into_iter()
            .map(|(deployed, local)| (deployed, resolve(local)))
            .collect()
    });

    problems.sort_by_key(|p| p.range.start);
    ProjectFile {
        settings: Some(settings),
        problems,
    }
}

/// An error at `range`, which makes the file be ignored.
fn error(range: Range<usize>, message: String) -> Problem {
    Problem {
        range,
        level: Level::Error,
        message,
    }
}

/// `path` resolved against `dir`, without `.` components. An absolute path stays as it is.
fn resolve(dir: &Path, path: String) -> String {
    if Path::new(&path).is_absolute() {
        return path;
    }
    let joined: PathBuf = dir.join(&path).components().collect();
    joined.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::db::Version;

    fn dir() -> PathBuf { Path::new("/srv/project").to_path_buf() }

    fn problems(text: &str) -> Vec<(String, Level, String)> {
        read(text, &dir(), Format::Json)
            .problems
            .into_iter()
            .map(|p| (text[p.range].to_owned(), p.level, p.message))
            .collect()
    }

    #[test]
    fn comments_and_trailing_commas_are_allowed() {
        let file = read(
            r#"{
              // why
              "version": "1.26", /* the server */
              "modules": ["lua",],
            }"#,
            &dir(),
            Format::Json,
        );
        assert_eq!(file.problems, []);
        let settings = file.settings.unwrap();
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
        assert_eq!(settings.modules, Some(vec!["lua".to_owned()]));
    }

    #[test]
    fn json5_extensions_are_errors() {
        for text in [
            r#"{ 'version': "1.26" }"#,
            r#"{ version: "1.26" }"#,
            r#"{ "roots": ["a" "b"] }"#,
            r#"{ "checkPaths": true "version": "1.26" }"#,
        ] {
            let file = read(text, &dir(), Format::Json);
            assert_eq!(file.settings, None, "{text}");
            assert_eq!(file.level(), Some(Level::Error), "{text}");
        }
    }

    #[test]
    fn empty_file_sets_nothing() {
        for text in ["", "  \n", "// nothing yet\n"] {
            let file = read(text, &dir(), Format::Json);
            assert_eq!(file.settings, Some(Settings::default()), "{text:?}");
            assert_eq!(file.problems, [], "{text:?}");
        }
    }

    #[test]
    fn syntax_errors_are_placed() {
        // A missing comma is reported where it is missing, after the value.
        let text = "{\n  \"version\": \"1.26\"\n  \"roots\": []\n}";
        let file = read(text, &dir(), Format::Json);
        assert_eq!(file.settings, None);
        let after = text.find("\"1.26\"").unwrap() + "\"1.26\"".len();
        assert_eq!(file.problems.len(), 1, "{:?}", file.problems);
        assert_eq!(file.problems[0].range, after..after);
        assert_eq!(file.problems[0].level, Level::Error);
        assert_eq!(file.problems[0].message, "Expected comma");
    }

    #[test]
    fn type_errors_are_placed_on_the_value() {
        let found = problems(r#"{ "version": "1.26", "roots": "nginx.conf" }"#);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "\"nginx.conf\"");
        assert!(found[0].2.contains("invalid type"), "{}", found[0].2);

        let found = problems(r#"{ "diagnostics": { "severity": { "bom": "fatal" } } }"#);
        assert_eq!(found[0].0, "\"fatal\"");
        assert!(found[0].2.contains("unknown variant"), "{}", found[0].2);

        let found = problems(r#"{ "version": "one" }"#);
        assert_eq!(found[0].0, "\"one\"");

        let found = problems(r#"{ "format": { "indentStyle": "tab", "lineWidth": 400 } }"#);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "400");
        assert_eq!(found[0].2, "400 is out of range, expected 40 to 320");

        let found = problems("[]");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1, Level::Error);
    }

    #[test]
    fn editor_only_keys_warn_and_are_dropped() {
        let text = r#"{
            "inlayHints": { "closingBrace": false },
            "diagnostics": { "workspace": false, "disabled": ["bom"] },
            "version": "1.26",
        }"#;
        let file = read(text, &dir(), Format::Json);
        let warned: Vec<_> = file
            .problems
            .iter()
            .map(|p| &text[p.range.clone()])
            .collect();
        assert_eq!(warned, ["\"inlayHints\"", "\"workspace\""]);
        assert_eq!(file.level(), Some(Level::Warning));
        let settings = file.settings.unwrap();
        assert_eq!(settings.inlay_hints, super::super::InlayHintSettings::default());
        assert_eq!(settings.diagnostics.workspace, None);
        assert!(!settings.is_enabled("bom"));
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
        // `null` sets nothing: no warning.
        let nulls = read(
            r#"{ "inlayHints": null, "diagnostics": { "workspace": null } }"#,
            &dir(),
            Format::Json,
        );
        assert_eq!(nulls.problems, []);
    }

    /// The schema's `integer` accepts `4.0`, so the file does too (D62).
    #[test]
    fn whole_numbers_written_with_a_fraction_are_read() {
        let file = read(
            r#"{ "format": { "indentWidth": 4.0, "lineWidth": 80.0 } }"#,
            &dir(),
            Format::Json,
        );
        assert_eq!(file.problems, []);
        let options = file.settings.unwrap().format.options();
        assert_eq!((options.indent_width, options.line_width), (4, 80));
        let half = read(r#"{ "format": { "indentWidth": 4.5 } }"#, &dir(), Format::Json);
        assert_eq!(half.level(), Some(Level::Error));
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let file = read(r#"{ "$schema": "x", "somethingNew": 1 }"#, &dir(), Format::Json);
        assert_eq!(file.problems, []);
        assert_eq!(file.settings, Some(Settings::default()));
    }

    #[test]
    fn relative_paths_resolve_against_the_directory() {
        let file = read(
            r#"{
              "roots": ["deploy/nginx.conf", "./b.conf", "../c.conf", "/etc/nginx/nginx.conf"],
              "pathMappings": { "/etc/nginx": "deploy/nginx", "srv": "/srv/www" },
              "extraDirectives": ["modules/x.toml"],
            }"#,
            &dir(),
            Format::Json,
        );
        let settings = file.settings.unwrap();
        assert_eq!(
            settings.roots.unwrap(),
            [
                "/srv/project/deploy/nginx.conf",
                "/srv/project/b.conf",
                "/srv/project/../c.conf",
                "/etc/nginx/nginx.conf",
            ]
        );
        let mappings: BTreeMap<_, _> = [
            ("/etc/nginx".to_owned(), "/srv/project/deploy/nginx".to_owned()),
            ("srv".to_owned(), "/srv/www".to_owned()),
        ]
        .into();
        assert_eq!(settings.path_mappings.unwrap(), mappings);
        assert_eq!(settings.extra_directives.unwrap(), ["/srv/project/modules/x.toml"]);
    }

    fn toml_problems(text: &str) -> Vec<(String, Level, String)> {
        read(text, &dir(), Format::Toml)
            .problems
            .into_iter()
            .map(|p| (text[p.range].to_owned(), p.level, p.message))
            .collect()
    }

    #[test]
    fn toml_reads_kebab_case_keys() {
        let file = read(
            r#"#:schema ./nginx-conf-lang.toml.schema.json
            roots = ["deploy/nginx.conf"]
            version = "1.26"
            modules = ["lua", "headers-more"]
            extra-directives = ["modules/x.toml"]
            check-paths = true

            [path-mappings]
            "/etc/nginx-staging" = "deploy/nginx"

            [diagnostics]
            disabled = ["if-in-location"]
            severity = { unknown-directive = "warning" }

            [lints]
            enable = false

            [format]
            indent-style = "tab"
            indent-width = 8
            line-width = 120
            "#,
            &dir(),
            Format::Toml,
        );
        assert_eq!(file.problems, []);
        let settings = file.settings.unwrap();
        assert_eq!(settings.roots.clone().unwrap(), ["/srv/project/deploy/nginx.conf"]);
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
        assert_eq!(settings.modules.clone().unwrap(), ["lua", "headers-more"]);
        assert_eq!(
            settings.extra_directives.clone().unwrap(),
            ["/srv/project/modules/x.toml"]
        );
        assert_eq!(settings.check_paths, Some(true));
        let mappings: BTreeMap<_, _> = [(
            "/etc/nginx-staging".to_owned(),
            "/srv/project/deploy/nginx".to_owned(),
        )]
        .into();
        assert_eq!(settings.path_mappings.as_ref(), Some(&mappings));
        assert!(!settings.is_enabled("if-in-location"));
        assert_eq!(
            settings.severity("unknown-directive"),
            Some(super::super::Severity::Warning)
        );
        assert_eq!(settings.lints.enable, Some(false));
        let options = settings.format.options();
        assert_eq!(options.indent_style, crate::fmt::IndentStyle::Tab);
        assert_eq!((options.indent_width, options.line_width), (8, 120));
    }

    #[test]
    fn toml_empty_file_sets_nothing() {
        for text in ["", "\n", "# nothing yet\n"] {
            let file = read(text, &dir(), Format::Toml);
            assert_eq!(file.settings, Some(Settings::default()), "{text:?}");
            assert_eq!(file.problems, [], "{text:?}");
        }
    }

    #[test]
    fn toml_errors_are_placed() {
        let text = "version = \"1.26\"\nroots = [\n";
        let file = read(text, &dir(), Format::Toml);
        assert_eq!(file.settings, None);
        assert_eq!(file.level(), Some(Level::Error));

        let found = toml_problems("version = \"1.26\"\nroots = \"nginx.conf\"\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "\"nginx.conf\"");
        assert_eq!(found[0].1, Level::Error);

        let found = toml_problems("[diagnostics.severity]\nbom = \"fatal\"\n");
        assert_eq!(found[0].0, "\"fatal\"");
        assert!(found[0].2.contains("unknown variant"), "{}", found[0].2);

        let found = toml_problems("[format]\nindent-style = \"tab\"\nline-width = 400\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "400");
        assert_eq!(found[0].2, "400 is out of range, expected 40 to 320");
    }

    #[test]
    fn toml_editor_only_keys_warn_and_are_dropped() {
        let text = "version = \"1.26\"\n\
                    inlay-hints = { closing-brace = false }\n\
                    [diagnostics]\nworkspace = false\ndisabled = [\"bom\"]\n";
        let found = toml_problems(text);
        let warned: Vec<_> = found.iter().map(|p| (p.0.as_str(), p.1)).collect();
        assert_eq!(
            warned,
            [
                ("inlay-hints", Level::Warning),
                ("workspace", Level::Warning)
            ]
        );
        let settings = read(text, &dir(), Format::Toml).settings.unwrap();
        assert_eq!(settings.inlay_hints, super::super::InlayHintSettings::default());
        assert_eq!(settings.diagnostics.workspace, None);
        assert!(!settings.is_enabled("bom"));
    }

    /// Each format reads only its own spelling. The other one warns, instead of being silently
    /// ignored as an unknown key is.
    #[test]
    fn the_other_spelling_warns_and_is_ignored() {
        let text = "checkPaths = true\n[format]\nindentWidth = 2\n";
        let file = read(text, &dir(), Format::Toml);
        let warned: Vec<_> = file
            .problems
            .iter()
            .map(|p| &text[p.range.clone()])
            .collect();
        assert_eq!(warned, ["checkPaths", "indentWidth"]);
        assert_eq!(
            file.problems[0].message,
            "unknown key `checkPaths`, ignored: TOML spells it `check-paths`"
        );
        assert_eq!(file.settings, Some(Settings::default()));

        let text = r#"{ "check-paths": true, "format": { "indent-width": 2 } }"#;
        let file = read(text, &dir(), Format::Json);
        let warned: Vec<_> = file
            .problems
            .iter()
            .map(|p| &text[p.range.clone()])
            .collect();
        assert_eq!(warned, ["\"check-paths\"", "\"indent-width\""]);
        assert_eq!(
            file.problems[0].message,
            "unknown key `check-paths`, ignored: JSON spells it `checkPaths`"
        );
        assert_eq!(file.settings, Some(Settings::default()));
    }

    #[test]
    fn toml_unknown_keys_are_ignored() {
        let file = read("\"$schema\" = \"x\"\nsomething-new = 1\n", &dir(), Format::Toml);
        assert_eq!(file.problems, []);
        assert_eq!(file.settings, Some(Settings::default()));
    }

    /// `OBJECTS` lists every key the schema has, so no setting is dropped as unknown.
    #[test]
    fn every_key_of_the_schema_is_known() {
        let schema = super::super::schema(Format::Json);
        let mut objects = vec![("", &schema["properties"])];
        for (name, definition) in [
            ("diagnostics", "DiagnosticsSettings"),
            ("lints", "LintSettings"),
            ("format", "FormatSettings"),
        ] {
            objects.push((name, &schema["definitions"][definition]["properties"]));
        }
        for (object, properties) in objects {
            for name in properties.as_object().unwrap().keys() {
                if name == "$schema" {
                    continue;
                }
                assert!(
                    matches!(key(Format::Json, object, name), Key::Setting(_)),
                    "{object}.{name}"
                );
            }
        }
    }

    #[test]
    fn file_names_and_formats() {
        assert!(FILE_NAMES.iter().all(|name| is_file_name(name)));
        assert!(!is_file_name("nginx-conf.json"));
        assert_eq!(Format::of(Path::new("a/.nginx-conf-lang.toml")), Some(Format::Toml));
        assert_eq!(Format::of(Path::new("nginx-conf-lang.json")), Some(Format::Json));
        assert_eq!(Format::of(Path::new("settings.yaml")), None);
        assert_eq!(kebab("extraDirectives"), "extra-directives");
    }
}
