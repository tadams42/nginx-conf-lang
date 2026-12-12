//! The safety net (D7): the formatted output must hold the input's tokens and comment words.
//!
//! Both texts are lexed. Their non-trivia tokens (words, quoted strings, `;`, `{`, `}`, raw
//! bodies, the byte order mark) must be identical, byte for byte. A raw body is compared without
//! the whitespace before its first and after its last line break that the formatter changes
//! (rule 39). The words of all comments, split on whitespace after the `#`, must be identical
//! too, which allows comments to be re-indented, normalised (`#text` to `# text`) and reflowed,
//! but nothing else.

use super::FormatError;
use super::layout::raw_body_core;
use crate::syntax::{SyntaxKind, Token, lex};
use crate::text::Lines;

/// Checks that `output` holds the same tokens and comment words as `input`.
pub(super) fn equivalent(input: &str, output: &str) -> Result<(), FormatError> {
    let before = lex(input).tokens;
    let after = lex(output).tokens;

    let significant = |tokens: &[Token], text: &str| -> Vec<(usize, SyntaxKind, String)> {
        tokens
            .iter()
            .filter(|token| !token.kind.is_trivia())
            .map(|token| {
                let mut token_text = token.text(text);
                if token.kind == SyntaxKind::RawBody {
                    token_text = raw_body_core(token_text);
                }
                (token.range.start, token.kind, token_text.to_owned())
            })
            .collect()
    };
    compare(
        input,
        &significant(&before, input),
        &significant(&after, output),
        "token",
    )?;

    let words = |tokens: &[Token], text: &str| -> Vec<(usize, SyntaxKind, String)> {
        tokens
            .iter()
            .filter(|token| token.kind == SyntaxKind::Comment)
            .flat_map(|token| {
                let comment = token.text(text);
                comment[1..]
                    .split_whitespace()
                    .map(move |word| (token.range.start, token.kind, word.to_owned()))
            })
            .collect()
    };
    compare(input, &words(&before, input), &words(&after, output), "comment word")
}

/// Compares the input's items with the output's and describes the first difference, with its
/// line in the input.
fn compare(
    input: &str, before: &[(usize, SyntaxKind, String)], after: &[(usize, SyntaxKind, String)],
    what: &str,
) -> Result<(), FormatError> {
    // Only built for an error, since the safety net runs on every format.
    let line = |offset: usize| Lines::new(input).position(offset).line;
    for (index, old) in before.iter().enumerate() {
        match after.get(index) {
            Some(new) if (new.1, &new.2) == (old.1, &old.2) => {}
            Some(new) => {
                // The kinds are only worth naming when the texts don't already differ.
                let (old_text, new_text) = if old.2 == new.2 {
                    (
                        format!("{:?} ({:?})", old.2, old.1),
                        format!("{:?} ({:?})", new.2, new.1),
                    )
                } else {
                    (format!("{:?}", old.2), format!("{:?}", new.2))
                };
                return Err(FormatError::Internal(format!(
                    "the {what} {old_text} on line {} would become {new_text}",
                    line(old.0)
                )));
            }
            None => {
                return Err(FormatError::Internal(format!(
                    "the {what} {:?} on line {} would be lost",
                    old.2,
                    line(old.0)
                )));
            }
        }
    }
    if let Some(new) = after.get(before.len()) {
        return Err(FormatError::Internal(format!(
            "the output would have an extra {what} {:?}",
            new.2
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(clippy::panic, reason = "test helper")]
    fn internal(input: &str, output: &str) -> String {
        match equivalent(input, output) {
            Err(FormatError::Internal(message)) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn accepts_whitespace_and_comment_layout_changes() {
        equivalent("a  b;#x  y\n", "a b; # x\n# y\n").unwrap();
        equivalent("x_by_lua_block {   \n  code\n      }", "x_by_lua_block {\n  code\n}").unwrap();
        equivalent("\u{feff}a;", "\u{feff}a;\n").unwrap();
    }

    #[test]
    fn reports_the_first_difference() {
        assert_eq!(
            internal("a b;\nc d;", "a b;\nc e;"),
            "the token \"d\" on line 2 would become \"e\""
        );
        assert_eq!(internal("a b;", "a;"), "the token \"b\" on line 1 would become \";\"");
        assert_eq!(internal("a;", "a;;"), "the output would have an extra token \";\"");
        assert_eq!(internal("a b;", "a b"), "the token \";\" on line 1 would be lost");
        // Two tokens that would run together.
        assert_eq!(
            internal("a \"b\" c;", "a \"b\"c;"),
            "the token \"c\" (Word) on line 1 would become \"c\" (ErrorToken)"
        );
        assert_eq!(
            internal("a; # x y\n", "a; # x\n"),
            "the comment word \"y\" on line 1 would be lost"
        );
        assert_eq!(
            internal("\u{feff}a;", "a;"),
            "the token \"\\u{feff}\" on line 1 would become \"a\""
        );
        assert_eq!(
            internal("x_by_lua_block { a\n  b }", "x_by_lua_block { a\nb }"),
            "the token \" a\\n  b \" on line 1 would become \" a\\nb \""
        );
    }
}
