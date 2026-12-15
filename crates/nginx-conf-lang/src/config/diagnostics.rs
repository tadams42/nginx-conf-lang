//! The diagnostics of one file (`language-server.md`, "Diagnostics catalogue"), as every front end
//! shows them: the ones a file shows alone (`syntax`, `bom`), the ones its include graphs find
//! (`include-not-found`, `include-cycle`, `root-unmapped`), and the checks' findings in it.
//! Suppression comments apply to all of them, then the settings (`language-server.md`,
//! "Suppression comments"): an `allow` for a code the settings turn off still counts as used.

use std::ops::Range;
use std::path::Path;

use super::check::{Finding, Fix, Related};
use crate::analysis::suppress::Suppressions;
use crate::code::Code;
use crate::settings::{Settings, Severity};
use crate::syntax::{Parse, SyntaxKind};
use crate::workspace::Problem;

/// A diagnostic as shown: its severity is the one the settings choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code:     Code,
    pub severity: Severity,
    pub range:    Range<usize>,
    pub message:  String,
    /// Other places that explain it.
    pub related:  Vec<Related>,
    /// Ways to mend it, each a quick fix in the editor.
    pub fixes:    Vec<Fix>,
}

impl Diagnostic {
    /// The message for an editor that can't show related information: what the related places
    /// say that the message doesn't, in parentheses.
    #[must_use]
    pub fn message_with_related(&self) -> String {
        let extra: Vec<&str> = self
            .related
            .iter()
            .filter_map(|r| r.inline.as_deref())
            .collect();
        if extra.is_empty() {
            self.message.clone()
        } else {
            format!("{} ({})", self.message, extra.join("; "))
        }
    }
}

/// What a file's diagnostics are made of besides its own text.
#[derive(Debug, Clone, Copy, Default)]
pub struct Found<'a> {
    /// What the include graphs found in it.
    pub problems: &'a [&'a Problem],
    /// What the checks found in it.
    pub findings: &'a [Finding],
}

/// The diagnostics of the file at `path`, whose tree is `parse`: in text order, without the ones
/// suppression comments or `settings` turn off, with the severities `settings` choose.
#[must_use]
pub fn of_file(
    path: &Path, parse: &Parse, found: Found<'_>, settings: &Settings,
) -> Vec<Diagnostic> {
    let mut all = candidates(path, parse, found);

    let mut suppressions = Suppressions::of(&parse.tree());
    all.retain(|d| !suppressions.suppresses(d.code.name(), &d.range));
    let known = |name: &str| Code::from_name(name).is_some_and(|c| c != Code::UnusedSuppression);
    for unused in suppressions.unused(&known) {
        all.push(Diagnostic {
            code:     Code::UnusedSuppression,
            severity: Code::UnusedSuppression.severity(),
            range:    unused.range,
            message:  format!("`allow({})` suppresses nothing here", unused.code),
            related:  Vec::new(),
            fixes:    Vec::new(),
        });
    }

    all.retain(|d| settings.is_enabled(d.code.name()));
    for diagnostic in &mut all {
        if let Some(severity) = settings.severity(diagnostic.code.name()) {
            diagnostic.severity = severity;
        }
    }
    all.sort_by_key(|d| d.range.start);
    all
}

/// Every diagnostic of the file, with its default severity, before suppression comments and
/// settings.
fn candidates(path: &Path, parse: &Parse, found: Found<'_>) -> Vec<Diagnostic> {
    let mut all = Vec::new();
    let mut add = |code: Code, range, message, related, fixes| {
        all.push(Diagnostic {
            code,
            severity: code.severity(),
            range,
            message,
            related,
            fixes,
        });
    };

    let root = parse.syntax();
    if let Some(bom) = root.first_token().filter(|t| t.kind() == SyntaxKind::Bom) {
        let at = usize::from(bom.text_range().start())..usize::from(bom.text_range().end());
        let message = "UTF-8 byte order mark: nginx reads it as part of the first word".to_owned();
        let fix = Fix::replace("Remove the byte order mark".to_owned(), at.clone(), String::new());
        add(Code::Bom, at, message, Vec::new(), vec![fix]);
    }
    for error in parse.errors() {
        let related = error.hint.as_ref().map_or_default(|hint| {
            vec![Related {
                file:    path.to_path_buf(),
                range:   hint.range.clone(),
                message: hint.message.clone(),
                inline:  Some(hint.message.clone()),
            }]
        });
        let fixes = error.insert.as_ref().map_or_default(|insert| {
            let title = format!("Insert \"{}\"", insert.text.trim());
            let at = insert.offset..insert.offset;
            vec![Fix::replace(title, at, insert.text.clone())]
        });
        add(
            Code::Syntax,
            error.range.clone(),
            error.message.clone(),
            related,
            fixes,
        );
    }
    for problem in found.problems {
        let code = problem.kind.code();
        add(
            code,
            problem.range.clone(),
            problem.kind.message(),
            Vec::new(),
            Vec::new(),
        );
    }
    for finding in found.findings {
        add(
            finding.code,
            finding.range.clone(),
            finding.message.clone(),
            finding.related.clone(),
            finding.fixes.clone(),
        );
    }
    all
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::syntax::parse;

    fn finding(text: &str, needle: &str, code: Code) -> Finding {
        let start = text.find(needle).unwrap();
        Finding {
            file: PathBuf::from("/a.conf"),
            range: start..start + needle.len(),
            code,
            message: code.name().to_owned(),
            related: Vec::new(),
            fixes: Vec::new(),
        }
    }

    fn summary(found: &[Diagnostic]) -> Vec<String> {
        found
            .iter()
            .map(|d| format!("{} {:?} {:?}: {}", d.code, d.severity, d.range, d.message))
            .collect()
    }

    #[test]
    fn syntax_errors_and_the_bom() {
        let parse = parse("\u{feff}http { a;\n");
        let found = of_file(Path::new("/a.conf"), &parse, Found::default(), &Settings::default());
        expect_test::expect![[r#"
            [
                "bom Error 0..3: UTF-8 byte order mark: nginx reads it as part of the first word",
                "syntax Error 13..13: unexpected end of file, expecting \"}\"",
            ]
        "#]]
        .assert_debug_eq(&summary(&found));
        let quiet: Settings =
            serde_json::from_value(serde_json::json!({ "diagnostics": { "disabled": ["bom"] } }))
                .unwrap();
        assert_eq!(
            of_file(Path::new("/a.conf"), &parse, Found::default(), &quiet).len(),
            1
        );
    }

    #[test]
    fn the_bom_and_obvious_syntax_errors_have_fixes() {
        let fixes = |text: &str| -> Vec<(String, String)> {
            of_file(
                Path::new("/a.conf"),
                &parse(text),
                Found::default(),
                &Settings::default(),
            )
            .iter()
            .flat_map(|d| &d.fixes)
            .map(|fix| {
                let mut edited = text.to_owned();
                for edit in fix.edits.iter().rev() {
                    edited.replace_range(edit.range.clone(), &edit.text);
                }
                (fix.title.clone(), edited)
            })
            .collect()
        };
        let one = |title: &str, text: &str| vec![(title.to_owned(), text.to_owned())];
        assert_eq!(
            fixes("\u{feff}events {}\n"),
            one("Remove the byte order mark", "events {}\n")
        );
        assert_eq!(fixes("http { gzip on }"), one("Insert \";\"", "http { gzip on; }"));
        assert_eq!(
            fixes("http {\n  gzip on;\n"),
            one("Insert \"}\"", "http {\n  gzip on;\n}\n")
        );
        assert_eq!(fixes("}"), []);
    }

    #[test]
    fn suppression_comes_before_the_settings() {
        let text = "# nginx-conf: allow(arity, if-in-location)\ngzip a b;\n\
                    # nginx-conf: allow(duplicate)\ngzip c d;\n";
        let parse = parse(text);
        let findings = [
            finding(text, "gzip a", Code::Arity),
            finding(text, "gzip c", Code::Arity),
        ];
        let found = Found {
            problems: &[],
            findings: &findings,
        };
        // An allow for a code the settings turn off is still used: suppression comes first.
        let off: Settings =
            serde_json::from_value(serde_json::json!({ "diagnostics": { "disabled": ["arity"] } }))
                .unwrap();
        // `if-in-location` is a lint of a later milestone: never called unused.
        expect_test::expect![[r#"
            [
                "unused-suppression Hint 53..83: `allow(duplicate)` suppresses nothing here",
            ]
        "#]]
        .assert_debug_eq(&summary(&of_file(Path::new("/a.conf"), &parse, found, &off)));
        // Turning off `unused-suppression` quiets that too.
        let all_off: Settings = serde_json::from_value(serde_json::json!({
            "diagnostics": { "disabled": ["arity", "unused-suppression"] }
        }))
        .unwrap();
        assert!(of_file(Path::new("/a.conf"), &parse, found, &all_off).is_empty());
    }

    /// A95: an `allow` above an `include` covers that line, not the files it brings in.
    #[test]
    fn an_allow_above_an_include_does_not_reach_the_included_file() {
        use crate::config::check::Checks;
        use crate::config::tree::ConfigTree;
        use crate::db::database;
        use crate::workspace::fs::MemoryFs;
        use crate::workspace::{Cache, Scope, ScopeKind, Workspace};

        let root =
            "events {}\nhttp {\n  # nginx-conf: allow(wrong-context)\n  include listen.conf;\n}\n";
        let mut fs = MemoryFs::new();
        fs.file("/w/nginx.conf", root)
            .file("/w/listen.conf", "listen 80;\n");
        let mut cache = Cache::default();
        let scope = Scope {
            dir: PathBuf::from("/w"),
            kind: ScopeKind::Folder,
            ..Scope::default()
        };
        let workspace = Workspace::build(&fs, &mut cache.sources(&fs), database(), &[scope], &[]);
        let mut checks = Checks::new();
        for graph in workspace.graphs() {
            let tree = ConfigTree::build(graph, &mut cache.sources(&fs), database());
            checks.add(&tree, database(), &Settings::default());
        }
        let findings = checks.finish();
        let shown = |path: &str| {
            let path = Path::new(path);
            let found = Found {
                problems: &[],
                findings: findings.get(path).map_or(&[][..], Vec::as_slice),
            };
            summary(&of_file(path, cache.get(path).unwrap(), found, &Settings::default()))
        };
        expect_test::expect![[r#"
            [
                "wrong-context Error 0..6: \"listen\" directive is not allowed here, only in http-server, stream-server, mail-server",
            ]
        "#]]
        .assert_debug_eq(&shown("/w/listen.conf"));
        // Nothing on the include line itself to suppress: the allow is unused.
        expect_test::expect![[r#"
            [
                "unused-suppression Hint 19..53: `allow(wrong-context)` suppresses nothing here",
            ]
        "#]]
        .assert_debug_eq(&shown("/w/nginx.conf"));
    }

    #[test]
    fn settings_choose_the_severity() {
        let text = "gzip a b;\n";
        let findings = [finding(text, "gzip", Code::Arity)];
        let found = Found {
            problems: &[],
            findings: &findings,
        };
        let warn: Settings = serde_json::from_value(
            serde_json::json!({ "diagnostics": { "severity": { "arity": "warning" } } }),
        )
        .unwrap();
        let shown = of_file(Path::new("/a.conf"), &parse(text), found, &warn);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].severity, Severity::Warning);
    }

    #[test]
    fn related_information_folds_into_the_message() {
        let mut diagnostic = Diagnostic {
            code:     Code::Duplicate,
            severity: Severity::Error,
            range:    0..4,
            message:  "\"gzip\" directive is duplicate".to_owned(),
            related:  vec![Related {
                file:    PathBuf::from("/a.conf"),
                range:   0..4,
                message: "the first \"gzip\"".to_owned(),
                inline:  Some("the first is at a.conf:1".to_owned()),
            }],
            fixes:    Vec::new(),
        };
        assert_eq!(
            diagnostic.message_with_related(),
            "\"gzip\" directive is duplicate (the first is at a.conf:1)"
        );
        // An include site the message already names adds nothing.
        diagnostic.related[0].inline = None;
        assert_eq!(diagnostic.message_with_related(), "\"gzip\" directive is duplicate");
    }
}
