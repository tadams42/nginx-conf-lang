//! Argument counts a documented syntax line allows, for the cross-check against the C flags.
//!
//! The syntax lines use `[ ... ]` for optional parts, ` | ` between alternatives, `...` for
//! repetition and plain words for arguments. A bracket or `|` glued to a word (`address[:port]`,
//! `4k|8k`) is part of that one argument.

/// `(min, max)` argument counts; `max` is `None` when unbounded.
pub type Counts = (usize, Option<usize>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word,
    Open,
    Close,
    Bar,
    Repeat,
}

fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c.is_whitespace() {
            i += 1;
        } else if text_at(&chars, i, "...") {
            tokens.push(Token::Repeat);
            i += 3;
        } else if c == '[' && !glued_group(&chars, i) {
            tokens.push(Token::Open);
            i += 1;
        } else if c == ']' {
            tokens.push(Token::Close);
            i += 1;
        } else if c == '|' {
            tokens.push(Token::Bar);
            i += 1;
        } else {
            // A word, including brackets and bars glued to it, up to whitespace at depth 0.
            let mut depth = 0_i32;
            while let Some(&c) = chars.get(i) {
                if depth == 0_i32 && (c.is_whitespace() || text_at(&chars, i, "...")) {
                    break;
                }
                if depth == 0_i32 && c == ']' {
                    break;
                }
                match c {
                    '[' | '{' | '(' => depth += 1_i32,
                    ']' | '}' | ')' => depth -= 1_i32,
                    '\'' => {
                        // A quoted argument, spaces included.
                        i += 1;
                        while chars.get(i).is_some_and(|&q| q != '\'') {
                            i += 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            tokens.push(Token::Word);
        }
    }
    tokens
}

/// Whether the `[` at `open` starts a group glued to a following word (`[protocol://]address`).
fn glued_group(chars: &[char], open: usize) -> bool {
    let mut depth = 0_i32;
    let mut i = open;
    while let Some(&c) = chars.get(i) {
        match c {
            '[' => depth += 1_i32,
            ']' => {
                depth -= 1_i32;
                if depth == 0_i32 {
                    return chars.get(i + 1).is_some_and(|&n| {
                        !n.is_whitespace() && !matches!(n, '[' | ']' | '|' | '.')
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

fn text_at(chars: &[char], i: usize, s: &str) -> bool {
    s.chars()
        .enumerate()
        .all(|(k, c)| chars.get(i + k) == Some(&c))
}

/// Counts for one syntax line's argument text, `None` if its brackets don't balance.
pub fn counts(text: &str) -> Option<Counts> {
    let tokens = tokenize(text);
    let mut pos = 0;
    let counts = alternatives(&tokens, &mut pos)?;
    (pos == tokens.len()).then_some(counts)
}

fn alternatives(tokens: &[Token], pos: &mut usize) -> Option<Counts> {
    let mut result = sequence(tokens, pos)?;
    while tokens.get(*pos) == Some(&Token::Bar) {
        *pos += 1;
        let next = sequence(tokens, pos)?;
        result = (result.0.min(next.0), max_of(result.1, next.1));
    }
    Some(result)
}

fn sequence(tokens: &[Token], pos: &mut usize) -> Option<Counts> {
    let mut total: Counts = (0, Some(0));
    while let Some(token) = tokens.get(*pos) {
        let item = match token {
            Token::Word => {
                *pos += 1;
                (1, Some(1))
            }
            Token::Open => {
                *pos += 1;
                let inner = alternatives(tokens, pos)?;
                if tokens.get(*pos) != Some(&Token::Close) {
                    return None;
                }
                *pos += 1;
                (0, inner.1)
            }
            Token::Repeat => {
                // Repeats what came before: any number of extra arguments.
                *pos += 1;
                total.1 = None;
                continue;
            }
            Token::Close | Token::Bar => break,
        };
        total = (total.0 + item.0, total.1.zip(item.1).map(|(a, b)| a + b));
    }
    Some(total)
}

fn max_of(a: Option<usize>, b: Option<usize>) -> Option<usize> { a.zip(b).map(|(a, b)| a.max(b)) }

/// Counts allowed by any of several syntax lines.
pub fn union(lines: impl IntoIterator<Item = Option<Counts>>) -> Option<Counts> {
    lines
        .into_iter()
        .reduce(|a, b| a.zip(b).map(|(a, b)| (a.0.min(b.0), max_of(a.1, b.1))))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_of_syntax_lines() {
        assert_eq!(counts(""), Some((0, Some(0))));
        assert_eq!(counts("URL"), Some((1, Some(1))));
        assert_eq!(counts("on | off"), Some((1, Some(1))));
        assert_eq!(counts("4k|8k"), Some((1, Some(1))));
        assert_eq!(counts("[ = | ~ | ~* | ^~ ] uri"), Some((1, Some(2))));
        assert_eq!(counts("address[:port] [default_server] [ssl]"), Some((1, Some(3))));
        assert_eq!(counts("field value [always]"), Some((2, Some(3))));
        assert_eq!(counts("code ... [=[response]] uri"), Some((2, None)));
        assert_eq!(counts("file ... | off"), Some((1, None)));
        assert_eq!(counts("[a [b [c]]]"), Some((0, Some(3))));
        assert_eq!(counts("[a"), None);
        assert_eq!(counts("[protocol://]address"), Some((1, Some(1))));
        assert_eq!(counts("module::function|'sub { ... }'"), Some((1, Some(1))));
        assert_eq!(union([counts("a"), counts("a b c")]), Some((1, Some(3))));
    }
}
