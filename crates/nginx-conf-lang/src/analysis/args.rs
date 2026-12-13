//! What the words of directive arguments are, as far as the text alone tells: operators,
//! numbers and variable references.

use std::ops::Range;

use crate::syntax::{SyntaxKind, ast};

/// `location` modifiers.
pub const LOCATION_MODIFIERS: [&str; 4] = ["=", "~", "~*", "^~"];

/// `if` operators.
pub const IF_OPERATORS: [&str; 18] = [
    "=", "!=", "~", "~*", "!~", "!~*", "-f", "!-f", "-d", "!-d", "-e", "!-e", "-x", "!-x", "(",
    ")", "!", "&&",
];

/// The `if` operators whose right side is a regex.
pub const IF_REGEX_OPERATORS: [&str; 4] = ["~", "~*", "!~", "!~*"];

/// Whether `text` looks like a number, size or time, for colouring: digits first, then digits, unit
/// letters and at most one `.` (`80`, `10m`, `1h30m`, `1.5`), so an address such as `127.0.0.1` is
/// none.
#[must_use]
pub fn looks_numeric(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || "kKmMgGsShdwy".contains(c))
        && text.matches('.').count() <= 1
}

/// A variable reference in an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableRef<'a> {
    /// The bytes of `$name` or `${name}`.
    pub range:  Range<usize>,
    /// The name, without `$` and braces.
    pub name:   &'a str,
    /// Whether the name is in braces, `${name}`.
    pub braced: bool,
}

impl VariableRef<'_> {
    /// Whether this is a numbered regex capture, `$1` to `$9`, rather than a variable. `${1}` and
    /// `$0` are variables named `1` and `0`, as nginx reads them.
    #[must_use]
    pub fn is_capture(&self) -> bool {
        !self.braced && self.name.starts_with(|c: char| ('1'..='9').contains(&c))
    }
}

/// The variable references in `text`, which starts at byte `base`: `$name` and `${name}`, the
/// name of letters, digits and `_`, and the captures `$1` to `$9`, one digit each, so `$1x` is
/// `$1` and the text `x`. nginx expands them in quoted strings of both kinds, as quotes are gone
/// before it compiles a value.
#[must_use]
pub fn variables(text: &str, base: usize) -> Vec<VariableRef<'_>> {
    let bytes = text.as_bytes();
    let is_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) != Some(&b'$') {
            i += 1;
            continue;
        }
        let braced = bytes.get(i + 1) == Some(&b'{');
        let (name, end) = if braced {
            let close = bytes
                .get(i + 2..)
                .and_then(|rest| rest.iter().position(|b| *b == b'}'));
            match close {
                Some(len) => (text.get(i + 2..i + 2 + len).unwrap_or_default(), i + 3 + len),
                None => ("", i + 1),
            }
        } else if bytes.get(i + 1).is_some_and(|b| (b'1'..=b'9').contains(b)) {
            (text.get(i + 1..i + 2).unwrap_or_default(), i + 2)
        } else {
            let len = bytes
                .get(i + 1..)
                .unwrap_or_default()
                .iter()
                .take_while(|b| is_name(**b))
                .count();
            (text.get(i + 1..i + 1 + len).unwrap_or_default(), i + 1 + len)
        };
        if !name.is_empty() && name.bytes().all(is_name) {
            found.push(VariableRef {
                range: base + i..base + end,
                name,
                braced,
            });
        }
        i = end.max(i + 1);
    }
    found
}

/// The value of an argument as nginx reads it: without its quotes, with `\"`, `\'` and `\\`
/// unescaped.
#[must_use]
pub fn unquote(arg: &ast::Arg) -> String {
    let token = arg.token();
    let text = token.text();
    let inner = match token.kind() {
        SyntaxKind::QuotedString if text.len() >= 2 => text.get(1..text.len() - 1).unwrap_or(text),
        _ => text,
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(escaped @ ('"' | '\'' | '\\')) => out.push(escaped),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_not_addresses() {
        assert!(looks_numeric("80") && looks_numeric("1h30m") && looks_numeric("1.5"));
        assert!(!looks_numeric("127.0.0.1") && !looks_numeric("80/tcp") && !looks_numeric("off"));
    }

    #[test]
    fn variables_plain_and_in_braces() {
        let found: Vec<(Range<usize>, &str)> = variables("'${b}x$1$a-b$ ${'", 10)
            .into_iter()
            .map(|v| (v.range, v.name))
            .collect();
        assert_eq!(found, [(11..15, "b"), (16..18, "1"), (18..20, "a")]);
    }

    #[test]
    fn captures_are_one_digit_from_1() {
        let found: Vec<(&str, bool)> = variables("$12$0x${3}", 0)
            .into_iter()
            .map(|v| (v.name, v.is_capture()))
            .collect();
        assert_eq!(found, [("1", true), ("0x", false), ("3", false)]);
    }
}
