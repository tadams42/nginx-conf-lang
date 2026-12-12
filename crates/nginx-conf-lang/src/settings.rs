//! The settings of the language server and the checks (`language-server.md`, "Settings").
//!
//! One JSON object, from the editor (`initializationOptions`, `workspace/configuration`) and later
//! from `nginx-conf.json`. Every key is optional and `null` means "not set", because VS Code
//! reports a declared default for every key the user never set. [`Settings::merge`] lays one
//! source over another, so built-in defaults apply only where no source sets a key.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

use crate::db::Version;

/// Every setting, each `None` when not set. Unknown keys are ignored, so an older server accepts
/// a newer editor's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Root config files (`workspace-model.md`).
    pub roots:            Option<Vec<String>>,
    /// Deployed prefix → workspace path.
    pub path_mappings:    Option<BTreeMap<String, String>>,
    /// The nginx version configurations target. Not set: the newest stable one known.
    pub version:          Option<Version>,
    /// Third-party modules to enable, by short name (`lua`, `headers-more`). Not set: all.
    pub modules:          Option<Vec<String>>,
    /// Module definition files (TOML) to add.
    pub extra_directives: Option<Vec<String>>,
    #[serde(deserialize_with = "null_as_default")]
    pub diagnostics:      DiagnosticsSettings,
    #[serde(deserialize_with = "null_as_default")]
    pub inlay_hints:      InlayHintSettings,
    #[serde(deserialize_with = "null_as_default")]
    pub lints:            LintSettings,
    /// Warn when files named by path arguments don't exist (A34).
    pub check_paths:      Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DiagnosticsSettings {
    /// Diagnostic codes to turn off.
    pub disabled:  Option<Vec<String>>,
    /// Diagnostic code → severity.
    pub severity:  Option<BTreeMap<String, Severity>>,
    /// Report for every reachable file, not just open ones.
    pub workspace: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InlayHintSettings {
    pub closing_brace:    Option<bool>,
    pub effective_values: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LintSettings {
    pub enable: Option<bool>,
}

/// A diagnostic severity a setting can choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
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
    use serde_json::json;

    use super::*;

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
