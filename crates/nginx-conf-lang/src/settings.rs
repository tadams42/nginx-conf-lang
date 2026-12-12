//! The settings of the language server and the checks (`language-server.md`, "Settings").
//!
//! One JSON object, from the editor (`initializationOptions`, `workspace/configuration`) and later
//! from `nginx-conf.json` ([`project`]). Every key is optional and `null` means "not set", because
//! VS Code reports a declared default for every key the user never set. [`Settings::merge`] lays
//! one source over another, so built-in defaults apply only where no source sets a key.
//!
//! [`json_schema`] derives the schema of `nginx-conf.json` from these types. It is committed at the
//! repository root as `nginx-conf.schema.json`, and a test fails when that file is out of date.

pub mod project;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use crate::db::Version;

/// Every setting, each `None` when not set. Unknown keys are ignored, so an older server accepts
/// a newer editor's settings.
///
/// The doc comments of the fields are the descriptions in the schema, which editors show while
/// `nginx-conf.json` is edited. The schema leaves out the editor-only keys (`inlayHints`,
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

/// The JSON Schema of `nginx-conf.json`, as committed in `nginx-conf.schema.json`.
///
/// Draft 7, which every JSON editor supports. Besides the settings it allows the `$schema` key
/// that points an editor at this schema.
#[must_use]
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::generate::SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<Settings>();
    let mut value = schema.to_value();
    tidy_schema(&mut value);
    if let Some(root) = value.as_object_mut() {
        root.insert("title".to_owned(), "nginx-conf.json".into());
        root.insert(
            "description".to_owned(),
            "Project settings of nginx-conf, the language server and checks for nginx \
             configuration files. Editor settings override them where set."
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

impl Settings {
    /// The settings in effect: built-in defaults, then the project file, then the editor's
    /// settings (`initializationOptions` with `workspace/configuration` laid over them), later
    /// sources winning per key (`language-server.md`, "Precedence").
    #[must_use]
    pub fn effective(project: Option<&Self>, editor: &Self) -> Self {
        project.cloned().unwrap_or_default().merge(editor.clone())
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
        }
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

    /// Run with `UPDATE_EXPECT=1` to rewrite the committed schema.
    #[test]
    fn committed_schema_is_up_to_date() {
        let mut text = serde_json::to_string_pretty(&json_schema()).unwrap();
        text.push('\n');
        expect_file!["../../../nginx-conf.schema.json"].assert_eq(&text);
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
