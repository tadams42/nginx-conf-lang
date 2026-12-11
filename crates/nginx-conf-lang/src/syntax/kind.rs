//! [`SyntaxKind`]: the kind of every token and node in the tree, and the [`rowan`] glue.

/// The kind of a token or node.
///
/// Token kinds are the lexer's output, see [`lex`](super::lex). Node kinds are the parser's, see
/// [`parse`](super::parse). The tree shape is described in `syntax.md` ("Tree shape").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // Tokens.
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

    // Nodes.
    /// The whole file.
    SourceFile,
    /// A name, its arguments, then a `;`, a [`Block`](Self::Block) or a
    /// [`RawBlock`](Self::RawBlock), or nothing if the directive is unterminated.
    Directive,
    /// A directive's name: its first token.
    Name,
    /// One argument of a directive: one token.
    Arg,
    /// `{`, the directives inside, `}` (missing at the end of the file).
    Block,
    /// The block of a `*_by_lua_block` directive: `{`, its [`RawBody`](Self::RawBody), `}`.
    RawBlock,
    /// Something the parser could not place: a `;` or `}` without a directive, or a block
    /// without one.
    Error,
}

impl SyntaxKind {
    /// Every kind, in declaration order, so that `ALL[kind as usize] == kind`.
    const ALL: [Self; 18] = [
        Self::Word,
        Self::QuotedString,
        Self::LBrace,
        Self::RBrace,
        Self::Semicolon,
        Self::Comment,
        Self::Whitespace,
        Self::Newline,
        Self::RawBody,
        Self::Bom,
        Self::ErrorToken,
        Self::SourceFile,
        Self::Directive,
        Self::Name,
        Self::Arg,
        Self::Block,
        Self::RawBlock,
        Self::Error,
    ];

    /// Whitespace, newlines and comments: tokens nginx skips.
    #[must_use]
    pub fn is_trivia(self) -> bool {
        matches!(self, Self::Whitespace | Self::Newline | Self::Comment)
    }
}

impl From<SyntaxKind> for rowan::SyntaxKind {
    #[expect(clippy::as_conversions, reason = "a fieldless `repr(u16)` enum")]
    fn from(kind: SyntaxKind) -> Self { Self(kind as u16) }
}

/// The [`rowan::Language`] of nginx configuration files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NginxLanguage {}

impl rowan::Language for NginxLanguage {
    type Kind = SyntaxKind;

    /// # Panics
    ///
    /// If `raw` doesn't come from a [`SyntaxKind`]. Trees are only built by this crate, so it
    /// always does.
    #[expect(clippy::expect_used, reason = "only this crate builds trees")]
    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        *SyntaxKind::ALL
            .get(usize::from(raw.0))
            .expect("a raw kind from this crate")
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind { kind.into() }
}

/// A node of the tree.
pub type SyntaxNode = rowan::SyntaxNode<NginxLanguage>;
/// A token of the tree.
pub type SyntaxToken = rowan::SyntaxToken<NginxLanguage>;
/// A node or a token.
pub type SyntaxElement = rowan::SyntaxElement<NginxLanguage>;

#[cfg(test)]
mod tests {
    use rowan::Language;

    use super::*;

    #[test]
    fn all_lists_every_kind_at_its_index() {
        for (index, &kind) in SyntaxKind::ALL.iter().enumerate() {
            assert_eq!(usize::from(rowan::SyntaxKind::from(kind).0), index);
            assert_eq!(NginxLanguage::kind_from_raw(kind.into()), kind);
        }
        // A new kind makes this match non-exhaustive, a reminder to add it to `ALL`.
        let last = SyntaxKind::ALL[SyntaxKind::ALL.len() - 1];
        match last {
            SyntaxKind::Word
            | SyntaxKind::QuotedString
            | SyntaxKind::LBrace
            | SyntaxKind::RBrace
            | SyntaxKind::Semicolon
            | SyntaxKind::Comment
            | SyntaxKind::Whitespace
            | SyntaxKind::Newline
            | SyntaxKind::RawBody
            | SyntaxKind::Bom
            | SyntaxKind::ErrorToken
            | SyntaxKind::SourceFile
            | SyntaxKind::Directive
            | SyntaxKind::Name
            | SyntaxKind::Arg
            | SyntaxKind::Block
            | SyntaxKind::RawBlock
            | SyntaxKind::Error => {}
        }
    }
}
