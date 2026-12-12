//! The safety net (D7): the formatted output must hold the input's tokens and comment words.
//!
//! Both texts are lexed. Their non-trivia tokens (words, quoted strings, `;`, `{`, `}`, raw
//! bodies, the byte order mark) must be identical, byte for byte. A raw body is compared without
//! the whitespace before its first and after its last line break that the formatter changes
//! (rule 39), and, unless it holds a sequence that keeps its indentation, without the spaces and
//! tabs that start its later lines, which the shift of rule 38 replaces. The words of all comments,
//! split on whitespace after the `#`, must be identical too, which allows comments to be
//! re-indented, normalised (`#text` to `# text`) and reflowed, but nothing else.

use super::FormatError;
// The printer's own function: rule 39 lets the formatter change exactly this whitespace, so
// the safety net can't catch a bug in it. Its unit tests in `layout` guard it instead.
use super::layout::{keeps_indentation, raw_body_core};
use crate::syntax::{SyntaxKind, Token, lex};
use crate::text::Lines;

/// A token or comment word, as the safety net compares it.
struct Item {
    /// Where it starts in its text, for the line an error names.
    offset: usize,
    kind:   SyntaxKind,
    text:   String,
}

/// Checks that `output` holds the same tokens and comment words as `input`.
pub(super) fn equivalent(input: &str, output: &str) -> Result<(), FormatError> {
    let before = lex(input).tokens;
    let after = lex(output).tokens;

    let significant = |tokens: &[Token], text: &str| -> Vec<Item> {
        tokens
            .iter()
            .filter(|token| !token.kind.is_trivia())
            .map(|token| {
                let token_text = token.text(text);
                let text = if token.kind == SyntaxKind::RawBody {
                    raw_body_key(raw_body_core(token_text))
                } else {
                    token_text.to_owned()
                };
                Item {
                    offset: token.range.start,
                    kind: token.kind,
                    text,
                }
            })
            .collect()
    };
    compare(
        input,
        &significant(&before, input),
        &significant(&after, output),
        "token",
    )?;

    let words = |tokens: &[Token], text: &str| -> Vec<Item> {
        tokens
            .iter()
            .filter(|token| token.kind == SyntaxKind::Comment)
            .flat_map(|token| {
                let comment = token.text(text);
                comment[1..].split_whitespace().map(move |word| {
                    Item {
                        offset: token.range.start,
                        kind:   token.kind,
                        text:   word.to_owned(),
                    }
                })
            })
            .collect()
    };
    compare(input, &words(&before, input), &words(&after, output), "comment word")
}

/// A raw body as compared. Unless [`keeps_indentation`] protects it, decided here from the body
/// itself, the lines after its first line break lose their leading spaces and tabs, which the
/// shift of rule 38 may change.
fn raw_body_key(body: &str) -> String {
    if keeps_indentation(body) {
        return body.to_owned();
    }
    let Some(first) = body.find('\n') else {
        return body.to_owned();
    };
    let (head, rest) = body.split_at(first + 1);
    let mut key = head.to_owned();
    for line in rest.split_inclusive('\n') {
        key.push_str(line.trim_start_matches([' ', '\t']));
    }
    key
}

/// Compares the input's items with the output's and describes the first difference, with its
/// line in the input.
fn compare(input: &str, before: &[Item], after: &[Item], what: &str) -> Result<(), FormatError> {
    // Only built for an error, since the safety net runs on every format.
    let line = |offset: usize| Lines::new(input).position(offset).line;
    for (index, old) in before.iter().enumerate() {
        match after.get(index) {
            Some(new) if (new.kind, &new.text) == (old.kind, &old.text) => {}
            Some(new) => {
                // The kinds are only worth naming when the texts don't already differ.
                let (old_text, new_text) = if old.text == new.text {
                    (
                        format!("{:?} ({:?})", old.text, old.kind),
                        format!("{:?} ({:?})", new.text, new.kind),
                    )
                } else {
                    (format!("{:?}", old.text), format!("{:?}", new.text))
                };
                return Err(FormatError::Internal(format!(
                    "the {what} {old_text} on line {} would become {new_text}",
                    line(old.offset)
                )));
            }
            None => {
                return Err(FormatError::Internal(format!(
                    "the {what} {:?} on line {} would be lost",
                    old.text,
                    line(old.offset)
                )));
            }
        }
    }
    if let Some(new) = after.get(before.len()) {
        return Err(FormatError::Internal(format!(
            "the output would have an extra {what} {:?}",
            new.text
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
        // Rule 38: the later lines of a body are shifted, unless something keeps them.
        equivalent("x_by_lua_block { a\n  b\n\t c }", "x_by_lua_block { a\n\tb\n c }").unwrap();
        for kept in ["[[", "[=", "\\z", "\\\n", "\\\r\n"] {
            // In a Lua line comment, so that the body lexes the same whatever the sequence.
            let input = format!("x_by_lua_block {{\n  a -- {kept}\n  b\n}}");
            let shifted = format!("x_by_lua_block {{\n    a -- {kept}\n    b\n}}");
            equivalent(&input, &input).unwrap();
            assert!(equivalent(&input, &shifted).is_err(), "{kept:?}");
        }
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
        // A body whose indentation rule 38 keeps, because of the `[[` here.
        assert_eq!(
            internal("x_by_lua_block { [[a\n  b ]] }", "x_by_lua_block { [[a\nb ]] }"),
            "the token \" [[a\\n  b ]] \" on line 1 would become \" [[a\\nb ]] \""
        );
        // A shifted body: only the indentation of its later lines may change.
        assert_eq!(
            internal("x_by_lua_block {\n  a b\n}", "x_by_lua_block {\n    a  b\n}"),
            "the token \"\\na b\\n\" on line 1 would become \"\\na  b\\n\""
        );
    }
}
