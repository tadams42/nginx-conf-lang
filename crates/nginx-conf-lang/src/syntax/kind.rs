//! [`SyntaxKind`]: the kind of every token (and, from the parser on, every node) in the tree.

/// The kind of a token or node.
///
/// Token kinds are the lexer's output, see [`lex`](super::lex). Node kinds come with the parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    /// An unquoted argument or directive name: `listen`, `$host`, `foo#bar`, `ok}`.
    Word,
    /// A whole quoted argument, quotes included: `"a b"`, `'x'`.
    QuotedString,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `;`
    Semicolon,
    /// `#` to the end of the line, without the line break.
    Comment,
    /// Spaces and tabs, and a carriage return not followed by a line feed.
    Whitespace,
    /// `\n` or `\r\n`.
    Newline,
    /// The body of a raw block (`content_by_lua_block { ... }`), between the braces.
    RawBody,
    /// A UTF-8 byte order mark at the very start of the file.
    Bom,
    /// Text that is not a valid token. The lexer reports an error for it.
    ErrorToken,
}

impl SyntaxKind {
    /// Whitespace, newlines and comments: tokens nginx skips.
    #[must_use]
    pub fn is_trivia(self) -> bool {
        matches!(self, Self::Whitespace | Self::Newline | Self::Comment)
    }
}
