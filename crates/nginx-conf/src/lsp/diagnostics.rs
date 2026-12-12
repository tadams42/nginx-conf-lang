//! The diagnostics of one document (`language-server.md`, "Diagnostics catalogue"). So far the
//! ones a file shows alone: `syntax` and `bom`.

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Uri,
};
use nginx_conf_lang::settings::Severity;
use nginx_conf_lang::syntax::SyntaxKind;

use super::document::{Document, range};
use super::server::Ctx;

/// What the editor shows as the source of every diagnostic.
const SOURCE: &str = "nginx-conf";

/// The diagnostics of `document`, in text order, without the codes the settings turn off and
/// with the severities they choose.
pub fn compute(ctx: &Ctx<'_>, uri: &Uri, document: &Document) -> Vec<Diagnostic> {
    let lines = document.lines();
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
            range: range(&lines, at, ctx.encoding),
            severity: Some(severity),
            code: Some(NumberOrString::String(code.to_owned())),
            source: Some(SOURCE.to_owned()),
            message,
            related_information: related,
            ..Diagnostic::default()
        });
    };

    let root = document.parse.syntax();
    if let Some(bom) = root.first_token().filter(|t| t.kind() == SyntaxKind::Bom) {
        let at = usize::from(bom.text_range().start())..usize::from(bom.text_range().end());
        let message = "UTF-8 byte order mark: nginx reads it as part of the first word".to_owned();
        add("bom", DiagnosticSeverity::ERROR, at, message, None);
    }
    for error in document.parse.errors() {
        let related = error
            .hint
            .as_ref()
            .filter(|_| ctx.client.related_information)
            .map(|hint| {
                vec![DiagnosticRelatedInformation {
                    location: Location::new(
                        uri.clone(),
                        range(&lines, hint.range.clone(), ctx.encoding),
                    ),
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
    found.sort_by_key(|d| (d.range.start.line, d.range.start.character));
    found
}
