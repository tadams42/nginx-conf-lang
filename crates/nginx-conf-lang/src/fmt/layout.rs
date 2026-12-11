//! Builds a small model of the file from the tree (statements, comments, blank lines), then
//! prints it. Only the printer writes line breaks and indentation. Token text is copied as it is,
//! so line breaks and trailing whitespace inside a token (rules 18 and 38) are never touched.

use rowan::{NodeOrToken, TextSize};
use unicode_width::UnicodeWidthStr;

use super::{INDENT, WIDTH};
use crate::syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

/// One line of a block's contents, or of the file's.
struct Entry {
    /// Whether a blank line comes before it (rules 19 to 22).
    blank_before: bool,
    item:         Item,
}

enum Item {
    /// A comment on its own line, its trailing whitespace removed.
    Comment(String),
    Statement(Statement),
}

struct Statement {
    name:     String,
    /// The arguments, and the comments between them, in order.
    parts:    Vec<Part>,
    end:      End,
    /// A comment after the `;` or the `}` on the same line (rule 27).
    trailing: Option<String>,
}

enum Part {
    /// `glued`: the argument directly follows the previous token, with no whitespace in between
    /// (`"x")`), and is printed that way.
    Arg { text: String, glued: bool },
    /// `own_line`: the comment was on a line of its own, not after a token.
    Comment { text: String, own_line: bool },
}

enum End {
    Semicolon,
    Block(Body),
    /// The body of a raw (Lua) block, between its braces.
    Raw(String),
}

struct Body {
    /// A comment on the line of the block's `{`.
    comment: Option<String>,
    entries: Vec<Entry>,
}

/// Formats the tree of `input`, which must have no syntax errors.
pub(super) fn format_tree(input: &str, root: &SyntaxNode) -> String {
    // The first line break between tokens, not one inside a token: the output's first is then
    // one the printer wrote, so formatting the output again picks the same line ending.
    let first_newline = root
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .find(|token| token.kind() == SyntaxKind::Newline);
    let eol = match first_newline {
        Some(newline) if newline.text() == "\r\n" => "\r\n",
        _ => "\n",
    };
    let body = body(root.children_with_tokens(), false);
    let mut printer = Printer {
        out: String::with_capacity(input.len() + input.len() / 4),
        eol,
    };
    let bom = input.starts_with('\u{feff}');
    if bom {
        printer.out.push('\u{feff}');
    }
    printer.entries(&body.entries, 0);
    if !bom && printer.out.starts_with('\u{feff}') {
        // A word that starts with U+FEFF (`\u{feff}daemon`, after a blank line) would become a
        // byte order mark at the start of the file. A line break before it keeps it a word.
        printer.out.insert_str(0, eol);
    }
    printer.out
}

fn comment_text(text: &str) -> String { text.trim_end_matches([' ', '\t']).to_owned() }

/// The contents of the file (`in_block` false) or of a block: its statements and comments.
fn body(elements: impl Iterator<Item = SyntaxElement>, in_block: bool) -> Body {
    let mut body = Body {
        comment: None,
        entries: Vec::new(),
    };
    // Line breaks since the last statement or comment, or since the `{`.
    let mut newlines = 0_usize;
    for element in elements {
        match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::Directive => {
                body.entries.push(Entry {
                    blank_before: newlines > 1 && !body.entries.is_empty(),
                    item:         Item::Statement(statement(&node)),
                });
                newlines = 0;
            }
            NodeOrToken::Node(_) => {}
            NodeOrToken::Token(token) => {
                match token.kind() {
                    SyntaxKind::Newline => newlines += 1,
                    SyntaxKind::Comment => {
                        let text = comment_text(token.text());
                        let previous = body.entries.last_mut().map(|entry| &mut entry.item);
                        match (newlines, previous) {
                            (0, Some(Item::Statement(statement)))
                                if statement.trailing.is_none() =>
                            {
                                statement.trailing = Some(text);
                            }
                            (0, None) if in_block && body.comment.is_none() => {
                                body.comment = Some(text);
                            }
                            _ => {
                                body.entries.push(Entry {
                                    blank_before: newlines > 1 && !body.entries.is_empty(),
                                    item:         Item::Comment(text),
                                });
                            }
                        }
                        newlines = 0;
                    }
                    _ => {}
                }
            }
        }
    }
    body
}

fn statement(node: &SyntaxNode) -> Statement {
    let mut statement = Statement {
        name:     String::new(),
        parts:    Vec::new(),
        end:      End::Semicolon,
        trailing: None,
    };
    // Where the last name or argument ends, and the line breaks since.
    let mut previous_end: Option<TextSize> = None;
    let mut newlines = 0_usize;
    for element in node.children_with_tokens() {
        match element {
            NodeOrToken::Node(child) => {
                match child.kind() {
                    SyntaxKind::Name => {
                        statement.name = child.text().to_string();
                        previous_end = Some(child.text_range().end());
                        newlines = 0;
                    }
                    SyntaxKind::Arg => {
                        let range = child.text_range();
                        statement.parts.push(Part::Arg {
                            text:  child.text().to_string(),
                            glued: previous_end == Some(range.start()),
                        });
                        previous_end = Some(range.end());
                        newlines = 0;
                    }
                    SyntaxKind::Block => {
                        statement.end = End::Block(body(child.children_with_tokens(), true));
                    }
                    SyntaxKind::RawBlock => {
                        let raw = child
                            .children_with_tokens()
                            .filter_map(NodeOrToken::into_token)
                            .find(|token| token.kind() == SyntaxKind::RawBody)
                            .map_or_else(String::new, |token| token.text().to_owned());
                        statement.end = End::Raw(raw);
                    }
                    _ => {}
                }
            }
            NodeOrToken::Token(token) => {
                match token.kind() {
                    SyntaxKind::Newline => newlines += 1,
                    SyntaxKind::Comment => {
                        statement.parts.push(Part::Comment {
                            text:     comment_text(token.text()),
                            own_line: newlines > 0,
                        });
                        newlines = 0;
                    }
                    _ => {}
                }
            }
        }
    }
    statement
}

/// The display width of `text` in columns (rule 14).
fn width(text: &str) -> usize { text.width() }

/// Where the first argument of each entry starts, for the entries in a run (rules 8 to 13).
fn alignment(entries: &[Entry]) -> Vec<Option<usize>> {
    let mut columns = vec![None; entries.len()];
    let in_run = |entry: &Entry| matches!(&entry.item, Item::Statement(statement) if matches!(statement.end, End::Semicolon));
    let mut start = 0;
    while start < entries.len() {
        if !in_run(&entries[start]) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < entries.len() && in_run(&entries[end]) && !entries[end].blank_before {
            end += 1;
        }
        let run = &entries[start..end];
        if let Some(longest) = run.iter().filter_map(aligned_name_width).max() {
            for (column, entry) in columns[start..end].iter_mut().zip(run) {
                if aligned_name_width(entry).is_some() {
                    *column = Some(longest + 1);
                }
            }
        }
        start = end;
    }
    columns
}

/// The width of the name of a statement whose first argument is aligned. A directive with no
/// argument after its name on the same line has nothing to align (rule 12), and neither has one
/// whose name spans lines.
fn aligned_name_width(entry: &Entry) -> Option<usize> {
    let Item::Statement(statement) = &entry.item else {
        return None;
    };
    match statement.parts.first() {
        Some(Part::Arg { glued: false, .. }) if !statement.name.contains('\n') => {
            Some(width(&statement.name))
        }
        _ => None,
    }
}

/// The body of a raw block as printed: the whitespace after the `{` is dropped when nothing else
/// is on that line, and a `}` alone on its line gets the directive's indentation (rule 39).
/// Everything in between is kept byte for byte (rule 38), and so is a body on one line.
fn raw_body(body: &str, indent: usize) -> String {
    let core = raw_body_core(body);
    let mut text = core.to_owned();
    if core.ends_with('\n') {
        text.push_str(&" ".repeat(indent));
    }
    text
}

/// A raw body without the whitespace [`raw_body`] changes: the spaces and tabs before its first
/// line break when nothing else precedes it, and those after its last line break when nothing
/// follows them. A body on one line is returned whole.
pub(super) fn raw_body_core(body: &str) -> &str {
    let (Some(first), Some(last)) = (body.find('\n'), body.rfind('\n')) else {
        return body;
    };
    let is_blank = |text: &str| text.trim_start_matches([' ', '\t']).is_empty();
    let end = if is_blank(&body[last + 1..]) {
        last + 1
    } else {
        body.len()
    };
    let first_line = body[..first].strip_suffix('\r').unwrap_or(&body[..first]);
    let start = if is_blank(first_line) {
        first_line.len()
    } else {
        0
    };
    &body[start..end]
}

struct Printer {
    out: String,
    eol: &'static str,
}

impl Printer {
    fn start_line(&mut self, indent: usize) { self.out.extend(std::iter::repeat_n(' ', indent)); }

    fn end_line(&mut self) { self.out.push_str(self.eol); }

    fn push(&mut self, text: &str) { self.out.push_str(text); }

    fn entries(&mut self, entries: &[Entry], level: usize) {
        let indent = level * INDENT;
        for (entry, column) in entries.iter().zip(alignment(entries)) {
            if entry.blank_before {
                self.end_line();
            }
            match &entry.item {
                Item::Comment(text) => {
                    self.start_line(indent);
                    self.push(text);
                    self.end_line();
                }
                Item::Statement(statement) => self.statement(statement, level, column),
            }
        }
    }

    fn statement(&mut self, statement: &Statement, level: usize, column: Option<usize>) {
        let indent = level * INDENT;
        let has_comments = statement
            .parts
            .iter()
            .any(|part| matches!(part, Part::Comment { .. }));
        // The space before the first argument: up to the run's column, or one.
        let name_width = width(&statement.name);
        let padding =
            " ".repeat(column.map_or(1, |column| column.saturating_sub(name_width).max(1)));

        self.start_line(indent);
        if has_comments {
            self.wrapped(statement, indent, &padding);
        } else {
            let line = one_line(statement, &padding);
            match statement.end {
                // A directive with a multi-line token is never wrapped.
                End::Semicolon if !line.contains('\n') && indent + width(&line) > WIDTH => {
                    self.wrapped(statement, indent, &padding);
                }
                _ => self.push(&line),
            }
        }

        match &statement.end {
            End::Semicolon => {}
            End::Block(body) => {
                if body.entries.is_empty() && body.comment.is_none() {
                    self.push("}");
                } else {
                    if let Some(comment) = &body.comment {
                        self.push(" ");
                        self.push(comment);
                    }
                    self.end_line();
                    self.entries(&body.entries, level + 1);
                    self.start_line(indent);
                    self.push("}");
                }
            }
            End::Raw(raw) => {
                self.push(&raw_body(raw, indent));
                self.push("}");
            }
        }
        if let Some(comment) = &statement.trailing {
            self.push(" ");
            self.push(comment);
        }
        self.end_line();
    }

    /// The wrapped layout (rule 16): the name and the first argument on the first line, every
    /// further argument on a line of its own, one level deeper. A comment between the arguments
    /// stays after the token it followed, or on its own line (rule 29). Ends with the `;` or `{`
    /// written, on the line it belongs to.
    fn wrapped(&mut self, statement: &Statement, indent: usize, padding: &str) {
        self.push(&statement.name);
        // Whether the current line ends in a comment, so nothing can follow on it.
        let mut closed = false;
        for (index, part) in statement.parts.iter().enumerate() {
            match part {
                Part::Arg { text, glued } => {
                    if index == 0 {
                        if !glued {
                            self.push(padding);
                        }
                    } else if !glued {
                        self.end_line();
                        self.start_line(indent + INDENT);
                    }
                    self.push(text);
                    closed = false;
                }
                Part::Comment { text, own_line } => {
                    if *own_line {
                        self.end_line();
                        self.start_line(indent + INDENT);
                    } else {
                        self.push(" ");
                    }
                    self.push(text);
                    closed = true;
                }
            }
        }
        match (&statement.end, closed) {
            (End::Semicolon, false) => self.push(";"),
            (End::Semicolon, true) => {
                self.end_line();
                self.start_line(indent + INDENT);
                self.push(";");
            }
            (_, false) => self.push(" {"),
            (_, true) => {
                self.end_line();
                self.start_line(indent);
                self.push("{");
            }
        }
    }
}

/// The statement up to and including its `;` or `{`, on one line, the first argument after
/// `padding`.
fn one_line(statement: &Statement, padding: &str) -> String {
    let mut line = statement.name.clone();
    for (index, part) in statement.parts.iter().enumerate() {
        if let Part::Arg { text, glued } = part {
            if !glued {
                line.push_str(if index == 0 { padding } else { " " });
            }
            line.push_str(text);
        }
    }
    line.push_str(match statement.end {
        End::Semicolon => ";",
        End::Block(_) | End::Raw(_) => " {",
    });
    line
}
