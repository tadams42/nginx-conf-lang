//! `textDocument/signatureHelp` (`language-server.md`, "Capabilities"): the syntax lines of the
//! directive whose arguments the cursor is among, the parameter the cursor's argument fills
//! highlighted. It triggers on a space, so it answers `null` quickly anywhere else.

use lsp_server::ResponseError;
use lsp_types::{
    ParameterInformation, ParameterLabel, SignatureHelp, SignatureHelpParams, SignatureInformation,
};
use nginx_conf_lang::analysis::context::{Place, name, place_at, resolve};
use nginx_conf_lang::analysis::cursor::argument_at;
use nginx_conf_lang::analysis::signature::Signature;
use nginx_conf_lang::syntax::ast::AstNode;

use super::server::Ctx;

pub fn signature_help(
    ctx: &Ctx<'_>, params: &SignatureHelpParams,
) -> Result<Option<SignatureHelp>, ResponseError> {
    let position = &params.text_document_position_params;
    let document = ctx.document(&position.text_document.uri)?;
    let offset = document.lines(ctx.encoding).offset(position.position);
    let Some((directive, index)) = argument_at(&document.parse.syntax(), offset) else {
        return Ok(None);
    };
    let start = usize::from(directive.syntax().text_range().start());
    let mut entries = match place_at(ctx.db, &document.parse.tree(), start, ctx.top) {
        Place::Directives(contexts) => resolve(ctx.db, &directive, contexts),
        Place::Table(_) | Place::Raw => return Ok(None),
    };
    if entries.is_empty() {
        // Misplaced: its syntax is still worth seeing, as for hover.
        entries = name(&directive).map_or_default(|n| ctx.db.named(&n).iter().collect());
    }
    let mut lines: Vec<&str> = Vec::new();
    for line in entries.iter().flat_map(|d| &d.syntax) {
        if !lines.contains(&line.as_str()) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let width = |text: &str| u32::try_from(ctx.encoding.width(text)).unwrap_or(u32::MAX);
    let mut active_signature = None;
    let signatures = lines
        .iter()
        .enumerate()
        .map(|(position, line)| {
            let signature = Signature::of(line);
            let active = signature.active(index);
            if active.is_some() && active_signature.is_none() {
                active_signature = Some(position);
            }
            let parameters = signature
                .parameters
                .iter()
                .map(|range| {
                    ParameterInformation {
                        label:         ParameterLabel::LabelOffsets([
                            width(&line[..range.start]),
                            width(&line[..range.end]),
                        ]),
                        documentation: None,
                    }
                })
                .collect();
            SignatureInformation {
                label:            (*line).to_owned(),
                documentation:    None,
                parameters:       Some(parameters),
                // More arguments than the line takes: an index past every parameter, which VS Code
                // highlights none for. (LSP 3.18 says `null`, which `lsp-types` can't send.)
                active_parameter: Some(active.map_or(u32::MAX, number)),
            }
        })
        .collect();
    Ok(Some(SignatureHelp {
        signatures,
        active_signature: active_signature.map(number),
        active_parameter: None,
    }))
}

/// An index as the protocol's number.
fn number(index: usize) -> u32 { u32::try_from(index).unwrap_or(u32::MAX) }
