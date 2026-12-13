//! Splits text into tokens exactly the way nginx's `ngx_conf_read_token` does, keeping comments and
//! whitespace as tokens too. The rules, with the nginx source lines they come from, are in
//! `syntax.md` ("nginx's lexical rules"). Each is checked against a real `nginx -t` by the cases in
//! `tests/oracle/lexical*.toml`.
//!
//! The lexer never fails. Every byte of the input lands in exactly one token, so the tokens
//! concatenate back to the input. Problems nginx would reject at the lexical level are reported in
//! [`Lexed::errors`], with nginx's own message where nginx reports the same problem. Problems with
//! the order of tokens (`;` without a directive, a `}` with nothing to close, end of file in the
//! middle of a directive) are the parser's business.

use std::fmt;
use std::ops::Range;

use super::SyntaxKind;

/// nginx's configuration buffer size (`NGX_CONF_BUFFER`). A token that keeps nginx reading this
/// many bytes is rejected as "too long".
const BUFFER: usize = 4096;

/// Directive names whose block body is Lua, scanned the way lua-nginx-module does it instead of
/// with nginx rules. Every such directive in lua-nginx-module ends in this suffix, and no other
/// directive does.
const RAW_BLOCK_SUFFIX: &str = "_by_lua_block";

/// Whether a directive with this (unquoted) name has a raw block: a body scanned the way
/// lua-nginx-module does it, see `syntax.md` ("Raw blocks").
pub(super) fn is_raw_block_name(name: &str) -> bool { name.ends_with(RAW_BLOCK_SUFFIX) }

/// One token: its kind and where it is in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind:  SyntaxKind,
    /// Byte range in the input. Never empty.
    pub range: Range<usize>,
}

impl Token {
    /// The token's text in `input`, the string it was lexed from.
    ///
    /// # Panics
    ///
    /// If `input` is not the text the token came from (the range is out of bounds or splits a
    /// character).
    #[must_use]
    pub fn text<'a>(&self, input: &'a str) -> &'a str { &input[self.range.clone()] }
}

/// A syntax error found by the lexer or the parser, with nginx's own message where nginx reports
/// the same problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// The bytes the error is about. Empty for an error at a position, such as the end of the
    /// file.
    pub range:   Range<usize>,
    pub message: String,
    /// A second place worth pointing at, such as the block a missing `}` probably belongs to.
    pub hint:    Option<Hint>,
    /// What to insert where to mend it, when that is obvious: the `;` an unterminated directive
    /// lacks, the `}` of an unclosed block.
    pub insert:  Option<Insert>,
}

/// Text whose insertion at a byte offset mends a [`SyntaxError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Insert {
    pub offset: usize,
    pub text:   String,
}

/// A second place an error points at, with an explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub range:   Range<usize>,
    pub message: String,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.message) }
}

/// The result of [`lex`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lexed {
    /// Every token, in order. Their ranges are contiguous and cover the whole input.
    pub tokens:       Vec<Token>,
    /// Errors, in input order.
    pub errors:       Vec<SyntaxError>,
    /// Whether the input ends inside a quoted string or a raw block's body, which the lexer has
    /// reported. The parser then reports nothing about the end of the file.
    pub unterminated: bool,
}

/// Splits `input` into tokens.
#[must_use]
pub fn lex(input: &str) -> Lexed {
    let mut lexer = Lexer {
        input,
        bytes: input.as_bytes(),
        pos: 0,
        out: Lexed::default(),
        statement_name: None,
        statement_started: false,
    };
    lexer.run();
    lexer.out
}

struct Lexer<'a> {
    input:             &'a str,
    bytes:             &'a [u8],
    pos:               usize,
    out:               Lexed,
    /// The first word of the current statement, if it is a [`SyntaxKind::Word`].
    statement_name:    Option<Range<usize>>,
    /// Whether the current statement has a first token yet.
    statement_started: bool,
}

/// nginx's token separators. Exactly these four: form feed and vertical tab are word bytes.
fn is_space(byte: u8) -> bool { matches!(byte, b' ' | b'\t' | b'\r' | b'\n') }

impl Lexer<'_> {
    fn run(&mut self) {
        if self.input.starts_with('\u{feff}') {
            // nginx reads it as part of the first directive name. That is for the server to
            // report and the formatter to keep, so it is a token of its own and not an error.
            self.push(SyntaxKind::Bom, '\u{feff}'.len_utf8());
        }
        while let Some(&byte) = self.bytes.get(self.pos) {
            match byte {
                b' ' | b'\t' | b'\r' if !self.at_crlf(self.pos) => self.whitespace(),
                b'\r' => self.push(SyntaxKind::Newline, self.pos + 2),
                b'\n' => self.push(SyntaxKind::Newline, self.pos + 1),
                b'#' => self.comment(),
                b';' | b'}' => {
                    let kind = if byte == b';' {
                        SyntaxKind::Semicolon
                    } else {
                        SyntaxKind::RBrace
                    };
                    self.push(kind, self.pos + 1);
                    self.end_statement();
                }
                b'{' => self.l_brace(),
                b'"' | b'\'' => self.quoted(byte),
                _ => self.word(),
            }
        }
    }

    fn at_crlf(&self, at: usize) -> bool {
        self.bytes.get(at) == Some(&b'\r') && self.bytes.get(at + 1) == Some(&b'\n')
    }

    /// Spaces, tabs and lone carriage returns. A CR before an LF belongs to the newline.
    fn whitespace(&mut self) {
        let mut end = self.pos;
        while let Some(&byte) = self.bytes.get(end) {
            if !(byte == b' ' || byte == b'\t' || (byte == b'\r' && !self.at_crlf(end))) {
                break;
            }
            end += 1;
        }
        self.push(SyntaxKind::Whitespace, end);
    }

    /// `#` to the end of the line. Only LF ends a comment: a lone CR is part of it.
    fn comment(&mut self) {
        let start = self.pos;
        let lf = self.find(start, b'\n');
        let end = match lf {
            // `lf > start`, and the byte at `start` is `#`, so this keeps the comment non-empty.
            Some(lf) if self.bytes[lf - 1] == b'\r' => lf - 1,
            Some(lf) => lf,
            None => self.bytes.len(),
        };
        // nginx resets its token start when it reads the LF.
        self.check_length(start, lf, start, None);
        self.push(SyntaxKind::Comment, end);
    }

    fn l_brace(&mut self) {
        let raw = self
            .statement_name
            .as_ref()
            .is_some_and(|name| is_raw_block_name(&self.input[name.clone()]));
        let brace = self.pos;
        self.push(SyntaxKind::LBrace, brace + 1);
        self.end_statement();
        if raw {
            self.raw_block(brace);
        }
    }

    /// An unquoted word, from the current position up to whitespace, `;` or `{` (or the end).
    fn word(&mut self) {
        let start = self.pos;
        let end = self.word_end(start);
        // nginx returns at a `;` or `{`, and after whitespace it resets its token start with the
        // next byte it reads.
        let limit = match self.bytes.get(end) {
            Some(b';' | b'{') => Some(end),
            Some(_) => Some(end + 1),
            None => None,
        };
        self.check_length(start, limit, start, None);
        self.push_argument(SyntaxKind::Word, end);
    }

    /// Where a word starting at `start` ends. Every byte at `start` is part of the word, even one
    /// that would otherwise start a comment, a quoted string or close a block.
    fn word_end(&self, start: usize) -> usize {
        let mut at = start;
        // The previous byte was an unescaped `$`: a `{` then does not end the word.
        let mut variable = false;
        while let Some(&byte) = self.bytes.get(at) {
            match byte {
                b'{' if variable => {}
                b'\\' => {
                    variable = false;
                    at = self.after_escape(at);
                    continue;
                }
                b';' | b'{' => break,
                _ if is_space(byte) => break,
                _ => variable = byte == b'$',
            }
            at += 1;
        }
        at
    }

    /// The position after a backslash at `at` and the character it escapes.
    fn after_escape(&self, at: usize) -> usize {
        self.input[at + 1..]
            .chars()
            .next()
            .map_or(at + 1, |escaped| at + 1 + escaped.len_utf8())
    }

    /// A quoted string opened by `quote` at the current position.
    fn quoted(&mut self, quote: u8) {
        let start = self.pos;
        let mut at = start + 1;
        let close = loop {
            match self.bytes.get(at) {
                None => break None,
                Some(b'\\') => at = self.after_escape(at),
                Some(&byte) if byte == quote => break Some(at),
                Some(_) => at += 1,
            }
        };
        // nginx's token start is after the opening quote.
        let Some(close) = close else {
            // nginx runs out of buffer inside the quotes, unless the file ends first. Then it only
            // reports the end of the file, in the middle of a directive. The lexer reports that
            // at the opening quote, with a message of its own.
            let too_long = self.check_length(start + 1, None, start, Some((quote, usize::MAX)));
            if !too_long {
                self.error(
                    start..start + 1,
                    format!("missing terminating \"{}\" character", char::from(quote)),
                );
            }
            self.push_argument(SyntaxKind::ErrorToken, self.bytes.len());
            self.out.unterminated = true;
            return;
        };
        let after = close + 1;
        // After the closing quote nginx returns at `;` or `{`, starts a new token with `)`, needs
        // whitespace, after which the next byte resets its token start, and rejects anything else
        // when it reads it.
        let (limit, junk) = match self.bytes.get(after) {
            Some(b';' | b'{' | b')') => (Some(after), false),
            Some(&byte) if is_space(byte) => (Some(after + 1), false),
            Some(_) => (Some(after), true),
            None => (None, false),
        };
        let too_long = self.check_length(start + 1, limit, start, Some((quote, close)));
        self.push_argument(SyntaxKind::QuotedString, after);
        if junk {
            self.junk_after_quote(!too_long);
        }
    }

    /// Whatever directly follows a closing quote that nginx does not accept there: up to the
    /// next whitespace, `;` or `{`, as one error token. `report`: whether to report it, which
    /// nginx doesn't do if the quoted string was already too long.
    fn junk_after_quote(&mut self, report: bool) {
        let start = self.pos;
        if report {
            // nginx quotes the single byte. That can be part of a character, which a `String`
            // can't hold, so the message quotes the whole character.
            let unexpected = self.input[start..].chars().next().unwrap_or_default();
            self.error(
                start..start + unexpected.len_utf8(),
                format!("unexpected \"{unexpected}\""),
            );
        }
        let end = self.word_end(start);
        self.push_argument(SyntaxKind::ErrorToken, end);
    }

    /// The body of a `*_by_lua_block`, after the `{` at `brace`, scanned the way
    /// lua-nginx-module's `ngx_http_lua_conf_lua_block_parse` does it.
    fn raw_block(&mut self, brace: usize) {
        let body = self.pos;
        let mut level = 1_u32;
        let mut at = body;
        while let Some(&byte) = self.bytes.get(at) {
            match byte {
                b'{' => level += 1,
                b'}' => {
                    level -= 1;
                    if level == 0 {
                        self.push_raw_body(at);
                        self.push(SyntaxKind::RBrace, at + 1);
                        self.end_statement();
                        return;
                    }
                }
                b'-' if self.bytes.get(at + 1) == Some(&b'-') => {
                    match self.lua_long_bracket(at, at + 2) {
                        Some(Ok(end)) => at = end,
                        Some(Err(())) => return,
                        // A line comment: up to, not including, the LF.
                        None => at = self.find(at, b'\n').unwrap_or(self.bytes.len()),
                    }
                    continue;
                }
                b'[' => {
                    match self.lua_long_bracket(at, at) {
                        Some(Ok(end)) => at = end,
                        Some(Err(())) => return,
                        None => at += 1,
                    }
                    continue;
                }
                b'"' | b'\'' => {
                    // An unclosed string is not a string: the quote is plain text.
                    at = self.lua_short_string(at).unwrap_or(at + 1);
                    continue;
                }
                _ => {}
            }
            at += 1;
        }
        self.error(
            brace..brace + 1,
            "unexpected end of file, expecting terminating characters for lua code block"
                .to_owned(),
        );
        self.push_raw_body(self.bytes.len());
        self.out.unterminated = true;
    }

    /// A Lua long bracket (`[[`, `[==[`, ...) opening at `at`, in a long comment that starts at
    /// `token` (`--[[`) or a long string (`token == at`): `None` if there is none,
    /// `Some(Ok(end))` with the position after its matching close, or `Some(Err(()))` after
    /// reporting a missing close and ending the body at the end of the input.
    ///
    /// lua-nginx-module looks for the close only in its [`BUFFER`]-byte buffer, which starts at
    /// or before `token`. A close that ends further away is an error wherever the bracket sits
    /// in the file. Closer ones can still fail, depending on the buffer's position, which is not
    /// emulated. The scan then goes on after the close.
    fn lua_long_bracket(&mut self, token: usize, at: usize) -> Option<Result<usize, ()>> {
        if self.bytes.get(at) != Some(&b'[') {
            return None;
        }
        let level = self.bytes[at + 1..]
            .iter()
            .take_while(|&&byte| byte == b'=')
            .count();
        let content = at + 1 + level + 1;
        if self.bytes.get(content - 1) != Some(&b'[') {
            return None;
        }
        let close = format!("]{}]", "=".repeat(level));
        let message = format!(
            "Lua code block missing the closing long bracket \"{close}\", the inlined Lua code \
             may be too long"
        );
        if let Some(offset) = self.input[content..].find(&close) {
            let end = content + offset + close.len();
            if end > token + BUFFER {
                self.error(at..content, message);
            }
            return Some(Ok(end));
        }
        self.error(at..content, message);
        self.push_raw_body(self.bytes.len());
        self.out.unterminated = true;
        Some(Err(()))
    }

    /// A Lua short string opening at `at`, the way lua-nginx-module matches it: on one line, with
    /// `\` escaping any byte but LF. The position after its closing quote, or `None` if it has
    /// none.
    fn lua_short_string(&self, at: usize) -> Option<usize> {
        let quote = self.bytes[at];
        let mut i = at + 1;
        loop {
            match *self.bytes.get(i)? {
                b'\\' if self.bytes.get(i + 1).is_some_and(|&next| next != b'\n') => i += 2,
                // A line break, or a backslash before one, ends the match unclosed.
                b'\n' | b'\\' => return None,
                byte if byte == quote => return Some(i + 1),
                _ => i += 1,
            }
        }
    }

    fn find(&self, from: usize, byte: u8) -> Option<usize> {
        self.bytes[from..]
            .iter()
            .position(|&b| b == byte)
            .map(|offset| from + offset)
    }

    /// nginx reads a token into a buffer of [`BUFFER`] bytes. `start` is nginx's token start, and
    /// `limit` the byte whose reading makes it return or reset that start (`None`: no such byte
    /// before the end of the input). If nginx has to read the byte at `start + BUFFER` before
    /// that, and there is such a byte, it reports the token as too long. `token` is where the
    /// token starts, for the error's range. For a quoted string, `quote` is the quote character
    /// and the position of the closing quote (`usize::MAX` if there is none). Returns whether it
    /// reported an error.
    fn check_length(
        &mut self, start: usize, limit: Option<usize>, token: usize, quote: Option<(u8, usize)>,
    ) -> bool {
        let needed = start + BUFFER;
        if needed >= self.bytes.len() || limit.is_some_and(|limit| needed > limit) {
            return false;
        }
        let message = match quote {
            // nginx is still inside the quotes when its buffer runs out.
            Some((quote, close)) if needed <= close => {
                format!(
                    "too long parameter, probably missing terminating \"{}\" character",
                    char::from(quote)
                )
            }
            _ => {
                let mut head = start + 10;
                while !self.input.is_char_boundary(head) {
                    head -= 1;
                }
                format!("too long parameter \"{}...\" started", &self.input[start..head])
            }
        };
        self.error(token..needed, message);
        true
    }

    fn error(&mut self, range: Range<usize>, message: String) {
        self.out.errors.push(SyntaxError {
            range,
            message,
            hint: None,
            insert: None,
        });
    }

    /// Ends the current token at `end`.
    fn push(&mut self, kind: SyntaxKind, end: usize) {
        let end = end.min(self.bytes.len());
        debug_assert!(end > self.pos, "empty {kind:?} token at {}", self.pos);
        if end > self.pos {
            self.out.tokens.push(Token {
                kind,
                range: self.pos..end,
            });
        }
        self.pos = end;
    }

    /// A raw block's body, which is left out when it is empty (`content_by_lua_block {}`).
    fn push_raw_body(&mut self, end: usize) {
        if end > self.pos {
            self.push(SyntaxKind::RawBody, end);
        }
    }

    /// Like [`push`](Self::push), for a token that is part of a statement.
    fn push_argument(&mut self, kind: SyntaxKind, end: usize) {
        if !self.statement_started {
            self.statement_started = true;
            self.statement_name = (kind == SyntaxKind::Word).then_some(self.pos..end);
        }
        self.push(kind, end);
    }

    fn end_statement(&mut self) {
        self.statement_started = false;
        self.statement_name = None;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The lexer's contract: non-empty, contiguous tokens covering the whole input, and error
    /// ranges inside it, all on character boundaries.
    fn assert_lossless(input: &str) {
        let lexed = lex(input);
        let mut at = 0;
        for token in &lexed.tokens {
            assert_eq!(token.range.start, at, "gap or overlap in {input:?}: {lexed:?}");
            assert!(!token.range.is_empty(), "empty token in {input:?}: {lexed:?}");
            assert!(input.is_char_boundary(token.range.end), "{input:?}: {lexed:?}");
            at = token.range.end;
        }
        assert_eq!(at, input.len(), "tokens don't cover {input:?}: {lexed:?}");
        for error in &lexed.errors {
            assert!(error.range.end <= input.len(), "{input:?}: {lexed:?}");
            assert!(input.is_char_boundary(error.range.start), "{input:?}: {lexed:?}");
            assert!(input.is_char_boundary(error.range.end), "{input:?}: {lexed:?}");
        }
    }

    /// An alphabet of everything the lexer treats specially, including raw Lua blocks.
    pub(in crate::syntax) const PIECES: &[&str] = &[
        "a",
        "$",
        "{",
        "}",
        ";",
        "#",
        "\"",
        "'",
        "\\",
        ")",
        " ",
        "\n",
        "\r",
        "x_by_lua_block",
        "--",
        "[",
        "=",
        "]",
        "é",
    ];

    /// Every string of up to four [`PIECES`].
    pub(in crate::syntax) fn short_inputs() -> impl Iterator<Item = String> {
        let mut inputs = vec![String::new()];
        let mut all = Vec::new();
        for _ in 0_u8..4 {
            inputs = inputs
                .iter()
                .flat_map(|prefix| PIECES.iter().map(move |piece| format!("{prefix}{piece}")))
                .collect();
            all.extend(inputs.iter().cloned());
        }
        all.into_iter()
    }

    #[test]
    fn every_short_input_round_trips() {
        for input in short_inputs() {
            assert_lossless(&input);
        }
        assert_lossless("\u{feff}");
        assert_lossless("\u{feff}a;");
    }

    fn kinds(input: &str) -> Vec<(SyntaxKind, &str)> {
        lex(input)
            .tokens
            .iter()
            .map(|token| (token.kind, token.text(input)))
            .collect()
    }

    #[test]
    fn trivia_tokens() {
        use SyntaxKind::{Comment, Newline, Semicolon, Whitespace, Word};
        assert_eq!(
            kinds("a \t\r\n# c\r\n\r b;"),
            [
                (Word, "a"),
                (Whitespace, " \t"),
                (Newline, "\r\n"),
                (Comment, "# c"),
                (Newline, "\r\n"),
                (Whitespace, "\r "),
                (Word, "b"),
                (Semicolon, ";"),
            ]
        );
    }

    #[test]
    fn empty_raw_body_has_no_token() {
        use SyntaxKind::{LBrace, RBrace, Whitespace, Word};
        assert_eq!(
            kinds("content_by_lua_block {}"),
            [
                (Word, "content_by_lua_block"),
                (Whitespace, " "),
                (LBrace, "{"),
                (RBrace, "}")
            ]
        );
    }

    /// The oracle can't test these: its wrapper always closes the snippet's blocks.
    #[test]
    fn end_of_file_inside_a_raw_block() {
        use SyntaxKind::{LBrace, RawBody, Whitespace, Word};
        let message = "unexpected end of file, expecting terminating characters for lua code block";
        let lexed = lex("content_by_lua_block { ngx.say(1)");
        assert_eq!(
            kinds("content_by_lua_block { ngx.say(1)"),
            [
                (Word, "content_by_lua_block"),
                (Whitespace, " "),
                (LBrace, "{"),
                (RawBody, " ngx.say(1)")
            ]
        );
        assert_eq!(
            lexed.errors,
            [SyntaxError {
                range:   21..22,
                message: message.to_owned(),
                hint:    None,
                insert:  None,
            }]
        );
        let lexed = lex("content_by_lua_block {");
        assert_eq!(lexed.tokens.last().map(|token| token.kind), Some(LBrace));
        assert_eq!(lexed.errors.len(), 1);
    }

    /// The oracle can't test these: its wrapper always puts text after the snippet. Each token is
    /// just long enough to be rejected if `next` followed it. After whitespace, nginx's buffer
    /// runs out only when there is a byte after it.
    #[test]
    fn nothing_is_too_long_if_the_input_ends_first() {
        let a = |n: usize| "a".repeat(n);
        for (input, next) in [
            (format!("x {}", a(4096)), ";"),
            (format!("x {}", a(4095)), " ;"),
            (format!("x \"{}\"", a(4095)), ";"),
            (format!("x \"{}\"", a(4094)), " ;"),
            (format!("#{}", a(4095)), "\n"),
            (format!("x \"{}", a(4096)), "a"),
        ] {
            let too_long = |input: &str| {
                lex(input)
                    .errors
                    .iter()
                    .any(|error| error.message.starts_with("too long"))
            };
            assert!(!too_long(&input), "{next:?}");
            assert!(too_long(&format!("{input}{next}")), "{next:?}");
        }
    }

    /// The oracle only compares messages.
    #[test]
    fn error_ranges() {
        let range = |input: &str| -> Vec<(usize, usize)> {
            lex(input)
                .errors
                .into_iter()
                .map(|error| (error.range.start, error.range.end))
                .collect()
        };
        // An unterminated quoted string: the opening quote.
        assert_eq!(range("a \"b c;"), [(2, 3)]);
        // Junk after a closing quote: its first character, and the error token runs to the next
        // whitespace, `;` or `{`.
        assert_eq!(range("a \"x\"\u{e9}c d;"), [(5, 7)]);
        assert_eq!(
            kinds("a \"x\"b}c{"),
            [
                (SyntaxKind::Word, "a"),
                (SyntaxKind::Whitespace, " "),
                (SyntaxKind::QuotedString, "\"x\""),
                (SyntaxKind::ErrorToken, "b}c"),
                (SyntaxKind::LBrace, "{"),
            ]
        );
        // Too long: from the token's start to the byte nginx could not read.
        let long = "a".repeat(5000);
        assert_eq!(range(&format!("x {long};")), [(2, 2 + 4096)]);
        assert_eq!(range(&format!("x \"{long}\";")), [(2, 3 + 4096)]);
        assert_eq!(range(&format!("#{long}\n")), [(0, 4096)]);
        // A long bracket: the opening bracket.
        assert_eq!(range("content_by_lua_block { [==[ }"), [(23, 27)]);
    }

    #[test]
    fn nul_and_vertical_tab_are_word_bytes() {
        assert_eq!(
            kinds("a\0b\x0bc;"),
            [
                (SyntaxKind::Word, "a\0b\x0bc"),
                (SyntaxKind::Semicolon, ";")
            ]
        );
    }

    /// The bracket's close must end within 4096 bytes of where the Lua token starts: the `[` of a
    /// long string, the first `-` of a long comment. Past that, the scan goes on after the close.
    #[test]
    fn long_brackets_longer_than_the_buffer() {
        use SyntaxKind::{LBrace, RBrace, RawBody, Semicolon, Whitespace, Word};
        for (open, close) in [("[[", "]]"), ("--[==[", "]==]")] {
            let fits = format!("{open}{}{close}", "a".repeat(4096 - open.len() - close.len()));
            let input = format!("content_by_lua_block {{{fits}}} x;");
            assert!(lex(&input).errors.is_empty(), "{open}");
            let input = format!("content_by_lua_block {{{fits}a}} x;");
            assert!(lex(&input).errors.is_empty(), "{open}: the `a` is after the close");
            let over = format!("{open}a{}", &fits[open.len()..]);
            let input = format!("content_by_lua_block {{{over}}} x;");
            let lexed = lex(&input);
            assert_eq!(lexed.errors.len(), 1, "{open}");
            assert_eq!(
                kinds(&input)
                    .iter()
                    .map(|(kind, _)| *kind)
                    .collect::<Vec<_>>(),
                [
                    Word, Whitespace, LBrace, RawBody, RBrace, Whitespace, Word, Semicolon
                ]
            );
        }
    }

    #[test]
    fn bom_is_a_token_only_at_the_start() {
        let lexed = lex("\u{feff}a;");
        assert_eq!(lexed.tokens[0].kind, SyntaxKind::Bom);
        assert!(lexed.errors.is_empty());
        assert_eq!(
            kinds("a\u{feff};"),
            [
                (SyntaxKind::Word, "a\u{feff}"),
                (SyntaxKind::Semicolon, ";")
            ]
        );
    }
}
