//! The diagnostics of one file (`language-server.md`, "Diagnostics catalogue"): the ones a file
//! shows alone (`syntax`, `bom`), the ones its include graph finds (`include-not-found`,
//! `include-cycle`, `root-unmapped`), and the library's checks of the resolved configuration and
//! of its context pragma. Suppression comments apply to all of them, then the settings.

use std::ops::Range;
use std::path::Path;

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Uri,
};
use nginx_conf_lang::analysis::check::{self, Finding};
use nginx_conf_lang::analysis::suppress::Suppressions;
use nginx_conf_lang::settings::Severity;
use nginx_conf_lang::syntax::{Parse, SyntaxKind};
use nginx_conf_lang::workspace::{Problem, ProblemKind};

use super::document::Positions;
use super::server::Ctx;

/// What the editor shows as the source of every diagnostic.
const SOURCE: &str = "nginx-conf";

/// The codes the server reports: an `allow(...)` naming another one (a lint of a later
/// milestone) is not called unused.
const REPORTED: [&str; 7] = [
    "syntax",
    "bom",
    "include-not-found",
    "include-cycle",
    "root-unmapped",
    "context-pragma",
    "context-pragma-ignored",
];

/// What a file's diagnostics are made of, besides its own text.
pub struct Inputs<'a> {
    /// What the include graphs found in it.
    pub problems: &'a [&'a Problem],
    /// What the checks found in it.
    pub findings: &'a [Finding],
    /// A place in a file as the editor knows it, for related information.
    pub locate:   &'a dyn Fn(&Path, Range<usize>) -> Option<Location>,
}

/// One diagnostic before suppression comments and settings.
struct Candidate {
    code:     String,
    severity: DiagnosticSeverity,
    range:    Range<usize>,
    message:  String,
    related:  Vec<DiagnosticRelatedInformation>,
}

/// The diagnostics of the file `uri`, whose text is `text` and tree `parse`: in text order,
/// without the ones suppression comments or the settings turn off, with the severities the
/// settings choose.
pub fn compute(
    ctx: &Ctx<'_>, uri: &Uri, text: &str, parse: &Parse, inputs: &Inputs<'_>,
) -> Vec<Diagnostic> {
    let lines = Positions::new(text, ctx.encoding);
    let mut candidates = candidates(ctx, uri, &lines, parse, inputs);

    let mut suppressions = Suppressions::of(&parse.tree());
    candidates.retain(|c| !suppressions.suppresses(&c.code, &c.range));
    let known = |code: &str| REPORTED.contains(&code) || check::CODES.contains(&code);
    for unused in suppressions.unused(&known) {
        candidates.push(Candidate {
            message:  format!("`allow({})` suppresses nothing here", unused.code),
            code:     "unused-suppression".to_owned(),
            severity: DiagnosticSeverity::HINT,
            range:    unused.range,
            related:  Vec::new(),
        });
    }

    let mut found: Vec<Diagnostic> = candidates
        .into_iter()
        .filter(|c| ctx.settings.is_enabled(&c.code))
        .map(|c| {
            let severity = ctx
                .settings
                .severity(&c.code)
                .map_or(c.severity, lsp_severity);
            Diagnostic {
                range: lines.range(c.range),
                severity: Some(severity),
                code: Some(NumberOrString::String(c.code)),
                source: Some(SOURCE.to_owned()),
                message: c.message,
                related_information: (!c.related.is_empty()).then_some(c.related),
                ..Diagnostic::default()
            }
        })
        .collect();
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character));
    found
}

/// Every diagnostic of the file, before suppression comments and settings.
fn candidates(
    ctx: &Ctx<'_>, uri: &Uri, lines: &Positions<'_>, parse: &Parse, inputs: &Inputs<'_>,
) -> Vec<Candidate> {
    let related_ok = ctx.client.related_information;
    let mut candidates = Vec::new();
    let mut add = |code: &str, severity, range, message, related| {
        candidates.push(Candidate {
            code: code.to_owned(),
            severity,
            range,
            message,
            related,
        });
    };

    let root = parse.syntax();
    if let Some(bom) = root.first_token().filter(|t| t.kind() == SyntaxKind::Bom) {
        let at = usize::from(bom.text_range().start())..usize::from(bom.text_range().end());
        let message = "UTF-8 byte order mark: nginx reads it as part of the first word".to_owned();
        add("bom", DiagnosticSeverity::ERROR, at, message, Vec::new());
    }
    for error in parse.errors() {
        let related = error
            .hint
            .as_ref()
            .filter(|_| related_ok)
            .map_or_default(|hint| {
                vec![DiagnosticRelatedInformation {
                    location: Location::new(uri.clone(), lines.range(hint.range.clone())),
                    message:  hint.message.clone(),
                }]
            });
        let message = match (&error.hint, related_ok) {
            (Some(hint), false) => format!("{} ({})", error.message, hint.message),
            _ => error.message.clone(),
        };
        add(
            "syntax",
            DiagnosticSeverity::ERROR,
            error.range.clone(),
            message,
            related,
        );
    }
    for problem in inputs.problems {
        let severity = match problem.kind {
            ProblemKind::Cycle(_) => DiagnosticSeverity::ERROR,
            ProblemKind::Unmapped(_) => DiagnosticSeverity::INFORMATION,
            ProblemKind::NotFound(_)
            | ProblemKind::Directory(_)
            | ProblemKind::Unreadable { .. } => DiagnosticSeverity::WARNING,
        };
        let code = problem.kind.code();
        add(
            code,
            severity,
            problem.range.clone(),
            problem.kind.message(),
            Vec::new(),
        );
    }
    for finding in inputs.findings {
        let related = if related_ok {
            finding
                .related
                .iter()
                .filter_map(|r| {
                    Some(DiagnosticRelatedInformation {
                        location: (inputs.locate)(&r.file, r.range.clone())?,
                        message:  r.message.clone(),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        add(
            finding.code,
            lsp_severity(finding.severity),
            finding.range.clone(),
            finding.message.clone(),
            related,
        );
    }

    candidates
}

const fn lsp_severity(severity: Severity) -> DiagnosticSeverity {
    match severity {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
        Severity::Info => DiagnosticSeverity::INFORMATION,
        Severity::Hint => DiagnosticSeverity::HINT,
    }
}
