//! `textDocument/formatting`: the embedded formatter (A9), the same code as `nginx-conf fmt`.

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::{DocumentFormattingParams, TextEdit};
use nginx_conf_lang::fmt::{FormatError, format as format_text};

use super::document::range;
use super::server::{self, Ctx};

/// One edit replacing the whole text, or none when it is formatted already. The editor's
/// formatting options are ignored: the formatter has none (A5).
///
/// A file with syntax errors gets no edits and no error: format-on-save would otherwise report one
/// on every save, while the `syntax` diagnostics already show what is wrong. A formatter bug
/// (the safety net refusing its own output) is an error, so it is seen.
pub fn format(
    ctx: &Ctx<'_>, params: &DocumentFormattingParams,
) -> Result<Option<Vec<TextEdit>>, ResponseError> {
    let document = ctx.document(&params.text_document.uri)?;
    match format_text(&document.text) {
        Ok(formatted) if formatted == document.text => Ok(Some(Vec::new())),
        Ok(formatted) => {
            let lines = document.lines();
            let whole = range(&lines, 0..document.text.len(), ctx.encoding);
            Ok(Some(vec![TextEdit::new(whole, formatted)]))
        }
        Err(FormatError::Syntax(_)) => Ok(None),
        Err(error @ FormatError::Internal(_)) => {
            tracing::error!("{}: {error}", params.text_document.uri.as_str());
            Err(server::error(ErrorCode::RequestFailed, error.to_string()))
        }
    }
}
