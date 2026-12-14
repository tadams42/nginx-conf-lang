//! The settings of the language server and the checks (`language-server.md`, "Settings").
//!
//! One JSON object, from the editor (`initializationOptions`, `workspace/configuration`) and later
//! from the project settings file ([`project`]). Every key is optional and `null` means "not set",
//! because VS Code reports a declared default for every key the user never set. [`Settings::merge`]
//! lays one source over another, so built-in defaults apply only where no source sets a key.
//! [`Settings::effective`] lays the editor's over the project file's, except for the `format` keys,
//! where the project file wins (A77).
//!
//! [`schema`] derives the schema of the settings file, in either format, from these types. Both are
//! committed at the repository root (`nginx-conf-lang.schema.json`, and
//! `nginx-conf-lang.toml.schema.json` with the keys in kebab-case), and a test fails when either is
//! out of date.

pub mod project;

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::{fmt, mem};

use schemars::JsonSchema;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer};

use crate::db::Version;
use crate::fmt::{IndentStyle, Options};

/// Every setting, each `None` when not set. Unknown keys are ignored, so an older server accepts
/// a newer editor's settings.
///
/// The doc comments of the fields are the descriptions in the schema, which editors show while
/// the settings file is edited. The schema leaves out the editor-only keys (`inlayHints`,
/// `diagnostics.workspace`) and rejects unknown keys, though deserializing ignores them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
#[schemars(deny_unknown_fields)]
pub struct Settings {
    /// Root config files, the ones nginx is started with. Not set: discovered from the
    /// workspace.
    pub roots:            Option<Vec<String>>,
    /// Where the configuration is deployed, mapped to where it is in the workspace, such as
    /// `{"/etc/nginx": "deploy/nginx"}`.
    pub path_mappings:    Option<BTreeMap<String, String>>,
    /// The nginx version the configuration targets, such as `1.26`. Not set: the newest stable
    /// release known.
    pub version:          Option<Version>,
    /// Third-party modules to enable, by short name (`lua`, `headers-more`). Not set: all bundled
    /// modules.
    pub modules:          Option<Vec<String>>,
    /// Module definition files (TOML) with more directives.
    pub extra_directives: Option<Vec<String>>,
    /// Which diagnostics are reported, and how.
    #[serde(deserialize_with = "null_as_default")]
    #[schemars(with = "Option<DiagnosticsSettings>")]
    pub diagnostics:      DiagnosticsSettings,
    #[serde(deserialize_with = "null_as_default")]
    #[schemars(skip)]
    pub inlay_hints:      InlayHintSettings,
    /// Pitfall lints.
    #[serde(deserialize_with = "null_as_default")]
    #[schemars(with = "Option<LintSettings>")]
    pub lints:            LintSettings,
    /// Warn when files named by path arguments don't exist.
    pub check_paths:      Option<bool>,
    /// The formatter's options. Where this file sets one, it wins over the editor's
    /// settings, so the editor formats like `nginx-conf fmt` does.
    #[serde(deserialize_with = "null_as_default")]
    #[schemars(with = "Option<FormatSettings>")]
    pub format:           FormatSettings,
}

/// The formatter's options.
// Not `formatter.md`'s wording: these doc comments are the schema's descriptions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
#[schemars(deny_unknown_fields)]
pub struct FormatSettings {
    /// What one level of indentation is made of. Not set: `space`.
    pub indent_style: Option<IndentStyle>,
    /// Spaces per level, or the columns a tab counts as, 1 to 8. Not set: 4.
    #[serde(deserialize_with = "indent_width")]
    #[schemars(range(min = 1, max = 8))]
    pub indent_width: Option<usize>,
    /// The width directives are wrapped to and comments reflowed to, 40 to 320. Not set: 100.
    #[serde(deserialize_with = "line_width")]
    #[schemars(range(min = 40, max = 320))]
    pub line_width:   Option<usize>,
}

impl FormatSettings {
    /// The formatter's options: these settings, the defaults where they are not set.
    #[must_use]
    pub fn options(&self) -> Options {
        let defaults = Options::default();
        Options {
            indent_style: self.indent_style.unwrap_or(defaults.indent_style),
            indent_width: self.indent_width.unwrap_or(defaults.indent_width),
            line_width:   self.line_width.unwrap_or(defaults.line_width),
        }
    }

    /// `over` laid over `self`, per key.
    #[must_use]
    pub fn merge(self, over: Self) -> Self {
        Self {
            indent_style: pick(self.indent_style, over.indent_style),
            indent_width: pick(self.indent_width, over.indent_width),
            line_width:   pick(self.line_width, over.line_width),
        }
    }
}

/// A whole number from `MIN` to `MAX`. The check is made while the number is read, so that
/// the settings file reports an error on the number, not on the object holding it.
struct Bounded<const MIN: usize, const MAX: usize>(usize);

impl<'de, const MIN: usize, const MAX: usize> Deserialize<'de> for Bounded<MIN, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Number<const MIN: usize, const MAX: usize>;

        impl<const MIN: usize, const MAX: usize> Visitor<'_> for Number<MIN, MAX> {
            type Value = usize;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "a whole number from {MIN} to {MAX}")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<usize, E> {
                let number = v;
                usize::try_from(number)
                    .ok()
                    .filter(|number| (MIN..=MAX).contains(number))
                    .ok_or_else(|| {
                        E::custom(format!("{number} is out of range, expected {MIN} to {MAX}"))
                    })
            }

            /// `4.0`: JSON doesn't tell it from `4`, and the schema's `integer` accepts it (D62).
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<usize, E> {
                if v.fract() != 0.0_f64 || !v.is_finite() {
                    return Err(E::custom(format!("{v} is not a whole number")));
                }
                if v < 0.0_f64 || v > 1e9_f64 {
                    return Err(E::custom(format!("{v} is out of range, expected {MIN} to {MAX}")));
                }
                #[expect(
                    clippy::as_conversions,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a whole number from 0 to 1e9"
                )]
                self.visit_u64(v as u64)
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<usize, E> {
                let number = v;
                u64::try_from(number).map_or_else(
                    |_negative| {
                        Err(E::custom(format!(
                            "{number} is out of range, expected {MIN} to {MAX}"
                        )))
                    },
                    |number| self.visit_u64(number),
                )
            }
        }

        deserializer.deserialize_u64(Number::<MIN, MAX>).map(Self)
    }
}

const fn range_start(range: &RangeInclusive<usize>) -> usize { *range.start() }

const fn range_end(range: &RangeInclusive<usize>) -> usize { *range.end() }

type IndentWidth =
    Bounded<{ range_start(&Options::INDENT_WIDTHS) }, { range_end(&Options::INDENT_WIDTHS) }>;
type LineWidth =
    Bounded<{ range_start(&Options::LINE_WIDTHS) }, { range_end(&Options::LINE_WIDTHS) }>;

fn indent_width<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<usize>, D::Error> {
    Ok(Option::<IndentWidth>::deserialize(deserializer)?.map(|width| width.0))
}

fn line_width<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<usize>, D::Error> {
    Ok(Option::<LineWidth>::deserialize(deserializer)?.map(|width| width.0))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
#[schemars(deny_unknown_fields)]
pub struct DiagnosticsSettings {
    /// Diagnostic codes to turn off.
    pub disabled:  Option<Vec<String>>,
    /// Diagnostic code → severity.
    pub severity:  Option<BTreeMap<String, Severity>>,
    /// Report for every reachable file, not just open ones. Editor only.
    #[schemars(skip)]
    pub workspace: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InlayHintSettings {
    pub closing_brace:    Option<bool>,
    pub effective_values: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
#[schemars(deny_unknown_fields)]
pub struct LintSettings {
    /// Report pitfall lints.
    pub enable: Option<bool>,
}

/// A diagnostic severity a setting can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

/// The JSON Schema of the settings file in `format`, as committed in `nginx-conf-lang.schema.json`
/// and `nginx-conf-lang.toml.schema.json`.
///
/// Draft 7, which every JSON and TOML editor supports. Besides the settings it allows the
/// `$schema` key that points an editor at this schema. The TOML one spells the keys in kebab-case
/// and has no `null`, which TOML lacks: a key is set or left out.
#[must_use]
pub fn schema(format: project::Format) -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<Settings>();
    let mut value = schema.to_value();
    tidy_schema(&mut value);
    if format == project::Format::Toml {
        tomlify_schema(&mut value);
    }
    let name = match format {
        project::Format::Toml => "nginx-conf-lang.toml",
        project::Format::Json => "nginx-conf-lang.json",
    };
    if let Some(root) = value.as_object_mut() {
        root.insert("title".to_owned(), name.into());
        root.insert(
            "description".to_owned(),
            "Project settings of nginx-conf, the language server and checks for nginx \
             configuration files. Editor settings override them where set, except the `format` \
             keys, where this file wins."
                .into(),
        );
        if let Some(properties) = root.get_mut("properties").and_then(|p| p.as_object_mut()) {
            properties.insert(
                "$schema".to_owned(),
                serde_json::json!({
                    "description": "The schema of this file.",
                    "type": "string",
                }),
            );
        }
    }
    value
}

/// The keys under each `properties` in kebab-case, and `null` dropped from every type.
fn tomlify_schema(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::Object(object) => {
            if let Some(Value::Object(properties)) = object.get_mut("properties") {
                *properties = mem::take(properties)
                    .into_iter()
                    .map(|(key, value)| (project::kebab(&key), value))
                    .collect();
            }
            if let Some(Value::Array(types)) = object.get_mut("type") {
                types.retain(|t| t != "null");
                if let [only] = types.as_mut_slice() {
                    let only = only.take();
                    object.insert("type".to_owned(), only);
                }
            }
            if let Some(Value::Array(any_of)) = object.get_mut("anyOf") {
                any_of.retain(|schema| schema.get("type").is_none_or(|t| t != "null"));
                if let [only] = any_of.as_mut_slice() {
                    let only = only.take();
                    object.remove("anyOf");
                    // Draft 7 ignores the keys next to a `$ref`, the description among them.
                    object.insert("allOf".to_owned(), Value::Array(vec![only]));
                }
            }
            object.values_mut().for_each(tomlify_schema);
        }
        Value::Array(items) => items.iter_mut().for_each(tomlify_schema),
        _ => {}
    }
}

/// Unwraps the lines of each description (editors show them as plain text) and drops each
/// `"default": null` (an editor's completion would insert it).
fn tidy_schema(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            if object
                .get("default")
                .is_some_and(serde_json::Value::is_null)
            {
                object.remove("default");
            }
            if let Some(serde_json::Value::String(text)) = object.get_mut("description") {
                *text = text
                    .split("\n\n")
                    .map(|paragraph| paragraph.replace('\n', " "))
                    .collect::<Vec<_>>()
                    .join("\n\n");
            }
            object.values_mut().for_each(tidy_schema);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(tidy_schema),
        _ => {}
    }
}

/// A nested object, with `null` as not set: `#[serde(default)]` only covers missing keys.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// `over`'s value where it has one, otherwise `under`'s.
fn pick<T>(under: Option<T>, over: Option<T>) -> Option<T> { over.or(under) }

/// The entries of both maps, `over`'s winning for a key both have.
fn merge_map<V>(
    under: Option<BTreeMap<String, V>>, over: Option<BTreeMap<String, V>>,
) -> Option<BTreeMap<String, V>> {
    match (under, over) {
        (Some(mut under), Some(over)) => {
            under.extend(over);
            Some(under)
        }
        (under, over) => over.or(under),
    }
}

/// `value` at `path` in the settings object, without the keys under it whose values are wrong:
/// `None` when nothing of it is valid. Each dropped key is added to `dropped`.
fn prune(
    path: &mut Vec<String>, value: &serde_json::Value, dropped: &mut Vec<String>,
) -> Option<serde_json::Value> {
    let error = match check_at(path, value) {
        Ok(()) => return Some(value.clone()),
        Err(error) => error,
    };
    if let serde_json::Value::Object(map) = value {
        let before = dropped.len();
        let mut kept = serde_json::Map::new();
        for (key, item) in map {
            path.push(key.clone());
            if let Some(item) = prune(path, item, dropped) {
                kept.insert(key.clone(), item);
            }
            path.pop();
        }
        let kept = serde_json::Value::Object(kept);
        // An object where none belongs (`"roots": {}`) is wrong as a whole.
        if path.is_empty() || check_at(path, &kept).is_ok() {
            return Some(kept);
        }
        dropped.truncate(before);
    }
    dropped.push(format!("{}: {error}", path.join(".")));
    None
}

/// Whether `value`, put at `path` in an otherwise empty settings object, reads.
fn check_at(path: &[String], value: &serde_json::Value) -> Result<(), String> {
    let nested = path.iter().rev().fold(value.clone(), |inner, key| {
        let mut map = serde_json::Map::new();
        map.insert(key.clone(), inner);
        serde_json::Value::Object(map)
    });
    serde_json::from_value::<Settings>(nested)
        .map(drop)
        .map_err(|error| error.to_string())
}

impl Settings {
    /// The settings in effect: built-in defaults, then the project file, then the editor's
    /// settings (`initializationOptions` with `workspace/configuration` laid over them), later
    /// sources winning per key (`language-server.md`, "Precedence"). The `format` keys are the
    /// exception: for them the project file wins over the editor (A77).
    #[must_use]
    pub fn effective(project: Option<&Self>, editor: &Self) -> Self {
        let Some(project) = project else {
            return editor.clone();
        };
        let format = editor.format.merge(project.format);
        Self {
            format,
            ..project.clone().merge(editor.clone())
        }
    }

    /// `over` laid over `self`: each key `over` sets wins, lists replace as a whole, and objects
    /// (`pathMappings`, `diagnostics.severity`) merge per entry.
    #[must_use]
    pub fn merge(self, over: Self) -> Self {
        Self {
            roots:            pick(self.roots, over.roots),
            path_mappings:    merge_map(self.path_mappings, over.path_mappings),
            version:          pick(self.version, over.version),
            modules:          pick(self.modules, over.modules),
            extra_directives: pick(self.extra_directives, over.extra_directives),
            diagnostics:      DiagnosticsSettings {
                disabled:  pick(self.diagnostics.disabled, over.diagnostics.disabled),
                severity:  merge_map(self.diagnostics.severity, over.diagnostics.severity),
                workspace: pick(self.diagnostics.workspace, over.diagnostics.workspace),
            },
            inlay_hints:      InlayHintSettings {
                closing_brace:    pick(
                    self.inlay_hints.closing_brace,
                    over.inlay_hints.closing_brace,
                ),
                effective_values: pick(
                    self.inlay_hints.effective_values,
                    over.inlay_hints.effective_values,
                ),
            },
            lints:            LintSettings {
                enable: pick(self.lints.enable, over.lints.enable),
            },
            check_paths:      pick(self.check_paths, over.check_paths),
            format:           self.format.merge(over.format),
        }
    }

    /// The settings in an editor's JSON object, every valid key kept: a key whose value is wrong
    /// is dropped, with a message naming it (`format.indentWidth: 9 is out of range ...`), so one
    /// typo doesn't cost the rest of the object.
    ///
    /// # Errors
    ///
    /// When `value` is neither an object nor `null`.
    pub fn read_per_key(value: &serde_json::Value) -> Result<(Self, Vec<String>), String> {
        if value.is_null() {
            return Ok((Self::default(), Vec::new()));
        }
        if !value.is_object() {
            return Err(format!("settings must be an object, not {value}"));
        }
        let mut dropped = Vec::new();
        let kept = prune(&mut Vec::new(), value, &mut dropped).unwrap_or_default();
        serde_json::from_value(kept)
            .map(|settings| (settings, dropped))
            .map_err(|error| error.to_string())
    }

    /// Whether diagnostics with `code` are reported.
    #[must_use]
    pub fn is_enabled(&self, code: &str) -> bool {
        self.diagnostics
            .disabled
            .as_ref()
            .is_none_or(|disabled| !disabled.iter().any(|c| c == code))
    }

    /// The severity chosen for `code`, if any.
    #[must_use]
    pub fn severity(&self, code: &str) -> Option<Severity> {
        self.diagnostics.severity.as_ref()?.get(code).copied()
    }

    /// Whether the third-party module of project `project` (`lua-nginx-module`) is enabled. The
    /// `modules` setting names it by its short name (`lua`), the project name without
    /// `-nginx-module`; the full name works too.
    #[must_use]
    pub fn module_enabled(&self, project: &str) -> bool {
        let short = project.strip_suffix("-nginx-module").unwrap_or(project);
        self.modules
            .as_ref()
            .is_none_or(|modules| modules.iter().any(|m| m == short || m == project))
    }
}

#[cfg(test)]
mod tests {
    use expect_test::expect_file;
    use serde_json::json;

    use super::*;

    fn schema_text(format: project::Format) -> String {
        let mut text = serde_json::to_string_pretty(&schema(format)).unwrap();
        text.push('\n');
        text
    }

    /// Run with `UPDATE_EXPECT=1` to rewrite the committed schemas.
    #[test]
    fn committed_schemas_are_up_to_date() {
        expect_file!["../../../nginx-conf-lang.schema.json"]
            .assert_eq(&schema_text(project::Format::Json));
        expect_file!["../../../nginx-conf-lang.toml.schema.json"]
            .assert_eq(&schema_text(project::Format::Toml));
    }

    fn settings(value: serde_json::Value) -> Settings { serde_json::from_value(value).unwrap() }

    #[test]
    fn null_is_not_set_and_unknown_keys_are_ignored() {
        let parsed = settings(json!({
            "roots": null,
            "version": "1.26",
            "diagnostics": { "disabled": null, "severity": { "syntax": "warning" } },
            "somethingNew": 1_i32,
        }));
        assert_eq!(parsed.roots, None);
        assert_eq!(parsed.version, Some(Version::new(1, 26, 0)));
        assert_eq!(parsed.severity("syntax"), Some(Severity::Warning));
        assert!(parsed.is_enabled("syntax"));

        let nested_null = settings(json!({
            "version": "1.26",
            "diagnostics": null,
            "inlayHints": null,
            "lints": null,
        }));
        assert_eq!(nested_null.version, Some(Version::new(1, 26, 0)));
        assert_eq!(nested_null.diagnostics, DiagnosticsSettings::default());
    }

    #[test]
    fn later_sources_win_per_key_and_objects_merge() {
        let under = settings(json!({
            "roots": ["a.conf"],
            "version": "1.24",
            "pathMappings": { "/etc/nginx": "deploy", "/srv": "srv" },
            "diagnostics": { "disabled": ["bom"] },
        }));
        let over = settings(json!({
            "roots": ["b.conf"],
            "pathMappings": { "/srv": "web" },
            "diagnostics": { "disabled": null },
        }));
        let merged = under.merge(over);
        assert_eq!(merged.roots, Some(vec!["b.conf".to_owned()]));
        assert_eq!(merged.version, Some(Version::new(1, 24, 0)));
        let mappings = merged.path_mappings.clone().unwrap();
        assert_eq!(mappings["/etc/nginx"], "deploy");
        assert_eq!(mappings["/srv"], "web");
        assert!(!merged.is_enabled("bom"));
    }

    /// Each key on its own: set in the project file only, in the editor only, and in both.
    #[test]
    fn editor_settings_win_over_the_project_file_per_key() {
        let keys = [
            ("roots", json!(["project.conf"]), json!(["editor.conf"])),
            ("pathMappings", json!({ "/a": "project" }), json!({ "/a": "editor" })),
            ("version", json!("1.24"), json!("1.26")),
            ("modules", json!(["lua"]), json!(["headers-more"])),
            ("extraDirectives", json!(["p.toml"]), json!(["e.toml"])),
            ("checkPaths", json!(false), json!(true)),
            (
                "diagnostics",
                json!({ "disabled": ["bom"] }),
                json!({ "disabled": ["syntax"] }),
            ),
            (
                "diagnostics",
                json!({ "severity": { "bom": "hint" } }),
                json!({ "severity": { "bom": "info" } }),
            ),
            ("lints", json!({ "enable": false }), json!({ "enable": true })),
        ];
        for (key, in_project, in_editor) in keys {
            let project = settings(json!({ key: in_project }));
            let editor = settings(json!({ key: in_editor }));
            assert_eq!(
                Settings::effective(Some(&project), &Settings::default()),
                project,
                "{key} from the project file"
            );
            assert_eq!(Settings::effective(None, &editor), editor, "{key} from the editor");
            assert_eq!(
                Settings::effective(Some(&project), &editor),
                editor,
                "{key} from both: the editor's"
            );
            assert_eq!(
                Settings::effective(Some(&project), &settings(json!({ key: null }))),
                project,
                "{key} null in the editor is not set"
            );
        }
    }

    /// The `format` keys the other way round (A77): the project file wins, per key.
    #[test]
    fn the_project_file_wins_over_the_editor_for_format_keys() {
        let keys = [
            ("indentStyle", json!("tab"), json!("space")),
            ("indentWidth", json!(4_i32), json!(8_i32)),
            ("lineWidth", json!(80_i32), json!(120_i32)),
        ];
        for (key, in_project, in_editor) in keys {
            let project = settings(json!({ "format": { key: in_project } }));
            let editor = settings(json!({ "format": { key: in_editor } }));
            assert_eq!(Settings::effective(None, &editor), editor, "{key} from the editor");
            assert_eq!(
                Settings::effective(Some(&project), &Settings::default()),
                project,
                "{key} from the project file"
            );
            assert_eq!(
                Settings::effective(Some(&project), &editor),
                project,
                "{key} from both: the project file's"
            );
            // Merging editor sources keeps the usual order.
            assert_eq!(project.clone().merge(editor.clone()), editor, "{key} merged");
        }
        // Per key: the project's width, the editor's style.
        let project = settings(json!({ "format": { "lineWidth": 80_i32 }, "version": "1.24" }));
        let editor = settings(json!({ "format": { "indentStyle": "tab" }, "version": "1.26" }));
        let effective = Settings::effective(Some(&project), &editor);
        assert_eq!(
            effective.format.options(),
            Options {
                indent_style: IndentStyle::Tab,
                indent_width: 4,
                line_width:   80,
            }
        );
        assert_eq!(effective.version, Some(Version::new(1, 26, 0)));
        assert_eq!(Settings::default().format.options(), Options::default());
    }

    #[test]
    fn format_numbers_out_of_range_are_errors() {
        for value in [
            json!({ "format": { "indentWidth": 0_i32 } }),
            json!({ "format": { "indentWidth": 9_i32 } }),
            json!({ "format": { "lineWidth": 39_i32 } }),
            json!({ "format": { "lineWidth": 321_i32 } }),
            json!({ "format": { "lineWidth": -1_i32 } }),
            json!({ "format": { "indentStyle": "tabs" } }),
        ] {
            assert!(serde_json::from_value::<Settings>(value.clone()).is_err(), "{value}");
        }
        let edges = settings(json!({ "format": { "indentWidth": 8_i32, "lineWidth": 40_i32 } }));
        assert_eq!(edges.format.options().indent_width, 8);
        // A whole number written with a fraction is that number, as the schema says (D62).
        let floats =
            settings(json!({ "format": { "indentWidth": 4.0_f64, "lineWidth": 80.0_f64 } }));
        assert_eq!(floats.format.options().indent_width, 4);
        assert_eq!(floats.format.options().line_width, 80);
        for value in [
            json!(4.5_f64),
            json!(-4.0_f64),
            json!(9.0_f64),
            json!(1e300_f64),
        ] {
            let value = json!({ "format": { "indentWidth": value } });
            assert!(serde_json::from_value::<Settings>(value.clone()).is_err(), "{value}");
        }
        let nulls = settings(json!({ "format": { "indentWidth": null, "lineWidth": null } }));
        assert_eq!(nulls.format, FormatSettings::default());
    }

    #[test]
    fn an_editor_object_drops_only_its_wrong_keys() {
        let (read, dropped) = Settings::read_per_key(&json!({
            "format": { "indentWidth": 9_i32, "lineWidth": 80_i32 },
            "diagnostics": { "disabled": ["bom"], "severity": { "syntax": "loud" } },
            "roots": { "a": 1_i32 },
            "version": "1.26",
        }))
        .unwrap();
        assert_eq!(read.format.line_width, Some(80));
        assert_eq!(read.format.indent_width, None);
        assert!(!read.is_enabled("bom"));
        assert_eq!(read.severity("syntax"), None);
        assert_eq!(read.roots, None);
        assert_eq!(read.version, Some(Version::new(1, 26, 0)));
        let keys: Vec<&str> = dropped
            .iter()
            .map(|d| d.split(':').next().unwrap())
            .collect();
        assert_eq!(keys, ["diagnostics.severity.syntax", "format.indentWidth", "roots"]);
        assert!(dropped[1].contains("9 is out of range"), "{}", dropped[1]);

        let all_good = json!({ "version": "1.24" });
        assert_eq!(
            Settings::read_per_key(&all_good).unwrap(),
            (settings(all_good), Vec::new())
        );
        assert_eq!(Settings::read_per_key(&json!(null)).unwrap().0, Settings::default());
        assert!(Settings::read_per_key(&json!("on")).is_err());
    }

    #[test]
    fn modules_go_by_short_or_project_name() {
        assert!(Settings::default().module_enabled("lua-nginx-module"));
        let only_lua = settings(json!({ "modules": ["lua"] }));
        assert!(only_lua.module_enabled("lua-nginx-module"));
        assert!(!only_lua.module_enabled("headers-more-nginx-module"));
        let full = settings(json!({ "modules": ["headers-more-nginx-module"] }));
        assert!(full.module_enabled("headers-more-nginx-module"));
    }
}
