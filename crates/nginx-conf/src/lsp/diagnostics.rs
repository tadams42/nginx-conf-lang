//! The diagnostics of one file (`language-server.md`, "Diagnostics catalogue"). So far the ones
//! a file shows alone, `syntax` and `bom`, and the ones its include graph finds:
//! `include-not-found`, `include-cycle` and `root-unmapped`.

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Uri,
};
use nginx_conf_lang::settings::Severity;
use nginx_conf_lang::syntax::{Parse, SyntaxKind};
use nginx_conf_lang::workspace::{Problem, ProblemKind};

use super::document::Positions;
use super::server::Ctx;

/// What the editor shows as the source of every diagnostic.
const SOURCE: &str = "nginx-conf";

/// The diagnostics of the file `uri`, whose text is `text` and tree `parse`, and on which the
/// include graphs found `problems`: in text order, without the codes the settings turn off and
/// with the severities they choose.
pub fn compute(
    ctx: &Ctx<'_>, uri: &Uri, text: &str, parse: &Parse, problems: &[&Problem],
) -> Vec<Diagnostic> {
    let lines = Positions::new(text, ctx.encoding);
    let mut found = Vec::new();
    let mut add = |code: &str, default: DiagnosticSeverity, at, message: String, related| {
        if !ctx.settings.is_enabled(code) {
            return;
        }
        let severity = ctx.settings.severity(code).map_or(default, |s| {
            match s {
                Severity::Error => DiagnosticSeverity::ERROR,
                Severity::Warning => DiagnosticSeverity::WARNING,
                Severity::Info => DiagnosticSeverity::INFORMATION,
                Severity::Hint => DiagnosticSeverity::HINT,
            }
        });
        found.push(Diagnostic {
            range: lines.range(at),
            severity: Some(severity),
            code: Some(NumberOrString::String(code.to_owned())),
            source: Some(SOURCE.to_owned()),
            message,
            related_information: related,
            ..Diagnostic::default()
        });
    };

    let root = parse.syntax();
    if let Some(bom) = root.first_token().filter(|t| t.kind() == SyntaxKind::Bom) {
        let at = usize::from(bom.text_range().start())..usize::from(bom.text_range().end());
        let message = "UTF-8 byte order mark: nginx reads it as part of the first word".to_owned();
        add("bom", DiagnosticSeverity::ERROR, at, message, None);
    }
    for error in parse.errors() {
        let related = error
            .hint
            .as_ref()
            .filter(|_| ctx.client.related_information)
            .map(|hint| {
                vec![DiagnosticRelatedInformation {
                    location: Location::new(uri.clone(), lines.range(hint.range.clone())),
                    message:  hint.message.clone(),
                }]
            });
        let message = match (&error.hint, ctx.client.related_information) {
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
    for problem in problems {
        let severity = match problem.kind {
            ProblemKind::Cycle(_) => DiagnosticSeverity::ERROR,
            ProblemKind::Unmapped(_) => DiagnosticSeverity::INFORMATION,
            ProblemKind::NotFound(_)
            | ProblemKind::Directory(_)
            | ProblemKind::Unreadable { .. } => DiagnosticSeverity::WARNING,
        };
        let code = problem.kind.code();
        add(code, severity, problem.range.clone(), problem.kind.message(), None);
    }
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character));
    found
}
