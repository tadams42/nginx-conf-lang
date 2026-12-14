//! `textDocument/formatting`: the embedded formatter (A9), the same code as `nginx-conf fmt`.

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::{DocumentFormattingParams, TextEdit};
use nginx_conf_lang::fmt::{FormatError, format as format_text};
use nginx_conf_lang::workspace::ContextSource;

use super::server::{self, Ctx};

/// One edit replacing the whole text, or none when it is formatted already. The options are the
/// document's `format` settings, the settings file's winning over the editor's (A77). The
/// request's `FormattingOptions` (`tabSize`, `insertSpaces`) are ignored, so formatting in the
/// editor matches `nginx-conf fmt`.
///
/// A file with syntax errors gets no edits and no error: format-on-save would otherwise report one
/// on every save, while the `syntax` diagnostics already show what is wrong. A formatter bug
/// (the safety net refusing its own output) is an error, so it is seen. A file that isn't nginx
/// configuration, though the editor took it for one by its name, isn't formatted either (A125).
pub fn format(
    ctx: &Ctx<'_>, params: &DocumentFormattingParams,
) -> Result<Option<Vec<TextEdit>>, ResponseError> {
    let document = ctx.document(&params.text_document.uri)?;
    let uri = &params.text_document.uri;
    if ctx.ws.context(ctx.db, uri, &document.parse).source == ContextSource::Foreign {
        return Ok(None);
    }
    match format_text(&document.text, &ctx.settings.format.options()) {
        Ok(formatted) if formatted == document.text => Ok(Some(Vec::new())),
        Ok(formatted) => {
            let whole = document.lines(ctx.encoding).range(0..document.text.len());
            Ok(Some(vec![TextEdit::new(whole, formatted)]))
        }
        Err(FormatError::Syntax(_)) => Ok(None),
        Err(error @ FormatError::Internal(_)) => {
            tracing::error!("{}: {error}", params.text_document.uri.as_str());
            Err(server::error(ErrorCode::RequestFailed, error.to_string()))
        }
    }
}
