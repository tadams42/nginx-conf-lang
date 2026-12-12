//! Positions in a file's text: byte offsets turned into the lines and columns messages show, and
//! to and from the positions of the language server protocol.

use line_index::{LineCol, LineIndex, TextSize, WideEncoding};

/// What a protocol position's column counts, as negotiated with the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// Bytes.
    Utf8,
    /// UTF-16 code units, the protocol's default.
    Utf16,
}

/// A 0-based line and column, the column counted in an [`Encoding`]: a position of the language
/// server protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidePosition {
    pub line:   u32,
    pub column: u32,
}

/// A 1-based line and column. The column counts characters, as the CLI's `PATH:LINE:COLUMN`
/// messages do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line:   u32,
    pub column: u32,
}

/// A text with the offsets of its lines, for turning many byte offsets into positions.
///
/// Only `\n` ends a line, as for nginx, so a `\r` before it belongs to its line. The protocol
/// also counts a lone `\r` as a line break; editors normalise line endings, so it doesn't occur.
pub struct Lines<'a> {
    text:  &'a str,
    index: LineIndex,
}

impl<'a> Lines<'a> {
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            index: LineIndex::new(text),
        }
    }

    /// The position of the byte `offset`. An offset past the end is the end of the text, and one
    /// inside a character is the start of that character. Only `\n` ends a line, so a `\r` before
    /// it is the last character of its line.
    ///
    /// # Panics
    ///
    /// If the text is 4 GiB or longer.
    #[must_use]
    pub fn position(&self, offset: usize) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        #[expect(
            clippy::expect_used,
            reason = "the offset is within the text and on a character boundary"
        )]
        let (line_col, wide) = {
            let offset = TextSize::try_from(offset).expect("files are under 4 GiB");
            let line_col = self.index.try_line_col(offset).expect("a valid offset");
            let wide = self
                .index
                .to_wide(WideEncoding::Utf32, line_col)
                .expect("a valid line and column");
            (line_col, wide)
        };
        Position {
            line:   line_col.line.saturating_add(1),
            column: wide.col.saturating_add(1),
        }
    }
}

impl Lines<'_> {
    /// The text.
    #[must_use]
    pub const fn text(&self) -> &str { self.text }

    /// The protocol position of the byte `offset`, clamped like [`Lines::position`]. For the
    /// protocol a `\r\n` ends a line as a whole, so its `\n` has the position of its `\r`: the
    /// end of the line.
    #[must_use]
    pub fn wide_position(&self, offset: usize, encoding: Encoding) -> WidePosition {
        let line = self.position(offset).line;
        let line = line.saturating_sub(1);
        let start = self.line_start(line).unwrap_or(0);
        let end = self.text.floor_char_boundary(offset.min(self.text.len()));
        let end = end.min(start + self.content(start).len());
        let before = self.text.get(start..end).unwrap_or_default();
        let column = match encoding {
            Encoding::Utf8 => before.len(),
            Encoding::Utf16 => before.encode_utf16().count(),
        };
        WidePosition {
            line,
            column: u32::try_from(column).unwrap_or(u32::MAX),
        }
    }

    /// The byte offset of a protocol position. Editors send positions past the end of a line or of
    /// the text, and inside a character: they are clamped to the end of the line (before its
    /// `\r\n` or `\n`), to the end of the text, and to the start of the character.
    #[must_use]
    pub fn offset(&self, position: WidePosition, encoding: Encoding) -> usize {
        let Some(start) = self.line_start(position.line) else {
            return self.text.len();
        };
        let content = self.content(start);
        let mut units = 0_usize;
        let wanted = usize::try_from(position.column).unwrap_or(usize::MAX);
        for (index, ch) in content.char_indices() {
            let width = match encoding {
                Encoding::Utf8 => ch.len_utf8(),
                Encoding::Utf16 => ch.len_utf16(),
            };
            if units + width > wanted {
                return start + index;
            }
            units += width;
        }
        start + content.len()
    }

    /// The text of the line starting at byte `start`, without its `\r\n` or `\n`.
    fn content(&self, start: usize) -> &str {
        let rest = self.text.get(start..).unwrap_or_default();
        let content = rest.split('\n').next().unwrap_or_default();
        content.strip_suffix('\r').unwrap_or(content)
    }

    /// The byte offset where 0-based `line` starts, `None` past the last line.
    fn line_start(&self, line: u32) -> Option<usize> {
        let offset = self.index.offset(LineCol { line, col: 0 })?;
        Some(usize::from(offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_lines_and_characters_from_one() {
        let text = "ab\nčć d\r\nx";
        let lines = Lines::new(text);
        let at = |offset| {
            let Position { line, column } = lines.position(offset);
            (line, column)
        };
        assert_eq!(at(0), (1, 1));
        assert_eq!(at(2), (1, 3));
        assert_eq!(at(3), (2, 1));
        // `č` and `ć` are two bytes each.
        assert_eq!(at(7), (2, 3));
        // Inside `ć`: its start.
        assert_eq!(at(6), (2, 2));
        assert_eq!(at(text.len() - 1), (3, 1));
        assert_eq!(at(text.len()), (3, 2));
        assert_eq!(at(text.len() + 10), (3, 2));
    }

    #[test]
    fn protocol_positions_round_trip_in_both_encodings() {
        // `𝄞` is four bytes and two UTF-16 units, `č` two bytes and one unit.
        let text = "a𝄞b\r\nčx\n";
        let lines = Lines::new(text);
        let wide = |line, column| WidePosition { line, column };
        for (offset, utf8, utf16) in [
            (0, wide(0, 0), wide(0, 0)),
            (1, wide(0, 1), wide(0, 1)),
            (5, wide(0, 5), wide(0, 3)),
            (8, wide(1, 0), wide(1, 0)),
            (10, wide(1, 2), wide(1, 1)),
            (12, wide(2, 0), wide(2, 0)),
        ] {
            assert_eq!(lines.wide_position(offset, Encoding::Utf8), utf8, "{offset}");
            assert_eq!(lines.wide_position(offset, Encoding::Utf16), utf16, "{offset}");
            assert_eq!(lines.offset(utf8, Encoding::Utf8), offset, "{offset}");
            assert_eq!(lines.offset(utf16, Encoding::Utf16), offset, "{offset}");
        }
    }

    #[test]
    fn every_offset_of_a_crlf_text_round_trips() {
        let text = "a\r\n\r\nč𝄞\r\nx\r\n";
        let lines = Lines::new(text);
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for offset in (0..=text.len()).filter(|o| text.is_char_boundary(*o)) {
                let wide = lines.wide_position(offset, encoding);
                // The `\n` of a `\r\n` is the end of its line, where the `\r` is.
                let expected = if text[offset..].starts_with('\n') && text[..offset].ends_with('\r')
                {
                    assert_eq!(wide, lines.wide_position(offset - 1, encoding), "{offset}");
                    offset - 1
                } else {
                    offset
                };
                let back = lines.offset(wide, encoding);
                assert_eq!(back, expected, "{offset} {encoding:?} {wide:?}");
            }
        }
    }

    #[test]
    fn protocol_positions_are_clamped() {
        let text = "a𝄞b\r\nčx\n";
        let lines = Lines::new(text);
        let wide = |line, column| WidePosition { line, column };
        // Past the end of a line: before its `\r\n`.
        assert_eq!(lines.offset(wide(0, 99), Encoding::Utf16), 6);
        // Inside `𝄞`: its start.
        assert_eq!(lines.offset(wide(0, 2), Encoding::Utf16), 1);
        assert_eq!(lines.offset(wide(0, 3), Encoding::Utf8), 1);
        // Past the last line: the end.
        assert_eq!(lines.offset(wide(7, 0), Encoding::Utf8), text.len());
    }
}
