//! `textDocument/foldingRange`: blocks, raw (Lua) bodies, and runs of comment lines.

use lsp_server::ResponseError;
use lsp_types::{FoldingRange, FoldingRangeKind, FoldingRangeParams};
use nginx_conf_lang::syntax::{NodeOrToken, SyntaxKind, SyntaxToken, TextSize};
use nginx_conf_lang::text::Lines;

use super::server::Ctx;

/// Ranges of whole lines. A block folds from the line of its `{` to the line before its `}`, so
/// the `}` stays visible; a block still open at the end of the file to its last line.
pub fn ranges(
    ctx: &Ctx<'_>, params: &FoldingRangeParams,
) -> Result<Option<Vec<FoldingRange>>, ResponseError> {
    let document = ctx.document(&params.text_document.uri)?;
    let lines = Lines::new(&document.text);
    let line = |offset: TextSize| line_of(&lines, offset);
    let mut found = Vec::new();

    for node in document.parse.syntax().descendants() {
        if !matches!(node.kind(), SyntaxKind::Block | SyntaxKind::RawBlock) {
            continue;
        }
        let token = |kind| {
            node.children_with_tokens()
                .filter_map(NodeOrToken::into_token)
                .find(|t: &SyntaxToken| t.kind() == kind)
        };
        let Some(l_brace) = token(SyntaxKind::LBrace) else {
            continue;
        };
        let start = line(l_brace.text_range().start());
        let end = match token(SyntaxKind::RBrace) {
            Some(r_brace) => line(r_brace.text_range().start()).saturating_sub(1),
            None => line(node.text_range().end()),
        };
        if end > start {
            found.push(FoldingRange {
                start_line: start,
                end_line: end,
                ..FoldingRange::default()
            });
        }
    }

    // Own-line comments on consecutive lines.
    let mut run: Option<(u32, u32)> = None;
    let push_run = |run: Option<(u32, u32)>, found: &mut Vec<FoldingRange>| {
        if let Some((start, end)) = run.filter(|(start, end)| end > start) {
            found.push(FoldingRange {
                start_line: start,
                end_line: end,
                kind: Some(FoldingRangeKind::Comment),
                ..FoldingRange::default()
            });
        }
    };
    for token in document.parse.syntax().descendants_with_tokens() {
        let Some(token) = token.into_token() else {
            continue;
        };
        if token.kind() != SyntaxKind::Comment || !own_line(&token) {
            continue;
        }
        let at = line(token.text_range().start());
        run = match run {
            Some((start, end)) if end + 1 == at => Some((start, at)),
            previous => {
                push_run(previous, &mut found);
                Some((at, at))
            }
        };
    }
    push_run(run, &mut found);
    found.sort_by_key(|r| (r.start_line, r.end_line));
    Ok(Some(found))
}

fn line_of(lines: &Lines<'_>, offset: TextSize) -> u32 {
    lines.position(usize::from(offset)).line.saturating_sub(1)
}

/// Whether only whitespace is before the comment on its line.
fn own_line(comment: &SyntaxToken) -> bool {
    let mut previous = comment.prev_token();
    while let Some(token) = previous {
        match token.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Bom => previous = token.prev_token(),
            SyntaxKind::Newline => return true,
            _ => return false,
        }
    }
    true
}
