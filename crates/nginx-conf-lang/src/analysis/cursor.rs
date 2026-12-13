//! What is at a byte offset of a file, for requests that point at one: the directive name there,
//! or the place where a name would go.

use std::ops::Range;

use crate::syntax::ast::{self, AstNode};
use crate::syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// The directive whose name is at `offset` or ends there (the cursor at the end of a word), and
/// the bytes of the name.
#[must_use]
pub fn name_at(root: &SyntaxNode, offset: usize) -> Option<(ast::Directive, Range<usize>)> {
    let token = root
        .token_at_offset(TextSize::try_from(offset).ok()?)
        .find(|t| t.parent().is_some_and(|p| p.kind() == SyntaxKind::Name))?;
    let directive = token
        .parent()
        .and_then(|name_node| name_node.parent())
        .and_then(ast::Directive::cast)?;
    Some((directive, span(&token)))
}

/// If `offset` is where a directive name goes, the bytes of the name there: the whole word under
/// the cursor, or empty when nothing is typed yet. A name starts a statement: it follows the start
/// of the file, `;`, `{` or `}`. Inside comments, strings and raw bodies, and at argument
/// positions, it is `None`.
#[must_use]
pub fn name_slot(root: &SyntaxNode, offset: usize) -> Option<Range<usize>> {
    let token = root
        .token_at_offset(TextSize::try_from(offset).ok()?)
        .left_biased();
    let Some(token) = token else {
        return Some(offset..offset);
    };
    let start = usize::from(token.text_range().start());
    match token.kind() {
        SyntaxKind::Word if token.parent().is_some_and(|p| p.kind() == SyntaxKind::Name) => {
            Some(span(&token))
        }
        SyntaxKind::Word
        | SyntaxKind::QuotedString
        | SyntaxKind::RawBody
        | SyntaxKind::ErrorToken => None,
        SyntaxKind::Comment if offset > start => None,
        SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace => Some(offset..offset),
        _ => {
            previous_significant(&token)
                .is_none_or(|t| {
                    matches!(
                        t.kind(),
                        SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace
                    )
                })
                .then_some(offset..offset)
        }
    }
}

/// If `offset` is among the arguments of a directive, that directive and the index of the argument
/// there: the one the cursor is in or at the end of, or the next one when the cursor is in the
/// space after the name or an argument. On the name, past the `;` or `{`, in a comment and in a raw
/// body it is `None`. An unterminated directive runs on over line breaks, as nginx reads it.
#[must_use]
pub fn argument_at(root: &SyntaxNode, offset: usize) -> Option<(ast::Directive, usize)> {
    let token = root
        .token_at_offset(TextSize::try_from(offset).ok()?)
        .left_biased()?;
    let start = usize::from(token.text_range().start());
    if token.kind() == SyntaxKind::Comment && offset > start {
        return None;
    }
    // The last token before the cursor that nginx reads: a name or an argument, if the cursor is
    // among the arguments.
    let last = if token.kind().is_trivia() || token.kind() == SyntaxKind::Bom {
        previous_significant(&token)?
    } else {
        token
    };
    let holder = last.parent()?;
    if !matches!(holder.kind(), SyntaxKind::Name | SyntaxKind::Arg) {
        return None;
    }
    let directive = holder.parent().and_then(ast::Directive::cast)?;
    if holder.kind() == SyntaxKind::Name && offset <= usize::from(last.text_range().end()) {
        return None;
    }
    let index = directive
        .args()
        .filter(|arg| usize::from(arg.syntax().text_range().end()) < offset)
        .count();
    Some((directive, index))
}

/// The bytes of `token`.
fn span(token: &SyntaxToken) -> Range<usize> {
    usize::from(token.text_range().start())..usize::from(token.text_range().end())
}

/// The last token before `token` that isn't whitespace, a line break, a comment or the BOM.
fn previous_significant(token: &SyntaxToken) -> Option<SyntaxToken> {
    let mut previous = token.prev_token();
    while let Some(t) = previous {
        if !t.kind().is_trivia() && t.kind() != SyntaxKind::Bom {
            return Some(t);
        }
        previous = t.prev_token();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::parse;

    /// `f` at the `$0` of `fixture`, with the ranges it returns as text.
    fn at(fixture: &str, f: impl Fn(&SyntaxNode, usize) -> Option<Range<usize>>) -> Option<String> {
        let offset = fixture.find("$0")?;
        let text = fixture.replacen("$0", "", 1);
        f(&parse(&text).syntax(), offset).map(|range| text[range].to_owned())
    }

    #[test]
    fn names_under_or_before_the_cursor() {
        let name = |root: &SyntaxNode, offset| name_at(root, offset).map(|(_, range)| range);
        assert_eq!(at("http { send$0file on; }", name).as_deref(), Some("sendfile"));
        assert_eq!(at("http { sendfile$0 on; }", name).as_deref(), Some("sendfile"));
        assert_eq!(at("http { sendfile o$0n; }", name), None);
    }

    #[test]
    fn arguments_under_or_after_the_cursor() {
        let arg = |root: &SyntaxNode, offset| {
            argument_at(root, offset).map(|(directive, index)| {
                let name = directive.name().map_or_default(|n| n.text());
                format!("{name} {index}")
            })
        };
        let at = |fixture: &str| {
            let offset = fixture.find("$0").unwrap();
            arg(&parse(&fixture.replacen("$0", "", 1)).syntax(), offset)
        };
        assert_eq!(at("http { gzip $0 }").as_deref(), Some("gzip 0"));
        assert_eq!(at("http { gzip o$0n; }").as_deref(), Some("gzip 0"));
        assert_eq!(at("http { gzip on$0; }").as_deref(), Some("gzip 0"));
        assert_eq!(at("http { gzip on $0; }").as_deref(), Some("gzip 1"));
        assert_eq!(at("listen 80 \"$0x\";").as_deref(), Some("listen 1"));
        // Unterminated: the next line's words are its arguments, as nginx reads them.
        assert_eq!(at("gzip $0\nsendfile on;").as_deref(), Some("gzip 0"));
        assert_eq!(at("gzip on\n$0").as_deref(), Some("gzip 1"));
        // Not among arguments.
        for fixture in [
            "http { gzi$0p on; }",
            "http { gzip$0 on; }",
            "http { gzip on;$0 }",
            "http { $0}",
            "http {$0 gzip on; }",
            "gzip on; # a $0comment",
            "content_by_lua_block { ngx.say($0) }",
            "$0",
        ] {
            assert_eq!(at(fixture), None, "{fixture}");
        }
    }

    #[test]
    fn slots_start_statements() {
        assert_eq!(at("http { liste$0 }", name_slot).as_deref(), Some("liste"));
        assert_eq!(at("http { a on; $0 }", name_slot).as_deref(), Some(""));
        assert_eq!(at("$0", name_slot).as_deref(), Some(""));
        assert_eq!(at("http { sendfile $0 }", name_slot), None);
        assert_eq!(at("# comm$0ent", name_slot), None);
    }
}
