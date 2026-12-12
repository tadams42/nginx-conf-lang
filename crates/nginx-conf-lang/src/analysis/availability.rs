//! Which directives the configurations can use: those of the target nginx version and of the
//! enabled modules (`language-server.md`, "Settings").

use crate::db::{Database, Directive, Source, Version};
use crate::settings::Settings;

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
    let module_ok = match &directive.source {
        Source::NginxOss => true,
        Source::NginxPlus => false,
        Source::ThirdParty(project) => settings.module_enabled(project),
    };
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
}
