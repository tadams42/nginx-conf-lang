//! The project settings file, `.nginx-conf-lang.toml` (`language-server.md`, "Project settings
//! file").
//!
//! This module reads its text. Finding the file, and reading it from disk, is the binary's job.
//!
//! The file spells every key in kebab-case (`check-paths`, `format.indent-style`). The keys are
//! renamed to the editor's camelCase spelling, which the settings are deserialized in, before the
//! settings are read from the parsed tree, which keeps the position of every value for the
//! errors.

mod toml;

use std::ops::Range;
use std::path::{Path, PathBuf};

use super::Settings;

/// The name of the project settings file (A132). No other name is read.
pub const FILE_NAME: &str = ".nginx-conf-lang.toml";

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

/// The keys of the settings object and of each object in it, in the editor's camelCase spelling.
/// The keys of `pathMappings` and `diagnostics.severity` are data (paths, diagnostic codes), not
/// settings, and are never renamed.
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

/// Whether `setting` (top-level, in camelCase) holds settings of its own, whose keys are spelled
/// in kebab-case. `pathMappings` doesn't: its keys are data.
fn holds_settings(setting: &str) -> bool {
    OBJECTS
        .iter()
        .any(|(at, _)| !at.is_empty() && *at == setting)
}

/// The editor's keys, which the file ignores, by path in camelCase.
const EDITOR_ONLY: [&str; 2] = ["inlayHints", "diagnostics.workspace"];

/// What a key of a settings object (`object`, a path in camelCase, `""` for the top) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    /// A setting, by its name in camelCase.
    Setting(&'static str),
    /// A setting in the editor's camelCase spelling, pasted from its settings. It is ignored,
    /// with a warning (D103).
    Misspelled(&'static str),
    /// Anything else: ignored, as in the editor's settings, so an older server reads a newer file.
    Unknown,
}

fn key(object: &str, name: &str) -> Key {
    let Some((_, keys)) = OBJECTS.iter().find(|(at, _)| *at == object) else {
        return Key::Unknown;
    };
    for &setting in *keys {
        if kebab(setting) == name {
            return Key::Setting(setting);
        }
        if setting == name {
            return Key::Misspelled(setting);
        }
    }
    Key::Unknown
}

/// Checks one key of a settings object at `range` of the text, adding the warnings it earns.
/// Returns the setting's name in camelCase when it is one to read.
fn check_key(
    object: &str, name: &str, range: Range<usize>, problems: &mut Vec<Problem>,
) -> Option<&'static str> {
    match key(object, name) {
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
            problems.push(Problem {
                range,
                level: Level::Warning,
                message: format!(
                    "unknown key `{name}`, ignored: TOML spells it `{}`",
                    kebab(setting)
                ),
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
    /// The range of each entry of `roots`, in the order of [`Settings::roots`], so a warning
    /// about one can be put on it.
    pub roots_at: Vec<Range<usize>>,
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

/// Reads the TOML text of a settings file held in directory `dir`.
///
/// A file with no value at all (empty, or only comments) sets nothing. Relative paths in
/// `roots`, `extraDirectives` and the values of `pathMappings` are resolved against `dir`. The
/// keys of `pathMappings` are deployed prefixes and stay as written. Editor-only keys, and
/// settings spelled in the editor's camelCase, get a warning and are dropped.
#[must_use]
pub fn read(text: &str, dir: &Path) -> ProjectFile {
    let (mut settings, mut problems, roots_at) = match toml::read(text) {
        Ok(read) => read,
        Err(error) => {
            return ProjectFile {
                settings: None,
                problems: vec![error],
                roots_at: Vec::new(),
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
        roots_at,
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
        read(text, &dir())
            .problems
            .into_iter()
            .map(|p| (text[p.range].to_owned(), p.level, p.message))
            .collect()
    }

    #[test]
    fn reads_kebab_case_keys() {
        let text = r#"#:schema ./nginx-conf-lang.toml.schema.json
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
            "#;
        let file = read(text, &dir());
        assert_eq!(file.problems, []);
        // Where each `roots` entry is, for a warning about it.
        let text_of = |range: &Range<usize>| &text[range.clone()];
        assert_eq!(
            file.roots_at.iter().map(text_of).collect::<Vec<_>>(),
            ["\"deploy/nginx.conf\""]
        );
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
    fn empty_file_sets_nothing() {
        for text in ["", "\n", "# nothing yet\n"] {
            let file = read(text, &dir());
            assert_eq!(file.settings, Some(Settings::default()), "{text:?}");
            assert_eq!(file.problems, [], "{text:?}");
        }
    }

    #[test]
    fn errors_are_placed() {
        let text = "version = \"1.26\"\nroots = [\n";
        let file = read(text, &dir());
        assert_eq!(file.settings, None);
        assert_eq!(file.level(), Some(Level::Error));

        let found = problems("version = \"1.26\"\nroots = \"nginx.conf\"\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "\"nginx.conf\"");
        assert_eq!(found[0].1, Level::Error);

        let found = problems("[diagnostics.severity]\nbom = \"fatal\"\n");
        assert_eq!(found[0].0, "\"fatal\"");
        assert!(found[0].2.contains("unknown variant"), "{}", found[0].2);

        let found = problems("version = \"one\"\n");
        assert_eq!(found[0].0, "\"one\"");

        let found = problems("[format]\nindent-style = \"tab\"\nline-width = 400\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "400");
        assert_eq!(found[0].2, "400 is out of range, expected 40 to 320");
    }

    #[test]
    fn editor_only_keys_warn_and_are_dropped() {
        let text = "version = \"1.26\"\n\
                    inlay-hints = { closing-brace = false }\n\
                    [diagnostics]\nworkspace = false\ndisabled = [\"bom\"]\n";
        let found = problems(text);
        let warned: Vec<_> = found.iter().map(|p| (p.0.as_str(), p.1)).collect();
        assert_eq!(
            warned,
            [
                ("inlay-hints", Level::Warning),
                ("workspace", Level::Warning)
            ]
        );
        let settings = read(text, &dir()).settings.unwrap();
        assert_eq!(settings.inlay_hints, super::super::InlayHintSettings::default());
        assert_eq!(settings.diagnostics.workspace, None);
        assert!(!settings.is_enabled("bom"));
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
    }

    /// The schema's `integer` accepts `4.0`, so the file does too (D62).
    #[test]
    fn whole_numbers_written_with_a_fraction_are_read() {
        let file = read("[format]\nindent-width = 4.0\nline-width = 80.0\n", &dir());
        assert_eq!(file.problems, []);
        let options = file.settings.unwrap().format.options();
        assert_eq!((options.indent_width, options.line_width), (4, 80));
        let half = read("[format]\nindent-width = 4.5\n", &dir());
        assert_eq!(half.level(), Some(Level::Error));
    }

    /// A setting in the editor's camelCase, pasted from its settings, warns instead of being
    /// silently ignored as an unknown key is (D103).
    #[test]
    fn camel_case_warns_and_is_ignored() {
        let text = "checkPaths = true\n[format]\nindentWidth = 2\n";
        let file = read(text, &dir());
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
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let file = read("\"$schema\" = \"x\"\nsomething-new = 1\n", &dir());
        assert_eq!(file.problems, []);
        assert_eq!(file.settings, Some(Settings::default()));
    }

    #[test]
    fn relative_paths_resolve_against_the_directory() {
        let file = read(
            r#"
            roots = ["deploy/nginx.conf", "./b.conf", "../c.conf", "/etc/nginx/nginx.conf"]
            extra-directives = ["modules/x.toml"]
            path-mappings = { "/etc/nginx" = "deploy/nginx", srv = "/srv/www" }
            "#,
            &dir(),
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

    /// `OBJECTS` lists every key the schema has, so no setting is dropped as unknown.
    #[test]
    fn every_key_of_the_schema_is_known() {
        let schema = super::super::schema();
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
                assert!(matches!(key(object, name), Key::Setting(_)), "{object}.{name}");
            }
        }
    }

    #[test]
    fn kebab_case() {
        assert_eq!(kebab("extraDirectives"), "extra-directives");
        assert_eq!(kebab("roots"), "roots");
    }
}
