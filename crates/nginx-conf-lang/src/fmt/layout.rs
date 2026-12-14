//! Builds a small model of the file from the tree (statements, comments, blank lines), then
//! prints it. Only the printer writes line breaks and indentation. Token text is copied as it is,
//! so line breaks and trailing whitespace inside a token (rules 18 and 38) are never touched.

use rowan::{NodeOrToken, TextSize};

use super::comment::{self, Switch};
use super::{Options, width};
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
    /// The lines between `# nginx-conf: fmt off` and `fmt on`, or the end of the block, as
    /// written (rule 36). The text ends in a line break when a `fmt on` follows.
    Verbatim(String),
}

struct Statement {
    name:     String,
    /// The arguments, and the comments between them, in order.
    parts:    Vec<Part>,
    end:      End,
    /// A comment after the `;` or the `}` on the same line (rule 27).
    trailing: Option<String>,
    /// Whether the input had a line break before an argument other than the first.
    split:    bool,
}

impl Statement {
    /// Whether the statement keeps the wrapped layout (rule 16) though it fits on one line: the
    /// author split it, and it has two quoted arguments or more, pieces of one string such as a
    /// `log_format`'s (rule 15, A124).
    fn keeps_wrapped(&self) -> bool {
        self.split
            && matches!(self.end, End::Semicolon)
            && self
                .parts
                .iter()
                .filter(
                    |part| matches!(part, Part::Arg { text, .. } if text.starts_with(['"', '\''])),
                )
                .count()
                >= 2
    }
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
pub(super) fn format_tree(input: &str, root: &SyntaxNode, options: &Options) -> String {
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
    let body = body(input, root.children_with_tokens(), false);
    let mut printer = Printer {
        out: String::with_capacity(input.len() + input.len() / 4),
        eol,
        options,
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

/// A comment without its trailing whitespace (rule 23). A `\r` counts: one is only left at the end
/// of a comment when no `\n` follows it, and the line break the printer adds would turn it into a
/// CRLF (A66).
fn comment_text(text: &str) -> String { text.trim_end_matches([' ', '\t', '\r']).to_owned() }

/// A `fmt off` region of a body (rule 36), while the elements after the `fmt off` line are read.
struct FmtOffRegion {
    /// The offset after the `fmt off` line, once its line break has been read.
    start:      Option<usize>,
    /// The end of the last statement or comment in the region.
    end:        usize,
    /// The offset after the last line break in the region.
    line_start: usize,
    /// Line breaks since the last statement or comment.
    newlines:   usize,
}

impl FmtOffRegion {
    fn new() -> Self {
        Self {
            start:      None,
            end:        0,
            line_start: 0,
            newlines:   0,
        }
    }

    /// Reads the next element of the body. At an own-line `fmt on`, returns the region's text, up
    /// to the start of that line, and the `fmt on` comment.
    fn step(&mut self, input: &str, element: &SyntaxElement) -> Option<(String, String)> {
        let end = usize::from(element.text_range().end());
        let NodeOrToken::Token(token) = element else {
            self.end = end;
            self.newlines = 0;
            return None;
        };
        match token.kind() {
            SyntaxKind::Newline => {
                if self.start.is_none() {
                    self.start = Some(end);
                    self.end = end;
                }
                self.line_start = end;
                self.newlines += 1;
            }
            // The block's `}` ends the region but isn't part of it.
            SyntaxKind::Whitespace | SyntaxKind::RBrace => {}
            SyntaxKind::Comment
                if self.newlines > 0
                    && comment::switch(&comment_text(token.text())) == Some(Switch::On) =>
            {
                let start = self.start.unwrap_or(self.line_start);
                return Some((
                    input[start..self.line_start].to_owned(),
                    comment_text(token.text()),
                ));
            }
            _ => {
                self.end = end;
                self.newlines = 0;
            }
        }
        None
    }

    /// The region's text when the body ends without a `fmt on`: up to its last statement or
    /// comment, or `None` if it has none. A `\r` ending a last comment is dropped, as in
    /// [`comment_text`] (A66).
    fn rest(&self, input: &str) -> Option<String> {
        let start = self.start?;
        (self.end > start).then(|| input[start..self.end].trim_end_matches('\r').to_owned())
    }
}

/// The contents of the file (`in_block` false) or of a block: its statements and comments.
fn body(input: &str, elements: impl Iterator<Item = SyntaxElement>, in_block: bool) -> Body {
    let mut body = Body {
        comment: None,
        entries: Vec::new(),
    };
    // Line breaks since the last statement or comment, or since the `{`.
    let mut newlines = 0_usize;
    let mut off: Option<FmtOffRegion> = None;
    for element in elements {
        if let Some(region) = &mut off {
            if let Some((text, on)) = region.step(input, &element) {
                off = None;
                newlines = 0;
                for item in [Item::Verbatim(text), Item::Comment(on)] {
                    body.entries.push(Entry {
                        blank_before: false,
                        item,
                    });
                }
            }
            continue;
        }
        match element {
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::Directive => {
                body.entries.push(Entry {
                    blank_before: newlines > 1 && !body.entries.is_empty(),
                    item:         Item::Statement(statement(input, &node)),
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
                                if comment::switch(&text) == Some(Switch::Off) {
                                    off = Some(FmtOffRegion::new());
                                }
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
    // No `fmt on`: the region runs to the end of the block, or of the file.
    if let Some(text) = off.and_then(|region| region.rest(input)) {
        body.entries.push(Entry {
            blank_before: false,
            item:         Item::Verbatim(text),
        });
    }
    body
}

fn statement(input: &str, node: &SyntaxNode) -> Statement {
    let mut statement = Statement {
        name:     String::new(),
        parts:    Vec::new(),
        end:      End::Semicolon,
        trailing: None,
        split:    false,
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
                        let first = !statement
                            .parts
                            .iter()
                            .any(|part| matches!(part, Part::Arg { .. }));
                        statement.split |= newlines > 0 && !first;
                        statement.parts.push(Part::Arg {
                            text:  child.text().to_string(),
                            glued: previous_end == Some(range.start()),
                        });
                        previous_end = Some(range.end());
                        newlines = 0;
                    }
                    SyntaxKind::Block => {
                        statement.end = End::Block(body(input, child.children_with_tokens(), true));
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

/// Where the first argument of each entry starts, for the entries in a run (rules 8 to 13), the
/// entries being `indent` columns in and the lines `line_width` wide.
fn alignment(entries: &[Entry], indent: usize, line_width: usize) -> Vec<Option<usize>> {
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
        // A directive that fits on one line by itself but not at the run's column leaves the
        // run (rule 10, A123). The column stays: the directive setting it has one space after
        // its name either way, so it never leaves.
        if let Some(longest) = run.iter().filter_map(aligned_name_width).max() {
            for (column, entry) in columns[start..end].iter_mut().zip(run) {
                if aligned_name_width(entry).is_some()
                    && !only_fits_alone(entry, longest + 1, indent, line_width)
                {
                    *column = Some(longest + 1);
                }
            }
        }
        start = end;
    }
    columns
}

/// Whether `entry`, a directive `indent` columns in, would be wrapped with its first argument at
/// `column` but fits in `line_width` with one space before it (rules 10 and 15).
fn only_fits_alone(entry: &Entry, column: usize, indent: usize, line_width: usize) -> bool {
    let Item::Statement(statement) = &entry.item else {
        return false;
    };
    if statement.keeps_wrapped()
        || statement
            .parts
            .iter()
            .any(|part| matches!(part, Part::Comment { .. }))
    {
        return false;
    }
    let fits = |padding: usize| {
        let line = one_line(statement, &" ".repeat(padding));
        line.contains('\n') || indent + width(&line) <= line_width
    };
    let padding = column.saturating_sub(width(&statement.name)).max(1);
    !fits(padding) && fits(1)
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

/// The body of a raw block of a directive at `level`, as printed: the whitespace after the `{` is
/// dropped when nothing else is on that line, the lines are shifted to the block's content
/// indentation (rule 38), and a `}` alone on its line gets the directive's indentation (rule 39).
/// A body on one line is kept byte for byte, and so is one [`keeps_indentation`] protects.
fn raw_body(body: &str, level: usize, options: &Options) -> String {
    let core = raw_body_core(body);
    let mut text = if keeps_indentation(core) {
        core.to_owned()
    } else {
        shift(core, &options.indentation(level + 1))
    };
    if core.ends_with('\n') {
        text.push_str(&options.indentation(level));
    }
    text
}

/// Whether a raw body holds a sequence that can open a Lua string spanning lines, whose lines a
/// shift would change: `[[`, `[=`, `\z`, or a backslash right before a line break (rule 38, D55).
/// The safety net calls it on its own, on the input.
pub(super) fn keeps_indentation(body: &str) -> bool {
    ["[[", "[=", "\\z", "\\\n", "\\\r\n"]
        .iter()
        .any(|sequence| body.contains(sequence))
}

/// Whether a line of a raw body is blank: only spaces, tabs and its line break, `\r\n` included.
fn is_blank_line(line: &str) -> bool { line.trim_matches([' ', '\t', '\r', '\n']).is_empty() }

/// The lines of `body` after its first line break, with the indentation all its non-blank lines
/// start with (compared byte for byte) replaced by `indentation` (rule 38). The first line, blank
/// lines, and everything after the common indentation are kept byte for byte.
fn shift(body: &str, indentation: &str) -> String {
    let Some(first) = body.find('\n') else {
        return body.to_owned();
    };
    let (head, rest) = body.split_at(first + 1);
    let lines: Vec<&str> = rest.split_inclusive('\n').collect();
    let leading = |line: &str| -> usize { line.len() - line.trim_start_matches([' ', '\t']).len() };
    let mut common: Option<&str> = None;
    for line in lines.iter().filter(|line| !is_blank_line(line)) {
        let indent = &line[..leading(line)];
        common = Some(common.map_or(indent, |common| {
            let same = common
                .bytes()
                .zip(indent.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            &common[..same]
        }));
    }
    let Some(common) = common else {
        return body.to_owned();
    };
    let mut out = String::with_capacity(body.len() + lines.len() * indentation.len());
    out.push_str(head);
    for line in lines {
        if is_blank_line(line) {
            out.push_str(line);
        } else {
            out.push_str(indentation);
            out.push_str(&line[common.len()..]);
        }
    }
    out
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

struct Printer<'a> {
    out:     String,
    eol:     &'static str,
    options: &'a Options,
}

impl Printer<'_> {
    /// Indents a new line by `level` block levels.
    fn start_line(&mut self, level: usize) {
        let indentation = self.options.indentation(level);
        self.out.push_str(&indentation);
    }

    fn end_line(&mut self) { self.out.push_str(self.eol); }

    fn push(&mut self, text: &str) { self.out.push_str(text); }

    fn entries(&mut self, entries: &[Entry], level: usize) {
        let columns = alignment(entries, self.options.columns(level), self.options.line_width);
        let mut index = 0;
        while index < entries.len() {
            let entry = &entries[index];
            if entry.blank_before {
                self.end_line();
            }
            match &entry.item {
                Item::Comment(_) => {
                    // A comment block: this comment and the ones directly after it.
                    let mut comments = Vec::new();
                    for (offset, next) in entries[index..].iter().enumerate() {
                        match &next.item {
                            Item::Comment(text) if offset == 0 || !next.blank_before => {
                                comments.push(text.as_str());
                            }
                            _ => break,
                        }
                    }
                    index += comments.len();
                    self.comment_lines(&comments, level);
                    continue;
                }
                Item::Statement(statement) => self.statement(statement, level, columns[index]),
                Item::Verbatim(text) => {
                    self.push(text);
                    if !text.is_empty() && !text.ends_with('\n') {
                        self.end_line();
                    }
                }
            }
            index += 1;
        }
    }

    /// Own-line comments, classified and reflowed as one block, each line at `level`.
    fn comment_lines(&mut self, comments: &[&str], level: usize) {
        let indent = self.options.columns(level);
        for line in comment::block(comments, indent, self.options.line_width) {
            self.start_line(level);
            self.push(&line);
            self.end_line();
        }
    }

    fn statement(&mut self, statement: &Statement, level: usize, column: Option<usize>) {
        let indent = self.options.columns(level);
        let has_comments = statement
            .parts
            .iter()
            .any(|part| matches!(part, Part::Comment { .. }));
        // The space before the first argument: up to the run's column, or one.
        let name_width = width(&statement.name);
        let padding =
            " ".repeat(column.map_or(1, |column| column.saturating_sub(name_width).max(1)));

        self.start_line(level);
        if has_comments {
            self.wrapped(statement, level, &padding);
        } else {
            let line = one_line(statement, &padding);
            match statement.end {
                // A directive with a multi-line token is never wrapped.
                End::Semicolon
                    if !line.contains('\n')
                        && (statement.keeps_wrapped()
                            || indent + width(&line) > self.options.line_width) =>
                {
                    self.wrapped(statement, level, &padding);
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
                    if let Some(text) = &body.comment {
                        self.push(" ");
                        self.push(&comment::marker(text));
                    }
                    self.end_line();
                    self.entries(&body.entries, level + 1);
                    self.start_line(level);
                    self.push("}");
                }
            }
            End::Raw(raw) => {
                let text = raw_body(raw, level, self.options);
                self.push(&text);
                self.push("}");
            }
        }
        if let Some(text) = &statement.trailing {
            self.push(" ");
            self.push(&comment::marker(text));
        }
        self.end_line();
    }

    /// The wrapped layout (rule 16): the name and the first argument on the first line, every
    /// further argument on a line of its own, one level deeper. A comment between the arguments
    /// stays after the token it followed, or on its own line (rule 29). Ends with the `;` or `{`
    /// written, on the line it belongs to.
    fn wrapped(&mut self, statement: &Statement, level: usize, padding: &str) {
        self.push(&statement.name);
        // Whether the current line ends in a comment, so nothing can follow on it.
        let mut closed = false;
        let mut index = 0;
        while index < statement.parts.len() {
            match &statement.parts[index] {
                Part::Arg { text, glued } => {
                    if index == 0 {
                        if !glued {
                            self.push(padding);
                        }
                    } else if !glued {
                        self.end_line();
                        self.start_line(level + 1);
                    }
                    self.push(text);
                    closed = false;
                }
                Part::Comment { own_line: true, .. } => {
                    // A block of own-line comments, one level deeper than the directive.
                    let comments: Vec<&str> = statement.parts[index..]
                        .iter()
                        .map_while(|part| {
                            match part {
                                Part::Comment {
                                    text,
                                    own_line: true,
                                } => Some(text.as_str()),
                                _ => None,
                            }
                        })
                        .collect();
                    index += comments.len();
                    self.end_line();
                    let lines = comment::block(
                        &comments,
                        self.options.columns(level + 1),
                        self.options.line_width,
                    );
                    for (number, line) in lines.iter().enumerate() {
                        if number > 0 {
                            self.end_line();
                        }
                        self.start_line(level + 1);
                        self.push(line);
                    }
                    closed = true;
                    continue;
                }
                Part::Comment { text, .. } => {
                    self.push(" ");
                    self.push(&comment::marker(text));
                    closed = true;
                }
            }
            index += 1;
        }
        match (&statement.end, closed) {
            (End::Semicolon, false) => self.push(";"),
            (End::Semicolon, true) => {
                self.end_line();
                self.start_line(level + 1);
                self.push(";");
            }
            (_, false) => self.push(" {"),
            (_, true) => {
                self.end_line();
                self.start_line(level);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_body_core_drops_only_the_whitespace_the_printer_changes() {
        // On one line: whole.
        assert_eq!(raw_body_core(" a  "), " a  ");
        assert_eq!(raw_body_core(""), "");
        // Blank after the `{` and before the `}`: dropped, line breaks kept.
        assert_eq!(raw_body_core(" \t \n  code\n      "), "\n  code\n");
        assert_eq!(raw_body_core("  \r\n  code\r\n\t"), "\r\n  code\r\n");
        assert_eq!(raw_body_core("\n\n"), "\n\n");
        // Code on the first or last line: kept with its whitespace.
        assert_eq!(raw_body_core(" a\n  b "), " a\n  b ");
        assert_eq!(raw_body_core("  \n  a\n  b "), "\n  a\n  b ");
        assert_eq!(raw_body_core(" a\n  b\n  "), " a\n  b\n");
        // Whitespace inside the body, trailing included, is kept.
        assert_eq!(raw_body_core("\n  a   \n\n  b\t\n"), "\n  a   \n\n  b\t\n");
    }

    #[test]
    fn shift_replaces_the_common_indentation_of_later_lines() {
        // The first line stays; the common prefix of the others is replaced.
        assert_eq!(shift(" a\n      b\n        c\n", "  "), " a\n  b\n    c\n");
        // Blank lines don't count and are kept byte for byte, CRLF ones included.
        assert_eq!(
            shift("\r\n    a\r\n \r\n\r\n    b\r\n", "\t"),
            "\r\n\ta\r\n \r\n\r\n\tb\r\n"
        );
        // Compared byte for byte: a tab and spaces have no common prefix.
        assert_eq!(shift("\n\ta\n  b\n", "  "), "\n  \ta\n    b\n");
        // A last line with code (before a `}` on the same line) counts.
        assert_eq!(shift("\n    a\n  b ", "    "), "\n      a\n    b ");
        // Nothing to shift.
        assert_eq!(shift(" a ", "  "), " a ");
        assert_eq!(shift("\n\n", "  "), "\n\n");
        // Shifting again changes nothing.
        let once = shift("\n\t a\n   b\n", "  ");
        assert_eq!(shift(&once, "  "), once);
    }

    #[test]
    fn sequences_that_can_open_multi_line_strings_keep_the_indentation() {
        for kept in ["[[", "[=", "\\z", "x\\\ny", "x\\\r\ny"] {
            assert!(keeps_indentation(kept), "{kept:?}");
        }
        for shifted in ["[ [", "[", "\\n", "x\\ \ny", "=]"] {
            assert!(!keeps_indentation(shifted), "{shifted:?}");
        }
    }
}
