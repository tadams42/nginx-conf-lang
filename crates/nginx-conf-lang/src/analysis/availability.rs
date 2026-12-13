//! Which directives and variables the configurations can use: those of the target nginx version
//! and of the enabled modules (`language-server.md`, "Settings").

use super::symbols::Protocol;
use crate::db::{Database, Directive, Source, Variable, Version};
use crate::settings::Settings;

/// Whether what `source` brings is on: nginx's own, NGINX Plus's (recognised, if never offered,
/// D5), and a third-party project's when the `modules` setting enables it (D79).
#[must_use]
pub fn enabled(source: &Source, settings: &Settings) -> bool {
    match source {
        Source::ThirdParty(project) => settings.module_enabled(project),
        Source::NginxOss | Source::NginxPlus => true,
    }
}

/// Whether completion offers what `source` brings: [`enabled`], and not NGINX Plus (D5).
#[must_use]
pub fn source_offered(source: &Source, settings: &Settings) -> bool {
    *source != Source::NginxPlus && enabled(source, settings)
}

/// Whether `name` (lowercased) is an embedded variable of `protocol`, of an [`enabled`] module.
#[must_use]
pub fn embedded(db: &Database, settings: &Settings, protocol: Protocol, name: &str) -> bool {
    !embedded_entries(db, settings, protocol, name).is_empty()
}

/// The entries of the embedded variable `name` (lowercased) of `protocol`, of [`enabled`]
/// modules, for its documentation.
#[must_use]
pub fn embedded_entries<'a>(
    db: &'a Database, settings: &Settings, protocol: Protocol, name: &str,
) -> Vec<&'a Variable> {
    db.variable(name)
        .into_iter()
        .filter(|v| enabled(&v.source, settings) && Protocol::of_module(&v.module) == protocol)
        .collect()
}

/// The embedded variables completion offers in `protocol`: of [`source_offered`] modules, sorted
/// by name.
#[must_use]
pub fn offered_variables<'a>(
    db: &'a Database, settings: &Settings, protocol: Protocol,
) -> Vec<&'a Variable> {
    let mut found: Vec<&Variable> = db
        .variables()
        .iter()
        .filter(|v| {
            source_offered(&v.source, settings) && Protocol::of_module(&v.module) == protocol
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The nginx version configurations target: the setting, or the newest stable release known (an
/// even minor version).
#[must_use]
pub fn target_version(db: &Database, settings: &Settings) -> Option<Version> {
    settings.version.or_else(|| {
        db.nginx_versions()
            .iter()
            .rev()
            .find(|v| v.minor % 2 == 0)
            .copied()
    })
}

/// Whether `directive` is available: not NGINX Plus (D5), from an enabled module, and in the
/// `target` version.
#[must_use]
pub fn offered(directive: &Directive, settings: &Settings, target: Option<Version>) -> bool {
    let module_ok = source_offered(&directive.source, settings);
    let since_ok = directive
        .since
        .zip(target)
        .is_none_or(|(since, target)| since <= target);
    let removed_ok = match (directive.removed, target) {
        (Some(removed), Some(target)) => target < removed,
        (Some(_), None) => false,
        (None, _) => directive.package_removed.is_none(),
    };
    module_ok && since_ok && removed_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database;

    #[test]
    fn plus_removed_newer_and_disabled_directives_are_not_offered() {
        let db = database();
        let settings = Settings::default();
        let target = target_version(db, &settings);
        let plus = db
            .directives()
            .iter()
            .find(|d| d.source == Source::NginxPlus)
            .unwrap();
        assert!(!offered(plus, &settings, target));
        let removed = db
            .directives()
            .iter()
            .find(|d| d.removed.is_some_and(|r| Some(r) <= target))
            .unwrap();
        assert!(!offered(removed, &settings, target));
        let old: Settings =
            serde_json::from_value(serde_json::json!({ "version": "0.1" })).unwrap();
        let newer = db.directives().iter().find(|d| d.since.is_some()).unwrap();
        assert!(!offered(newer, &old, target_version(db, &old)));
        let no_lua: Settings =
            serde_json::from_value(serde_json::json!({ "modules": ["headers-more"] })).unwrap();
        let lua = db.directive("ngx_http_lua_module", "content_by_lua_block");
        assert!(lua.is_some_and(|d| !offered(d, &no_lua, target)));
    }

    #[test]
    fn plus_is_enabled_but_not_offered_and_third_party_follows_modules() {
        let none: Settings = serde_json::from_value(serde_json::json!({ "modules": [] })).unwrap();
        let lua = Source::ThirdParty("lua-nginx-module".to_owned());
        assert!(enabled(&Source::NginxPlus, &none) && !source_offered(&Source::NginxPlus, &none));
        assert!(!enabled(&lua, &none) && enabled(&lua, &Settings::default()));
        let db = database();
        let host = offered_variables(db, &none, Protocol::Http);
        assert!(host.iter().any(|v| v.name == "host"));
        assert!(host.iter().all(|v| v.source == Source::NginxOss));
        assert!(embedded(db, &none, Protocol::Http, "host"));
        assert!(!embedded(db, &none, Protocol::Stream, "host"));
    }
}
