//! Quick fixes (`language-server.md`, "Diagnostics catalogue"). The library computes each fix
//! with the diagnostic it mends (`config::check::Fix`); this offers those of the diagnostics the
//! requested range touches, worked out again from the document rather than read back from the
//! editor, so a fix always matches the text it edits.

use std::collections::HashMap;
use std::path::Path;

use lsp_server::ResponseError;
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    TextEdit, WorkspaceEdit,
};

use super::diagnostics;
use super::server::Ctx;

/// The quick fixes for the diagnostics that `params.range` touches.
pub fn actions(
    ctx: &Ctx<'_>, params: &CodeActionParams,
) -> Result<Option<CodeActionResponse>, ResponseError> {
    let wanted = params.context.only.as_ref().is_none_or(|only| {
        only.iter()
            .any(|kind| CodeActionKind::QUICKFIX.as_str().starts_with(kind.as_str()))
    });
    if !wanted {
        return Ok(None);
    }
    let uri = &params.text_document.uri;
    let document = ctx.document(uri)?;
    let path = ctx.ws.path_of(uri);
    let lines = document.lines(ctx.encoding);
    let (start, end) = (lines.offset(params.range.start), lines.offset(params.range.end));

    let found = ctx
        .ws
        .diagnostics(ctx.db, path, &document.parse, ctx.settings);
    let locate = |path: &Path, range| ctx.ws.locate(path, range, ctx.encoding);
    let shown = diagnostics::compute(ctx, uri, &document.text, path, found.clone(), &locate);
    let mut actions = Vec::new();
    for (diagnostic, shown) in found.iter().zip(shown) {
        let touched = diagnostic.range.start <= end && start <= diagnostic.range.end;
        if !touched {
            continue;
        }
        let preferred = diagnostic.fixes.len() == 1;
        for fix in &diagnostic.fixes {
            let edits = fix
                .edits
                .iter()
                .map(|edit| TextEdit::new(lines.range(edit.range.clone()), edit.text.clone()))
                .collect();
            #[expect(clippy::mutable_key_type, reason = "`Uri` is never mutated")]
            let changes = HashMap::from([(uri.clone(), edits)]);
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: fix.title.clone(),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![shown.clone()]),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..WorkspaceEdit::default()
                }),
                is_preferred: Some(preferred),
                ..CodeAction::default()
            }));
        }
    }
    Ok(Some(actions))
}
