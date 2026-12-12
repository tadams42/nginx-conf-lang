//! Suppression comments (`language-server.md`, "Suppression comments", A32):
//! `# nginx-conf: allow(code, ...)` on its own line.
//!
//! - Directly above a statement it covers that statement, and its block if it has one. Other
//!   own-line comments may sit between the two; a blank line ends the reach.
//! - Before the first directive of a file it covers the whole file.
//! - Above an `include` it covers that `include` only, not the files it brings in: those have allow
//!   comments of their own.
//! - `syntax` can't be suppressed.

use std::ops::Range;

use crate::syntax::ast::{self, AstNode};
use crate::syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// One `allow(...)` comment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Allow {
    /// The comment.
    comment: Range<usize>,
    /// What it covers; empty when it is above nothing.
    covers:  Range<usize>,
    codes:   Vec<String>,
    /// Per code, whether it suppressed something.
    used:    Vec<bool>,
}

/// The allow comments of a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Suppressions {
    allows: Vec<Allow>,
}

/// An allow comment, or one code in it, that suppressed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unused {
    /// The comment.
    pub range: Range<usize>,
    pub code:  String,
}

impl Suppressions {
    /// The allow comments of `file`.
    #[must_use]
    pub fn of(file: &ast::SourceFile) -> Self {
        let root = file.syntax();
        let first_directive = file
            .directives()
            .next()
            .map(|d| usize::from(d.syntax().text_range().start()));
        let whole = usize::from(root.text_range().start())..usize::from(root.text_range().end());
        let mut allows = Vec::new();
        for node in std::iter::once(root.clone())
            .chain(root.descendants().filter(|n| n.kind() == SyntaxKind::Block))
        {
            for token in node
                .children_with_tokens()
                .filter_map(NodeOrToken::into_token)
            {
                let Some(codes) = allow_codes(&token) else {
                    continue;
                };
                if !own_line(&token) {
                    continue;
                }
                let start = usize::from(token.text_range().start());
                let top = node.kind() == SyntaxKind::SourceFile;
                let covers = if top && first_directive.is_none_or(|first| start < first) {
                    whole.clone()
                } else {
                    statement_after(&token).unwrap_or(start..start)
                };
                let used = vec![false; codes.len()];
                allows.push(Allow {
                    comment: start..usize::from(token.text_range().end()),
                    covers,
                    codes,
                    used,
                });
            }
        }
        allows.sort_by_key(|a| a.comment.start);
        Self { allows }
    }

    /// Whether a diagnostic `code` at `range` is suppressed. Marks the allows that do as used.
    pub fn suppresses(&mut self, code: &str, range: &Range<usize>) -> bool {
        if code == "syntax" {
            return false;
        }
        let mut suppressed = false;
        for allow in &mut self.allows {
            if allow.covers.is_empty()
                || range.start < allow.covers.start
                || range.end > allow.covers.end
            {
                continue;
            }
            for (listed, used) in allow.codes.iter().zip(&mut allow.used) {
                if listed == code {
                    *used = true;
                    suppressed = true;
                }
            }
        }
        suppressed
    }

    /// The codes of allow comments that suppressed nothing, of those `known` lists: a code the
    /// server doesn't report yet (a lint of a later milestone) is never called unused.
    #[must_use]
    pub fn unused(&self, known: &dyn Fn(&str) -> bool) -> Vec<Unused> {
        self.allows
            .iter()
            .flat_map(|a| {
                a.codes
                    .iter()
                    .zip(&a.used)
                    .filter(|(code, used)| !**used && known(code))
                    .map(|(code, _)| {
                        Unused {
                            range: a.comment.clone(),
                            code:  code.clone(),
                        }
                    })
            })
            .collect()
    }
}

/// The codes of an `# nginx-conf: allow(a, b)` comment.
fn allow_codes(token: &SyntaxToken) -> Option<Vec<String>> {
    if token.kind() != SyntaxKind::Comment {
        return None;
    }
    let rest = crate::fmt::control(token.text())?.trim();
    let list = rest.strip_prefix("allow")?.trim_start().strip_prefix('(')?;
    let list = list.strip_suffix(')')?;
    Some(
        list.split(',')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Whether nothing but whitespace is before `token` on its line.
fn own_line(token: &SyntaxToken) -> bool {
    let mut previous = token.prev_token();
    while let Some(t) = previous {
        match t.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Bom => previous = t.prev_token(),
            SyntaxKind::Newline => return true,
            _ => return false,
        }
    }
    true
}

/// The statement an allow comment is directly above: the next directive among its siblings,
/// with only whitespace and own-line comments between, and no blank line.
fn statement_after(token: &SyntaxToken) -> Option<Range<usize>> {
    let mut newlines = 0_u32;
    let mut next = token.next_sibling_or_token();
    while let Some(element) = next {
        match &element {
            NodeOrToken::Token(t) => {
                match t.kind() {
                    SyntaxKind::Newline => {
                        newlines += 1_u32;
                        if newlines > 1_u32 {
                            return None;
                        }
                    }
                    SyntaxKind::Whitespace => {}
                    SyntaxKind::Comment => newlines = 0_u32,
                    _ => return None,
                }
            }
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::Directive => {
                return Some(range(node));
            }
            NodeOrToken::Node(_) => return None,
        }
        next = element.next_sibling_or_token();
    }
    None
}

fn range(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::parse;

    /// Which of `(code, needle)` are suppressed in `text`, where `needle` is the text the
    /// diagnostic covers.
    fn suppressed(text: &str, diagnostics: &[(&str, &str)]) -> (Vec<bool>, Vec<String>) {
        let mut suppressions = Suppressions::of(&parse(text).tree());
        let hits = diagnostics
            .iter()
            .map(|(code, needle)| {
                let start = text.find(needle).unwrap();
                suppressions.suppresses(code, &(start..start + needle.len()))
            })
            .collect();
        let unused = suppressions
            .unused(&|_| true)
            .into_iter()
            .map(|u| u.code)
            .collect();
        (hits, unused)
    }

    #[test]
    fn above_a_statement_and_its_block() {
        let text = "# nginx-conf: allow(arity)\nserver {\n  gzip on off;\n}\ngzip a b;\n";
        let (hits, unused) = suppressed(text, &[("arity", "gzip on off"), ("arity", "gzip a b")]);
        // Before the first directive it is the whole file.
        assert_eq!(hits, [true, true]);
        assert!(unused.is_empty());
        let text = "gzip on;\n# nginx-conf: allow(arity, duplicate)\nserver {\n  gzip on off;\n}\n\
                    gzip a b;\n";
        let (hits, unused) = suppressed(text, &[("arity", "gzip on off"), ("arity", "gzip a b")]);
        assert_eq!(hits, [true, false]);
        assert_eq!(unused, ["duplicate"]);
    }

    #[test]
    fn the_whole_file_from_before_the_first_directive() {
        let text = "# licence\n\n# nginx-conf: allow(arity)\n\ngzip a b;\nserver { gzip c d; }\n";
        let (hits, _) = suppressed(text, &[("arity", "gzip a b"), ("arity", "gzip c d")]);
        assert_eq!(hits, [true, true]);
    }

    #[test]
    fn comments_between_but_no_blank_line() {
        let text = "root /;\n# nginx-conf: allow(arity)\n# why\ngzip a b;\n# nginx-conf: \
                    allow(arity)\n\ngzip c d;\n";
        let (hits, unused) = suppressed(text, &[("arity", "gzip a b"), ("arity", "gzip c d")]);
        assert_eq!(hits, [true, false]);
        assert_eq!(unused, ["arity"]);
    }

    #[test]
    fn trailing_comments_and_syntax_errors_are_not_suppressed() {
        let text = "root /;\ngzip a b; # nginx-conf: allow(arity)\n";
        assert_eq!(suppressed(text, &[("arity", "gzip a b")]).0, [false]);
        let text = "# nginx-conf: allow(syntax)\ngzip a b\n";
        assert_eq!(suppressed(text, &[("syntax", "gzip a b")]).0, [false]);
    }

    #[test]
    fn spelling() {
        assert_eq!(
            Suppressions::of(&parse("#nginx-conf:allow( a ,b )\nroot /;\n").tree())
                .unused(&|_| true)
                .len(),
            2
        );
        assert!(
            Suppressions::of(&parse("# nginx-conf: allowed(a)\nroot /;\n").tree())
                .unused(&|_| true)
                .is_empty()
        );
    }
}
