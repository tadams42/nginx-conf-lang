//! Comments: the marker (rule 30), control lines (rule 36), and the classification and reflow of
//! comment blocks (rules 31 to 34).
//!
//! A comment block is a run of own-line comments with nothing between them, not even a blank
//! line. Each line is classified on its own, then prose lines are grouped into paragraphs. A
//! paragraph is rewrapped only when one of its lines is longer than the line width (A57).
//! Everything else is printed as it came in, after the marker normalisation, so a comment that fits
//! is never changed beyond that.

use super::width;
use crate::syntax::{SyntaxKind, lex};

/// The rest of a control line after `nginx-conf:`, or `None` for any other comment. Spaces and
/// tabs between `#` and `nginx-conf:` are allowed (D35).
pub(crate) fn control(comment: &str) -> Option<&str> {
    comment
        .strip_prefix('#')?
        .trim_start_matches([' ', '\t'])
        .strip_prefix("nginx-conf:")
}

/// An escape hatch line (rule 36).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Switch {
    Off,
    On,
}

/// Whether `comment` is `# nginx-conf: fmt off` or `fmt on`, spaces between the words aside.
pub(super) fn switch(comment: &str) -> Option<Switch> {
    let mut words = control(comment)?.split_whitespace();
    let switch = match (words.next(), words.next()) {
        (Some("fmt"), Some("off")) => Switch::Off,
        (Some("fmt"), Some("on")) => Switch::On,
        _ => return None,
    };
    words.next().is_none().then_some(switch)
}

/// The comment with its marker normalised (rule 30): `#text` becomes `# text` when the character
/// after `#` is a letter or a digit. Control lines are left alone.
pub(super) fn marker(comment: &str) -> String {
    let text = comment.strip_prefix('#').unwrap_or(comment);
    if text.starts_with(char::is_alphanumeric) && control(comment).is_none() {
        format!("# {text}")
    } else {
        comment.to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A control line, commented-out code or preformatted text: printed as it is.
    Verbatim,
    /// `#` alone, which separates paragraphs.
    Empty,
    /// A list item, whose text starts this many columns after the `#`.
    List(usize),
    /// Prose, unless its indentation makes it preformatted (see [`block`]).
    Prose,
}

struct Line {
    /// The comment, its marker normalised and trailing whitespace removed.
    text:   String,
    /// The spaces between the `#` and the text.
    indent: usize,
    class:  Class,
}

/// The class of one comment line, as far as the line alone decides it. Indentation relative to
/// the block is left to [`block`].
fn classify(comment: &str) -> Class {
    let text = comment.strip_prefix('#').unwrap_or(comment);
    if control(comment).is_some() || is_code(text) {
        return Class::Verbatim;
    }
    if text.is_empty() {
        return Class::Empty;
    }
    // After `#`, prose always has a space: anything else (`##`, `#!`, `#-`, a tab) was left alone
    // by rule 30, and is left alone here too.
    let body = text.trim_start_matches(' ');
    if !text.starts_with(' ') || text.contains('\t') || body.contains("  ") || is_drawing(body) {
        return Class::Verbatim;
    }
    let indent = text.len() - body.len();
    list_marker(body).map_or(Class::Prose, |marker| Class::List(indent + marker + 1))
}

/// Whether the text after `#` is commented-out configuration: it lexes as nginx and ends with
/// `;`, `{` or `}`. A raw block's opening line (`content_by_lua_block {`) counts, though its body
/// is never closed. The test is syntactic, so it doesn't depend on the directive database.
fn is_code(text: &str) -> bool {
    let lexed = lex(text);
    let mut significant = lexed.tokens.iter().filter(|token| !token.kind.is_trivia());
    if significant
        .clone()
        .any(|token| token.kind == SyntaxKind::ErrorToken)
    {
        return false;
    }
    significant
        .rfind(|token| token.kind != SyntaxKind::RawBody)
        .is_some_and(|token| {
            matches!(
                token.kind,
                SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace
            )
        })
}

/// Whether the text has box-drawing characters or is mostly punctuation (banners, rulers, ASCII
/// art): fewer than half of its characters other than whitespace are letters or digits.
fn is_drawing(body: &str) -> bool {
    let mut total = 0_usize;
    let mut alphanumeric = 0_usize;
    for c in body.chars().filter(|c| !c.is_whitespace()) {
        if ('\u{2500}'..='\u{257f}').contains(&c) {
            return true;
        }
        total += 1;
        alphanumeric += usize::from(c.is_alphanumeric());
    }
    alphanumeric * 2 < total
}

/// The length of the list marker that starts `body` (`- `, `* `, `+ `, `N. `, `N) `) without its
/// space, if it is one.
fn list_marker(body: &str) -> Option<usize> {
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let marker = match digits {
        0 if body.starts_with(['-', '*', '+']) => 1,
        0 => return None,
        _ if body[digits..].starts_with(['.', ')']) => digits + 1,
        _ => return None,
    };
    body[marker..].starts_with(' ').then_some(marker)
}

/// The lines of a comment block (own-line comments, trailing whitespace removed) as printed at
/// `indent` columns with a line width of `line_width`, without the indentation.
pub(super) fn block(comments: &[&str], indent: usize, line_width: usize) -> Vec<String> {
    let lines: Vec<Line> = comments
        .iter()
        .map(|comment| {
            let text = marker(comment);
            let class = classify(&text);
            let indent = text[1..].len() - text[1..].trim_start_matches(' ').len();
            Line {
                text,
                indent,
                class,
            }
        })
        .collect();
    // Indentation is measured against the block's first line of prose or list.
    let baseline = lines
        .iter()
        .find(|line| matches!(line.class, Class::Prose | Class::List(_)))
        .map_or(0, |line| line.indent);

    let mut out = Vec::with_capacity(lines.len());
    let mut paragraph = Paragraph::default();
    for line in &lines {
        match line.class {
            Class::Prose if !paragraph.lines.is_empty() && paragraph.hang == Some(line.indent) => {
                // Continues the list item above, indented to its text.
                paragraph.lines.push(line);
            }
            Class::Prose if line.indent >= baseline + 2 => {
                // Indented by 2 or more: preformatted.
                paragraph.flush(indent, line_width, &mut out);
                out.push(line.text.clone());
            }
            Class::Prose => {
                if paragraph.hang.is_some() {
                    paragraph.flush(indent, line_width, &mut out);
                }
                paragraph.lines.push(line);
            }
            Class::List(text) => {
                paragraph.flush(indent, line_width, &mut out);
                paragraph.hang = Some(text);
                paragraph.lines.push(line);
            }
            Class::Verbatim | Class::Empty => {
                paragraph.flush(indent, line_width, &mut out);
                out.push(line.text.clone());
            }
        }
        if line.text.ends_with(':') {
            // Rule 32.
            paragraph.flush(indent, line_width, &mut out);
        }
    }
    paragraph.flush(indent, line_width, &mut out);
    out
}

#[derive(Default)]
struct Paragraph<'a> {
    lines: Vec<&'a Line>,
    /// For a list item, the column after `#` its text starts at, which its later lines hang at.
    hang:  Option<usize>,
}

impl Paragraph<'_> {
    /// Prints the paragraph into `out` and starts a new one. It is rewrapped only when one of its
    /// lines doesn't fit (A57): words joined by single spaces, filled greedily (rule 33). A word
    /// that doesn't fit gets a line of its own and overflows (rule 34).
    fn flush(&mut self, indent: usize, line_width: usize, out: &mut Vec<String>) {
        let lines = std::mem::take(&mut self.lines);
        let hang = self.hang.take();
        let Some(first) = lines.first() else {
            return;
        };
        if lines
            .iter()
            .all(|line| indent + width(&line.text) <= line_width)
        {
            out.extend(lines.iter().map(|line| line.text.clone()));
            return;
        }
        // The first line keeps its `#`, its indentation and its list marker. The others start
        // at the same column, or under the list item's text.
        let (first_prefix, rest_prefix, first_class) = if let Some(column) = hang {
            (
                &first.text[..=column],
                format!("#{}", " ".repeat(column)),
                Class::List(column),
            )
        } else {
            let prefix = &first.text[..=first.indent];
            (prefix, prefix.to_owned(), Class::Prose)
        };
        let words: Vec<&str> = std::iter::once(&first.text[first_prefix.len()..])
            .chain(lines[1..].iter().map(|line| &line.text[1..]))
            .flat_map(str::split_whitespace)
            .collect();
        let columns = Columns { indent, line_width };
        out.extend(fill(&words, first_prefix, &rest_prefix, first_class, columns));
    }
}

/// Where the lines of a comment block start, and how wide they may be, in display columns.
#[derive(Clone, Copy)]
struct Columns {
    indent:     usize,
    line_width: usize,
}

/// Fills `words` into lines greedily (rule 33): each line takes as many words as fit in the line
/// width at the indentation, at least one (rule 34).
///
/// A break must not change how the next run of the formatter reads the lines, or formatting
/// would not be idempotent. So a line must keep its class (the first that of the paragraph's
/// first line, the others prose) and must not end in `:`, which would end the paragraph
/// (rule 32), and the next line must not start with a word that would make it a list item or a
/// control line. Where the greedy break is not allowed, the line gives up
/// words until one is; where none is, it takes words beyond the width until one is.
fn fill(
    words: &[&str], first_prefix: &str, rest_prefix: &str, first_class: Class, columns: Columns,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let (prefix, class) = if out.is_empty() {
            (first_prefix, first_class)
        } else {
            (rest_prefix, Class::Prose)
        };
        let line = |end: usize| format!("{prefix}{}", words[start..end].join(" "));
        let allowed = |end: usize| {
            end == words.len()
                || (!words[end - 1].ends_with(':')
                    && classify(&line(end)) == class
                    && !words[end].starts_with("nginx-conf:")
                    && list_marker(&format!("{} x", words[end])).is_none())
        };
        let mut fits = start + 1;
        while fits < words.len() && columns.indent + width(&line(fits + 1)) <= columns.line_width {
            fits += 1;
        }
        let end = (start + 1..=fits)
            .rev()
            .chain(fits + 1..=words.len())
            .find(|&end| allowed(end))
            .unwrap_or(words.len());
        out.push(line(end));
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_is_normalised_before_letters_and_digits() {
        assert_eq!(marker("#text"), "# text");
        assert_eq!(marker("#1 thing"), "# 1 thing");
        assert_eq!(marker("#listen 80;"), "# listen 80;");
        for kept in [
            "#",
            "# text",
            "##",
            "#!x",
            "#-",
            "#=",
            "#*",
            "#\tx",
            "#nginx-conf: fmt off",
        ] {
            assert_eq!(marker(kept), kept);
        }
    }

    #[test]
    fn control_lines_and_switches() {
        assert_eq!(control("# nginx-conf: fmt off"), Some(" fmt off"));
        assert_eq!(control("#nginx-conf:x"), Some("x"));
        assert_eq!(control("#\t nginx-conf: x"), Some(" x"));
        assert_eq!(control("# nginx-conf x"), None);
        assert_eq!(control("## nginx-conf: x"), None);
        assert_eq!(switch("# nginx-conf: fmt off"), Some(Switch::Off));
        assert_eq!(switch("#nginx-conf:   fmt   on"), Some(Switch::On));
        assert_eq!(switch("# nginx-conf: fmt off now"), None);
        assert_eq!(switch("# nginx-conf: allow(x)"), None);
    }

    #[test]
    fn lines_are_classified() {
        for (comment, class) in [
            ("# nginx-conf: allow(x)", Class::Verbatim),
            ("# listen 80;", Class::Verbatim),
            ("# server {", Class::Verbatim),
            ("# }", Class::Verbatim),
            ("# content_by_lua_block {", Class::Verbatim),
            ("# listen 80; # public", Class::Verbatim),
            ("#", Class::Empty),
            ("# - item", Class::List(3)),
            ("#   * item", Class::List(5)),
            ("# 12. item", Class::List(5)),
            ("# 3) item", Class::List(4)),
            ("# name    value", Class::Verbatim),
            ("# a\tb", Class::Verbatim),
            ("## heading", Class::Verbatim),
            ("# -----", Class::Verbatim),
            ("# | a |", Class::Verbatim),
            ("# │ a", Class::Verbatim),
            ("# Set it to \"on", Class::Prose),
            ("# -x and +y", Class::Prose),
            ("# 1.5 is fine", Class::Prose),
            ("# see {x}", Class::Prose),
            ("#    indented prose", Class::Prose),
        ] {
            assert_eq!(classify(comment), class, "{comment:?}");
        }
    }

    fn long(words: usize) -> String { vec!["word"; words].join(" ") }

    #[test]
    fn only_overlong_paragraphs_are_rewrapped() {
        // Short hand-wrapped lines are kept, however short.
        let short = ["# Self signed certs", "# Don't use them!"];
        assert_eq!(block(&short, 0, 100), short);
        // One line over the width: the whole paragraph is refilled.
        let input = format!("# {}", long(21));
        let lines = [input.as_str(), "# end"];
        let out = block(&lines, 2, 100);
        assert_eq!(out, [format!("# {}", long(19)), "# word word end".to_owned()]);
        assert!(out.iter().all(|line| 2 + line.len() <= 100));
    }

    #[test]
    fn a_word_that_cannot_fit_overflows_alone() {
        let url = format!("https://example.com/{}", "x".repeat(100));
        let input = format!("# see {url} for more");
        assert_eq!(block(&[&input], 0, 100), ["# see", &format!("# {url}"), "# for more"]);
    }

    #[test]
    fn list_items_hang_and_continue() {
        let item = format!("# - {}", long(20));
        let input = [item.as_str(), "#   more", "# after"];
        assert_eq!(
            block(&input, 0, 100),
            [
                format!("# - {}", long(19)),
                "#   word more".to_owned(),
                "# after".to_owned()
            ]
        );
    }

    #[test]
    fn paragraphs_end_at_colons_and_other_classes() {
        let first = format!("# {}:", long(21));
        let input = [first.as_str(), "# listen 80;", "#     indented", "# next"];
        let out = block(&input, 0, 100);
        assert_eq!(out[0], format!("# {}", long(19)));
        assert_eq!(out[1..], ["# word word:", "# listen 80;", "#     indented", "# next"]);
    }

    /// Formats a block twice, asserting the second run changes nothing, and returns it.
    fn stable(comments: &[&str], indent: usize) -> Vec<String> {
        let once = block(comments, indent, 100);
        let again = block(&once.iter().map(String::as_str).collect::<Vec<_>>(), indent, 100);
        assert_eq!(again, once);
        once
    }

    #[test]
    fn breaks_dont_change_how_the_next_run_reads_the_lines() {
        let url = format!("https://example.com/{}", "x".repeat(90));
        // A line may not start with a list marker: `- word` would become a list item, and the
        // indented line below it its continuation.
        let first = format!("# {url} - word");
        let out = stable(&[&first, &format!("#   word {url}")], 6);
        assert_eq!(out[0], format!("# {url} -"));
        // A line may not end in `:`, which would end the paragraph and join the lines after it
        // to the next one.
        let item = format!("# - nginx-conf: nginx-conf: {url} word");
        let out = stable(&["#   word", &item, "# c"], 4);
        assert_eq!(out[1], format!("# - nginx-conf: nginx-conf: {url}"));
        // A word that would start a control line moves with the word before it.
        let words = format!("# {} fmt nginx-conf: fmt off", long(17));
        let out = stable(&[&words], 0);
        assert_eq!(
            out,
            [
                format!("# {}", long(17)),
                "# fmt nginx-conf: fmt off".to_owned()
            ]
        );
    }

    #[test]
    fn rewrapping_keeps_the_first_lines_indentation() {
        let input = format!("#   {}", long(25));
        let out = block(&[&input], 0, 100);
        assert!(out.iter().all(|line| line.starts_with("#   w")), "{out:?}");
        assert_eq!(
            block(&out.iter().map(String::as_str).collect::<Vec<_>>(), 0, 100),
            out
        );
    }
}
