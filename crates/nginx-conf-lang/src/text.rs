//! Positions in a file's text: byte offsets turned into the lines and columns messages show.

use line_index::{LineIndex, TextSize, WideEncoding};

/// A 1-based line and column. The column counts characters, as the CLI's `PATH:LINE:COLUMN`
/// messages do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line:   u32,
    pub column: u32,
}

/// A text with the offsets of its lines, for turning many byte offsets into positions.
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
}
