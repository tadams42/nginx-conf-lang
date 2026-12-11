//! Typed wrappers over the untyped tree, as in rust-analyzer's `ast` module. Each wraps a
//! [`SyntaxNode`] of one kind and gives names to its parts. They never fail on an incomplete tree:
//! a part that is missing is `None`.

use super::{SyntaxKind, SyntaxNode, SyntaxToken};

/// A typed view of a [`SyntaxNode`] of one kind.
pub trait AstNode: Sized {
    /// `node` as this type, if it has the right kind.
    fn cast(node: SyntaxNode) -> Option<Self>;
    /// The untyped node.
    fn syntax(&self) -> &SyntaxNode;
}

macro_rules! ast_node {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(SyntaxNode);

        impl AstNode for $name {
            fn cast(node: SyntaxNode) -> Option<Self> {
                (node.kind() == SyntaxKind::$name).then_some(Self(node))
            }

            fn syntax(&self) -> &SyntaxNode { &self.0 }
        }
    };
}

ast_node!(
    /// The whole file.
    SourceFile
);
ast_node!(
    /// A directive: name, arguments, then `;`, a block, a raw block or nothing.
    Directive
);
ast_node!(
    /// A directive's name.
    Name
);
ast_node!(
    /// One argument of a directive.
    Arg
);
ast_node!(
    /// `{`, directives, `}`.
    Block
);
ast_node!(
    /// The block of a `*_by_lua_block` directive, whose body is one raw token.
    RawBlock
);

fn children<N: AstNode>(node: &SyntaxNode) -> impl Iterator<Item = N> + use<N> {
    node.children().filter_map(N::cast)
}

fn token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|token| token.kind() == kind)
}

impl SourceFile {
    pub(super) fn new(node: SyntaxNode) -> Self {
        debug_assert_eq!(node.kind(), SyntaxKind::SourceFile);
        Self(node)
    }

    /// The top-level directives.
    pub fn directives(&self) -> impl Iterator<Item = Directive> + use<> { children(&self.0) }
}

impl Directive {
    /// Every directive has a name, so this is only `None` for a hand-built tree.
    #[must_use]
    pub fn name(&self) -> Option<Name> { children(&self.0).next() }

    /// The arguments, in order.
    pub fn args(&self) -> impl Iterator<Item = Arg> + use<> { children(&self.0) }

    /// The `;` that ends the directive.
    #[must_use]
    pub fn semicolon(&self) -> Option<SyntaxToken> { token(&self.0, SyntaxKind::Semicolon) }

    /// The block, unless the directive ends with `;`, has a raw block or is unterminated.
    #[must_use]
    pub fn block(&self) -> Option<Block> { children(&self.0).next() }

    /// The raw block of a `*_by_lua_block` directive.
    #[must_use]
    pub fn raw_block(&self) -> Option<RawBlock> { children(&self.0).next() }

    /// Whether the directive ends with `;`, a block or a raw block. An unterminated directive
    /// runs into a `}` or the end of the file.
    #[must_use]
    pub fn is_terminated(&self) -> bool {
        self.semicolon().is_some() || self.block().is_some() || self.raw_block().is_some()
    }
}

impl Name {
    /// The token: a [`SyntaxKind::Word`], [`SyntaxKind::QuotedString`] or
    /// [`SyntaxKind::ErrorToken`].
    ///
    /// # Panics
    ///
    /// Never for a tree from [`parse`](super::parse): a name always holds one token.
    #[must_use]
    #[expect(clippy::expect_used, reason = "the parser never builds an empty name")]
    pub fn token(&self) -> SyntaxToken { self.0.first_token().expect("a name holds one token") }

    /// The name's text as written, quotes included.
    #[must_use]
    pub fn text(&self) -> String { self.token().text().to_owned() }
}

impl Arg {
    /// The token: a [`SyntaxKind::Word`], [`SyntaxKind::QuotedString`] or
    /// [`SyntaxKind::ErrorToken`].
    ///
    /// # Panics
    ///
    /// Never for a tree from [`parse`](super::parse): an argument always holds one token.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "the parser never builds an empty argument"
    )]
    pub fn token(&self) -> SyntaxToken {
        self.0.first_token().expect("an argument holds one token")
    }

    /// The argument's text as written, quotes included.
    #[must_use]
    pub fn text(&self) -> String { self.token().text().to_owned() }
}

impl Block {
    /// The directives inside, in order.
    pub fn directives(&self) -> impl Iterator<Item = Directive> + use<> { children(&self.0) }

    /// The `{`.
    #[must_use]
    pub fn l_brace(&self) -> Option<SyntaxToken> { token(&self.0, SyntaxKind::LBrace) }

    /// The `}`, missing if the block is still open at the end of the file.
    #[must_use]
    pub fn r_brace(&self) -> Option<SyntaxToken> { token(&self.0, SyntaxKind::RBrace) }
}

impl RawBlock {
    /// The body between the braces, missing if it is empty.
    #[must_use]
    pub fn body(&self) -> Option<SyntaxToken> { token(&self.0, SyntaxKind::RawBody) }

    /// The `}`, missing if the body runs to the end of the file.
    #[must_use]
    pub fn r_brace(&self) -> Option<SyntaxToken> { token(&self.0, SyntaxKind::RBrace) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::parse;

    fn texts(directive: &Directive) -> (String, Vec<String>) {
        (
            directive.name().unwrap().text(),
            directive.args().map(|arg| arg.text()).collect(),
        )
    }

    #[test]
    fn parts_of_directives() {
        let parse = parse(
            "\"a\" 'b' c; # x\nhttp { s { } }\ncontent_by_lua_block { x }\nset_by_lua_block $v {}\nd",
        );
        let directives: Vec<Directive> = parse.tree().directives().collect();
        assert_eq!(directives.len(), 5);

        let [a, http, lua, set, d] = directives.as_slice() else {
            unreachable!()
        };
        assert_eq!(texts(a), ("\"a\"".to_owned(), vec!["'b'".to_owned(), "c".to_owned()]));
        assert_eq!(a.name().unwrap().token().kind(), SyntaxKind::QuotedString);
        assert!(a.semicolon().is_some() && a.block().is_none() && a.is_terminated());

        let block = http.block().unwrap();
        assert!(block.l_brace().is_some() && block.r_brace().is_some());
        let inner: Vec<Directive> = block.directives().collect();
        assert_eq!(inner.len(), 1);
        assert_eq!(inner[0].block().unwrap().directives().count(), 0);
        assert!(http.raw_block().is_none() && http.semicolon().is_none());

        let raw = lua.raw_block().unwrap();
        assert_eq!(raw.body().unwrap().text(), " x ");
        assert!(raw.r_brace().is_some() && lua.block().is_none());

        assert_eq!(texts(set).1, ["$v"]);
        assert!(set.raw_block().unwrap().body().is_none());

        assert!(!d.is_terminated());
    }

    #[test]
    fn unclosed_block_has_no_closing_brace() {
        let parse = parse("http { a;");
        let http = parse.tree().directives().next().unwrap();
        assert!(http.block().unwrap().r_brace().is_none());
        assert!(http.is_terminated());
    }
}
