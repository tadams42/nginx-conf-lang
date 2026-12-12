//! The project settings file, `nginx-conf.json` (`language-server.md`, "Project settings file").
//!
//! This module reads its text. Finding the file, and reading it from disk, is the binary's job.
//! The format is JSON with comments and trailing commas, as VS Code's `jsonc`, and nothing more:
//! `jsonc-parser`'s JSON5 extensions (single quotes, hex numbers, missing commas, unquoted keys)
//! are turned off, so the server accepts exactly the files the editor's schema check accepts.

use std::ops::Range;
use std::path::{Path, PathBuf};

use jsonc_parser::ast::{ObjectProp, Value};
use jsonc_parser::common::Ranged as _;
use jsonc_parser::{CollectOptions, ParseOptions};

use super::Settings;

/// The name of the project settings file.
pub const FILE_NAME: &str = "nginx-conf.json";

/// What reading `nginx-conf.json` found.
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

/// JSON with comments and trailing commas, nothing else.
fn options() -> ParseOptions {
    ParseOptions {
        allow_comments:                    true,
        allow_trailing_commas:             true,
        allow_loose_object_property_names: false,
        allow_missing_commas:              false,
        allow_single_quoted_strings:       false,
        allow_hexadecimal_numbers:         false,
        allow_unary_plus_numbers:          false,
        allow_bare_decimal_point_numbers:  false,
        allow_non_finite_numbers:          false,
        allow_extended_string_escapes:     false,
    }
}

/// Reads the text of an `nginx-conf.json` held in directory `dir`.
///
/// A file with no value at all (empty, or only comments) sets nothing. Relative paths in
/// `roots`, `extraDirectives` and the values of `pathMappings` are resolved against `dir`. The
/// keys of `pathMappings` are deployed prefixes and stay as written. Editor-only keys get a
/// warning and are dropped.
#[must_use]
pub fn read(text: &str, dir: &Path) -> ProjectFile {
    let error = |error: &jsonc_parser::errors::ParseError| {
        let range = error.range();
        ProjectFile {
            settings: None,
            problems: vec![Problem {
                range:   range.start..range.end,
                level:   Level::Error,
                message: error.kind().to_string(),
            }],
        }
    };
    let options = options();
    let ast = match jsonc_parser::parse_to_ast(text, &CollectOptions::default(), &options) {
        Ok(ast) => ast,
        Err(e) => return error(&e),
    };
    let Some(root) = ast.value else {
        return ProjectFile {
            settings: Some(Settings::default()),
            problems: Vec::new(),
        };
    };
    let mut settings: Settings = match jsonc_parser::parse_to_serde_value(text, &options) {
        Ok(settings) => settings,
        Err(e) => return error(&e),
    };

    let mut problems = Vec::new();
    let mut editor_only = |prop: &ObjectProp<'_>, key: &str| {
        let range = prop.name.range();
        problems.push(Problem {
            range:   range.start..range.end,
            level:   Level::Warning,
            message: format!("`{key}` is an editor setting, ignored in {FILE_NAME}"),
        });
    };
    if let Value::Object(object) = &root {
        for prop in &object.properties {
            // `null` sets nothing, so it ignores nothing.
            match (prop.name.as_str(), &prop.value) {
                (_, Value::NullKeyword(_)) => {}
                ("inlayHints", _) => editor_only(prop, "inlayHints"),
                ("diagnostics", Value::Object(diagnostics)) => {
                    for inner in &diagnostics.properties {
                        let null = matches!(inner.value, Value::NullKeyword(_));
                        if inner.name.as_str() == "workspace" && !null {
                            editor_only(inner, "diagnostics.workspace");
                        }
                    }
                }
                _ => {}
            }
        }
    }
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
    fn comments_and_trailing_commas_are_allowed() {
        let file = read(
            r#"{
              // why
              "version": "1.26", /* the server */
              "modules": ["lua",],
            }"#,
            &dir(),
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
            let file = read(text, &dir());
            assert_eq!(file.settings, None, "{text}");
            assert_eq!(file.level(), Some(Level::Error), "{text}");
        }
    }

    #[test]
    fn empty_file_sets_nothing() {
        for text in ["", "  \n", "// nothing yet\n"] {
            let file = read(text, &dir());
            assert_eq!(file.settings, Some(Settings::default()), "{text:?}");
            assert_eq!(file.problems, [], "{text:?}");
        }
    }

    #[test]
    fn syntax_errors_are_placed() {
        // A missing comma is reported where it is missing, after the value.
        let text = "{\n  \"version\": \"1.26\"\n  \"roots\": []\n}";
        let file = read(text, &dir());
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
        let file = read(text, &dir());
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
        );
        assert_eq!(nulls.problems, []);
    }

    /// The schema's `integer` accepts `4.0`, so the file does too (D62).
    #[test]
    fn whole_numbers_written_with_a_fraction_are_read() {
        let file = read(r#"{ "format": { "indentWidth": 4.0, "lineWidth": 80.0 } }"#, &dir());
        assert_eq!(file.problems, []);
        let options = file.settings.unwrap().format.options();
        assert_eq!((options.indent_width, options.line_width), (4, 80));
        let half = read(r#"{ "format": { "indentWidth": 4.5 } }"#, &dir());
        assert_eq!(half.level(), Some(Level::Error));
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let file = read(r#"{ "$schema": "x", "somethingNew": 1 }"#, &dir());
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
}
