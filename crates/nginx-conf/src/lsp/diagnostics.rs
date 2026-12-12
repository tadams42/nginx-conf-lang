//! The diagnostics of one file as LSP values. The library decides what they are
//! (`config::diagnostics`); this maps byte ranges to protocol positions and related places to
//! locations, folding them into the message for a client that can't show related information.

use std::ops::Range;
use std::path::Path;

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Uri,
};
use nginx_conf_lang::config::diagnostics::{self, Found};
use nginx_conf_lang::settings::Severity;
use nginx_conf_lang::syntax::Parse;

use super::document::Positions;
use super::server::Ctx;

/// What the editor shows as the source of every diagnostic.
const SOURCE: &str = "nginx-conf";

/// What a file's diagnostics are made of, besides its own text.
pub struct Inputs<'a> {
    /// The file's canonical path, if it has one (an unsaved document has none).
    pub path:   Option<&'a Path>,
    /// What the include graphs and the checks found in it.
    pub found:  Found<'a>,
    /// A place in another file as the editor knows it, for related information.
    pub locate: &'a dyn Fn(&Path, Range<usize>) -> Option<Location>,
}

/// The diagnostics of the file `uri`, whose text is `text` and tree `parse`, in text order.
pub fn compute(
    ctx: &Ctx<'_>, uri: &Uri, text: &str, parse: &Parse, inputs: &Inputs<'_>,
) -> Vec<Diagnostic> {
    let lines = Positions::new(text, ctx.encoding);
    let here = inputs.path.unwrap_or_else(|| Path::new(""));
    let related_ok = ctx.client.related_information;
    diagnostics::of_file(here, parse, inputs.found, ctx.settings)
        .into_iter()
        .map(|d| {
            let message = if related_ok {
                d.message.clone()
            } else {
                d.message_with_related()
            };
            let related: Vec<DiagnosticRelatedInformation> = if related_ok {
                d.related
                    .iter()
                    .filter_map(|r| {
                        let location = if r.file == here {
                            Location::new(uri.clone(), lines.range(r.range.clone()))
                        } else {
                            (inputs.locate)(&r.file, r.range.clone())?
                        };
                        Some(DiagnosticRelatedInformation {
                            location,
                            message: r.message.clone(),
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Diagnostic {
                range: lines.range(d.range),
                severity: Some(lsp_severity(d.severity)),
                code: Some(NumberOrString::String(d.code.name().to_owned())),
                source: Some(SOURCE.to_owned()),
                message,
                related_information: (!related.is_empty()).then_some(related),
                ..Diagnostic::default()
            }
        })
        .collect()
}

const fn lsp_severity(severity: Severity) -> DiagnosticSeverity {
    match severity {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
        Severity::Info => DiagnosticSeverity::INFORMATION,
        Severity::Hint => DiagnosticSeverity::HINT,
    }
}
