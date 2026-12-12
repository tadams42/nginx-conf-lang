//! An open document: its text and its tree, rebuilt in full on every change (D2).

use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use nginx_conf_lang::syntax::{Parse, parse};
use nginx_conf_lang::text::{Encoding, WideLines, WidePosition};

/// The text of an open document as the editor last sent it, and its tree.
pub struct Document {
    pub version: i32,
    pub text:    String,
    pub parse:   Parse,
}

impl Document {
    pub fn new(version: i32, text: String) -> Self {
        let parse = parse(&text);
        Self {
            version,
            text,
            parse,
        }
    }

    /// The text's lines, for converting positions counted in `encoding`.
    pub fn lines(&self, encoding: Encoding) -> Positions<'_> {
        Positions::new(&self.text, encoding)
    }

    /// The document after `changes`, applied in order: each change's range is a range of the text
    /// the change before it left. A change without a range replaces the whole text.
    pub fn changed(
        &self, version: i32, changes: Vec<TextDocumentContentChangeEvent>, encoding: Encoding,
    ) -> Self {
        let mut text = self.text.clone();
        for change in changes {
            match change.range {
                Some(range) => {
                    let lines = WideLines::new(&text, encoding);
                    let start = lines.offset(wide(range.start));
                    let end = lines.offset(wide(range.end)).max(start);
                    text.replace_range(start..end, &change.text);
                }
                None => text = change.text,
            }
        }
        Self::new(version, text)
    }
}

fn wide(position: Position) -> WidePosition {
    WidePosition {
        line:   position.line,
        column: position.character,
    }
}

/// [`WideLines`] with `lsp-types` positions and ranges.
pub struct Positions<'a>(WideLines<'a>);

impl<'a> Positions<'a> {
    pub fn new(text: &'a str, encoding: Encoding) -> Self { Self(WideLines::new(text, encoding)) }
}

impl Positions<'_> {
    /// The protocol position of byte `offset`.
    pub fn position(&self, offset: usize) -> Position {
        let WidePosition { line, column } = self.0.position(offset);
        Position::new(line, column)
    }

    /// The protocol range of the bytes `range`.
    pub fn range(&self, range: std::ops::Range<usize>) -> Range {
        Range::new(self.position(range.start), self.position(range.end))
    }

    /// The byte offset of a protocol position, clamped into the text.
    pub fn offset(&self, position: Position) -> usize { self.0.offset(wide(position)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(
        range: Option<((u32, u32), (u32, u32))>, text: &str,
    ) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range:        range.map(|((l1, c1), (l2, c2))| {
                Range::new(Position::new(l1, c1), Position::new(l2, c2))
            }),
            range_length: None,
            text:         text.to_owned(),
        }
    }

    #[test]
    fn changes_apply_in_order_each_to_the_previous_text() {
        let doc = Document::new(1, "a 𝄞;\nb;\n".to_owned());
        let changes = vec![
            // After `𝄞` (two UTF-16 units): `a 𝄞x;`.
            change(Some(((0, 4), (0, 4))), "x"),
            // The range counts in the text the first change left.
            change(Some(((0, 5), (1, 1))), "y"),
        ];
        let doc = doc.changed(2, changes, Encoding::Utf16);
        assert_eq!(doc.text, "a 𝄞xy;\n");
        assert_eq!(doc.version, 2_i32);
        let doc = doc.changed(3, vec![change(None, "c;")], Encoding::Utf16);
        assert_eq!(doc.text, "c;");
    }

    #[test]
    fn ranges_past_the_end_are_clamped() {
        let doc = Document::new(1, "a;\n".to_owned());
        let doc = doc.changed(2, vec![change(Some(((0, 9), (5, 0))), "b")], Encoding::Utf8);
        assert_eq!(doc.text, "a;b");
    }
}
