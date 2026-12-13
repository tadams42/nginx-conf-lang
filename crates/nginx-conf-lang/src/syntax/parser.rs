//! Builds the lossless [`rowan`] tree from the lexer's tokens. The tree shape and the error
//! recovery rules are in `syntax.md` ("Tree shape", "Error recovery").
//!
//! The parser builds the tree nginx would see and doesn't guess what the author meant. Its errors
//! are the ones nginx's `ngx_conf_parse` reports about the order of tokens, with nginx's messages.
//! It is a loop over the tokens with an explicit stack of open blocks, so deep nesting can't
//! overflow the call stack.

use std::ops::Range;

use rowan::{GreenNode, GreenNodeBuilder};

use super::lexer::{Hint, Insert, SyntaxError, Token, is_raw_block_name, lex};
use super::{SyntaxKind, SyntaxNode, ast};

/// How deep blocks can nest. rowan hashes and drops trees recursively, so a tree nested
/// thousands deep is slow to build and overflows the stack when it is dropped. Real
/// configurations nest a handful of levels.
pub const MAX_NESTING: usize = 100;

/// The result of [`parse`]: the tree and every syntax error, the lexer's included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parse {
    green:  GreenNode,
    errors: Vec<SyntaxError>,
}

impl Parse {
    /// The root of the tree, a [`SyntaxKind::SourceFile`] node. Its text is the input.
    #[must_use]
    pub fn syntax(&self) -> SyntaxNode { SyntaxNode::new_root(self.green.clone()) }

    /// The root of the tree, typed.
    #[must_use]
    pub fn tree(&self) -> ast::SourceFile { ast::SourceFile::new(self.syntax()) }

    /// The lexer's and the parser's errors, ordered by where they start.
    #[must_use]
    pub fn errors(&self) -> &[SyntaxError] { &self.errors }
}

/// Parses `input` into a lossless tree. Never fails: problems are reported in
/// [`Parse::errors`], and the tree holds every byte of the input either way.
///
/// ```
/// use nginx_conf_lang::syntax::parse;
///
/// let input = "http {\n  server_tokens off; # quiet\n}\n";
/// let parse = parse(input);
/// assert!(parse.errors().is_empty());
/// assert_eq!(parse.syntax().to_string(), input);
///
/// let http = parse.tree().directives().next().unwrap();
/// let inner = http.block().unwrap().directives().next().unwrap();
/// assert_eq!(inner.name().unwrap().text(), "server_tokens");
/// assert_eq!(inner.args().map(|arg| arg.text()).collect::<Vec<_>>(), ["off"]);
/// ```
#[must_use]
pub fn parse(input: &str) -> Parse {
    let lexed = lex(input);
    let mut parser = Parser {
        input,
        tokens: &lexed.tokens,
        next: 0,
        builder: GreenNodeBuilder::new(),
        trivia: Vec::new(),
        directive: None,
        blocks: 0,
        errors: lexed.errors.clone(),
    };
    parser.run(lexed.unterminated);
    let mut errors = parser.errors;
    let green = parser.builder.finish();
    let root = SyntaxNode::new_root(green.clone());
    if !lexed.unterminated
        && let Some(error) = unclosed_block_error(input, &root)
    {
        errors.push(error);
    }
    errors.sort_by_key(|error| error.range.start);
    Parse { green, errors }
}

struct Parser<'a> {
    input:     &'a str,
    tokens:    &'a [Token],
    /// The next token to look at.
    next:      usize,
    builder:   GreenNodeBuilder<'static>,
    /// Trivia tokens not added to the tree yet: whether they go inside the current directive or
    /// after it depends on the next significant token.
    trivia:    Vec<usize>,
    /// The open directive: the range of its name if the name is a [`SyntaxKind::Word`], and the
    /// end of its last token.
    directive: Option<OpenDirective>,
    /// How many blocks are open, each inside a [`SyntaxKind::Directive`] or an
    /// [`SyntaxKind::Error`] node.
    blocks:    usize,
    errors:    Vec<SyntaxError>,
}

struct OpenDirective {
    word_name: Option<Range<usize>>,
    end:       usize,
}

impl Parser<'_> {
    fn run(&mut self, unterminated: bool) {
        self.builder.start_node(SyntaxKind::SourceFile.into());
        while let Some(token) = self.tokens.get(self.next) {
            let index = self.next;
            self.next += 1;
            match token.kind {
                kind if kind.is_trivia() => self.trivia.push(index),
                SyntaxKind::Word | SyntaxKind::QuotedString | SyntaxKind::ErrorToken => {
                    self.argument(index);
                }
                SyntaxKind::Semicolon => self.semicolon(index),
                SyntaxKind::LBrace => self.l_brace(index),
                SyntaxKind::RBrace => self.r_brace(index),
                // A BOM is only ever the first token. A raw body only ever follows the `{` of a
                // raw block, which `l_brace` consumes with it.
                _ => {
                    self.end_directive();
                    self.flush_trivia();
                    self.add_token(index);
                }
            }
        }
        if let Some(directive) = &self.directive
            && !unterminated
        {
            self.errors.push(SyntaxError {
                range:   directive.end..directive.end,
                message: "unexpected end of file, expecting \";\" or \"}\"".to_owned(),
                hint:    None,
                insert:  Some(Insert {
                    offset: directive.end,
                    text:   ";".to_owned(),
                }),
            });
        }
        self.end_directive();
        self.flush_trivia();
        // The missing `}` is reported from the finished tree, see `unclosed_block_error`.
        for _ in 0..self.blocks {
            self.builder.finish_node();
            self.builder.finish_node();
        }
        self.builder.finish_node();
    }

    /// A word, quoted string or error token: a directive's name or one of its arguments.
    fn argument(&mut self, index: usize) {
        let range = self.tokens[index].range.clone();
        if let Some(directive) = &mut self.directive {
            directive.end = range.end;
            self.flush_trivia();
            self.builder.start_node(SyntaxKind::Arg.into());
            self.add_token(index);
            self.builder.finish_node();
        } else {
            self.flush_trivia();
            self.builder.start_node(SyntaxKind::Directive.into());
            self.builder.start_node(SyntaxKind::Name.into());
            self.add_token(index);
            self.builder.finish_node();
            self.directive = Some(OpenDirective {
                word_name: (self.tokens[index].kind == SyntaxKind::Word).then_some(range.clone()),
                end:       range.end,
            });
        }
    }

    fn semicolon(&mut self, index: usize) {
        self.flush_trivia();
        if self.directive.take().is_some() {
            self.add_token(index);
            self.builder.finish_node();
        } else {
            self.error_node(index, "unexpected \";\"");
        }
    }

    fn l_brace(&mut self, index: usize) {
        if self.blocks == MAX_NESTING {
            self.too_deep(index);
            return;
        }
        self.flush_trivia();
        let Some(directive) = self.directive.take() else {
            // nginx stops here. Wrapping the block keeps its contents parsed and its `}` matched.
            self.error(index, "unexpected \"{\"");
            self.builder.start_node(SyntaxKind::Error.into());
            self.open_block(index);
            return;
        };
        let raw = directive
            .word_name
            .is_some_and(|name| is_raw_block_name(&self.input[name]));
        if !raw {
            self.open_block(index);
            return;
        }
        // The lexer emits the body (none if it is empty) and the `}` (none at the end of the file)
        // right after the `{`.
        self.builder.start_node(SyntaxKind::RawBlock.into());
        self.add_token(index);
        for kind in [SyntaxKind::RawBody, SyntaxKind::RBrace] {
            if self
                .tokens
                .get(self.next)
                .is_some_and(|token| token.kind == kind)
            {
                self.add_token(self.next);
                self.next += 1;
            }
        }
        self.builder.finish_node();
        self.builder.finish_node();
    }

    /// A `{` past [`MAX_NESTING`]: the rest of the input goes into one flat error node.
    fn too_deep(&mut self, index: usize) {
        self.error(
            index,
            &format!("blocks nested more than {MAX_NESTING} deep are not supported"),
        );
        self.end_directive();
        self.flush_trivia();
        self.builder.start_node(SyntaxKind::Error.into());
        for rest in index..self.tokens.len() {
            self.add_token(rest);
        }
        self.builder.finish_node();
        self.next = self.tokens.len();
    }

    fn open_block(&mut self, index: usize) {
        self.builder.start_node(SyntaxKind::Block.into());
        self.add_token(index);
        self.blocks += 1;
    }

    fn r_brace(&mut self, index: usize) {
        let unexpected = self.directive.is_some() || self.blocks == 0;
        if unexpected {
            // A directive still open, or nothing to close: one error, either way.
            self.error(index, "unexpected \"}\"");
            // A directive before the `}` of an open block only lacks its `;`.
            if let Some(directive) = self.directive.as_ref().filter(|_| self.blocks > 0)
                && let Some(error) = self.errors.last_mut()
            {
                error.insert = Some(Insert {
                    offset: directive.end,
                    text:   ";".to_owned(),
                });
            }
        }
        self.end_directive();
        self.flush_trivia();
        if self.blocks == 0 {
            self.builder.start_node(SyntaxKind::Error.into());
            self.add_token(index);
            self.builder.finish_node();
            return;
        }
        self.add_token(index);
        self.builder.finish_node();
        self.builder.finish_node();
        self.blocks -= 1;
    }

    /// Closes the open directive, if any, without a terminator. Pending trivia then go after it.
    fn end_directive(&mut self) {
        if self.directive.take().is_some() {
            self.builder.finish_node();
        }
    }

    fn flush_trivia(&mut self) {
        for index in std::mem::take(&mut self.trivia) {
            self.add_token(index);
        }
    }

    fn add_token(&mut self, index: usize) {
        let token = &self.tokens[index];
        self.builder
            .token(token.kind.into(), &self.input[token.range.clone()]);
    }

    fn error_node(&mut self, index: usize, message: &str) {
        self.error(index, message);
        self.builder.start_node(SyntaxKind::Error.into());
        self.add_token(index);
        self.builder.finish_node();
    }

    fn error(&mut self, index: usize, message: &str) {
        self.errors.push(SyntaxError {
            range:   self.tokens[index].range.clone(),
            message: message.to_owned(),
            hint:    None,
            insert:  None,
        });
    }
}

/// nginx's error for a block still open at the end of the file, with a hint at the block that most
/// likely lost its `}`.
///
/// The braces match differently from what the author meant, so the block still open is often not
/// the one that lost its `}`. The indentation tells: inside the outermost unclosed block, a block
/// with a directive inside indented no deeper than the block's own line, or with a `}` indented
/// less, is a candidate, and the candidate whose such line comes first is the likely culprit
/// (`syntax.md`, footnote 2). Without one, the hint points at the innermost unclosed block.
fn unclosed_block_error(input: &str, root: &SyntaxNode) -> Option<SyntaxError> {
    let is_block = |node: &SyntaxNode| node.kind() == SyntaxKind::Block;
    let unclosed: Vec<SyntaxNode> = root
        .descendants()
        .filter(is_block)
        .filter(|block| {
            block
                .last_child_or_token()
                .is_none_or(|last| last.kind() != SyntaxKind::RBrace)
        })
        .collect();
    // `descendants` is in preorder: the outermost unclosed block comes first, the innermost last.
    let outermost = unclosed.first()?;
    let innermost = unclosed.last()?;
    let line_of = |offset: usize| input[..offset].matches('\n').count() + 1;
    let offset = |offset: rowan::TextSize| usize::from(offset);
    let culprit = outermost
        .descendants()
        .filter(is_block)
        .filter_map(|block| {
            let header = indentation(input, offset(block.parent()?.text_range().start()))?;
            let dedented = block.children_with_tokens().find_map(|child| {
                let at = offset(child.text_range().start());
                let limit = match child.kind() {
                    SyntaxKind::Directive => header,
                    SyntaxKind::RBrace => header.checked_sub(1)?,
                    _ => return None,
                };
                indentation(input, at)
                    .is_some_and(|indent| indent <= limit)
                    .then_some(at)
            })?;
            Some((block, dedented))
        })
        .min_by_key(|(_, dedented)| *dedented);
    // The `}` goes on a line of its own, indented as the block's directive: before the dedented
    // line, or at the end of the file.
    // Its line ends as the file's first line does.
    let line_break = if input
        .find('\n')
        .is_some_and(|lf| input[..lf].ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    };
    let insert = |block: &SyntaxNode, at: usize| {
        let header = block.parent().map_or(0, |d| offset(d.text_range().start()));
        let line_start = input[..header].rfind('\n').map_or(0, |lf| lf + 1);
        let indent = &input[line_start..header];
        let indent = if indent.bytes().all(|b| b == b' ' || b == b'\t') {
            indent
        } else {
            ""
        };
        let at_end = at == input.len();
        let newline = if at_end && !input.is_empty() && !input.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let newline = if newline.is_empty() { "" } else { line_break };
        Insert {
            offset: at,
            text:   format!("{newline}{indent}}}{line_break}"),
        }
    };
    let (block, message, insert) = if let Some((block, dedented)) = culprit {
        let line = line_of(dedented);
        let message = format!(
            "this block is probably the one not closed: going by the indentation, its \"}}\" \
             belongs before line {line}"
        );
        let line_start = input[..dedented].rfind('\n').map_or(0, |lf| lf + 1);
        let insert = insert(&block, line_start);
        (block, message, insert)
    } else {
        let insert = insert(innermost, input.len());
        (innermost.clone(), "this block is not closed".to_owned(), insert)
    };
    let brace = offset(block.text_range().start());
    Some(SyntaxError {
        range:   input.len()..input.len(),
        message: "unexpected end of file, expecting \"}\"".to_owned(),
        hint:    Some(Hint {
            range: brace..brace + 1,
            message,
        }),
        insert:  Some(insert),
    })
}

/// The indentation of the line `offset` is on, in bytes of spaces and tabs, if nothing but those
/// comes before `offset` on its line.
fn indentation(input: &str, offset: usize) -> Option<usize> {
    let line_start = input[..offset].rfind('\n').map_or(0, |lf| lf + 1);
    let before = &input[line_start..offset];
    before
        .bytes()
        .all(|byte| byte == b' ' || byte == b'\t')
        .then_some(before.len())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use expect_test::{Expect, expect};
    use proptest::prelude::*;

    use super::super::lexer::tests::{PIECES, short_inputs};
    use super::*;
    use crate::syntax::SyntaxElement;

    /// What every tree must satisfy: it holds the input byte for byte, in the lexer's tokens, and
    /// every token and node sits where `syntax.md` ("Tree shape") says it can. Errors point into
    /// the input.
    fn assert_invariants(input: &str) {
        use SyntaxKind::{
            Arg, Block, Bom, Directive, Error, ErrorToken, LBrace, Name, QuotedString, RBrace,
            RawBlock, RawBody, Semicolon, SourceFile, Word,
        };
        let parse = parse(input);
        let root = parse.syntax();
        assert_eq!(root.text().to_string(), input);
        let tree_tokens: Vec<_> = root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .map(|token| (token.kind(), usize::from(token.text_range().start())))
            .collect();
        let lexed: Vec<_> = lex(input)
            .tokens
            .iter()
            .map(|token| (token.kind, token.range.start))
            .collect();
        assert_eq!(tree_tokens, lexed, "{input:?}");
        // An insert goes where text can be inserted.
        for error in parse.errors() {
            if let Some(insert) = &error.insert {
                assert!(input.is_char_boundary(insert.offset), "{input:?}: {insert:?}");
            }
        }
        for element in root.descendants_with_tokens() {
            let parent = element.parent().map(|parent| parent.kind());
            let kind = element.kind();
            let allowed = match kind {
                // The rest of the input past `MAX_NESTING`.
                _ if element.as_token().is_some() && parent == Some(Error) => true,
                SourceFile => parent.is_none(),
                Directive | Error => matches!(parent, Some(SourceFile | Block)),
                Name | Arg | RawBlock | Semicolon => parent == Some(Directive),
                Block => matches!(parent, Some(Directive | Error)),
                Word | QuotedString | ErrorToken => matches!(parent, Some(Name | Arg)),
                LBrace => matches!(parent, Some(Block | RawBlock)),
                RBrace => matches!(parent, Some(Block | RawBlock)),
                RawBody => parent == Some(RawBlock),
                Bom => parent == Some(SourceFile),
                _ => kind.is_trivia() && matches!(parent, Some(SourceFile | Block | Directive)),
            };
            assert!(allowed, "{kind:?} in {parent:?} in {input:?}:\n{root:#?}");
            if let Some(node) = element.as_node() {
                let first = node.first_child_or_token().map(|first| first.kind());
                let starts_right = match kind {
                    Name | Arg => node.children_with_tokens().count() == 1,
                    Directive => first == Some(Name),
                    Block | RawBlock => first == Some(LBrace),
                    Error => first.is_some(),
                    _ => true,
                };
                assert!(starts_right, "{kind:?} in {input:?}:\n{root:#?}");
            }
        }
        for error in parse.errors() {
            let hint = error.hint.as_ref().map(|hint| &hint.range);
            for range in std::iter::once(&error.range).chain(hint) {
                assert!(range.start <= range.end && range.end <= input.len(), "{input:?}");
                assert!(input.is_char_boundary(range.start), "{input:?}");
                assert!(input.is_char_boundary(range.end), "{input:?}");
            }
        }
    }

    #[test]
    fn every_short_input_keeps_the_invariants() {
        for input in short_inputs() {
            assert_invariants(&input);
        }
    }

    proptest! {
        #[test]
        fn long_inputs_keep_the_invariants(
            pieces in prop::collection::vec(prop::sample::select(PIECES), 0..60),
        ) {
            assert_invariants(&pieces.concat());
        }

        #[test]
        fn arbitrary_text_keeps_the_invariants(input in any::<String>()) {
            assert_invariants(&input);
        }
    }

    #[test]
    fn nesting_is_limited() {
        let nested = |depth: usize| format!("{}{}", "a {".repeat(depth), "}".repeat(depth));
        assert!(parse(&nested(MAX_NESTING)).errors().is_empty());
        let parse = parse(&nested(100_000));
        assert_eq!(parse.errors().len(), 2, "{:?}", parse.errors());
        assert_eq!(parse.errors()[0].range.start, 3 * MAX_NESTING + 2);
        assert!(parse.errors()[1].message.contains("expecting \"}\""));
        let depth = parse
            .syntax()
            .descendants()
            .map(|node| node.ancestors().count() - 1)
            .max();
        // The source file, a directive and a block per level, the error node.
        assert_eq!(depth, Some(1 + 2 * MAX_NESTING + 1));
        assert_invariants(&"{".repeat(1000));
    }

    /// The tree, then the errors with their ranges and hints.
    fn check(input: &str, expected: &Expect) {
        let parse = parse(input);
        let tree = parse.syntax();
        assert_eq!(tree.text().to_string(), input, "the tree must hold the input");
        let mut dump = format!("{tree:#?}");
        for error in parse.errors() {
            let range = &error.range;
            write!(dump, "error {range:?}: {}", error.message).unwrap();
            if let Some(hint) = &error.hint {
                write!(dump, "\n  hint {:?}: {}", hint.range, hint.message).unwrap();
            }
            dump.push('\n');
        }
        expected.assert_eq(&dump);
    }

    #[test]
    fn directives_and_blocks() {
        check(
            "worker_processes 1;\nhttp {\n  server { listen 80; }\n}\n",
            &expect![[r#"
                SourceFile@0..53
                  Directive@0..19
                    Name@0..16
                      Word@0..16 "worker_processes"
                    Whitespace@16..17 " "
                    Arg@17..18
                      Word@17..18 "1"
                    Semicolon@18..19 ";"
                  Newline@19..20 "\n"
                  Directive@20..52
                    Name@20..24
                      Word@20..24 "http"
                    Whitespace@24..25 " "
                    Block@25..52
                      LBrace@25..26 "{"
                      Newline@26..27 "\n"
                      Whitespace@27..29 "  "
                      Directive@29..50
                        Name@29..35
                          Word@29..35 "server"
                        Whitespace@35..36 " "
                        Block@36..50
                          LBrace@36..37 "{"
                          Whitespace@37..38 " "
                          Directive@38..48
                            Name@38..44
                              Word@38..44 "listen"
                            Whitespace@44..45 " "
                            Arg@45..47
                              Word@45..47 "80"
                            Semicolon@47..48 ";"
                          Whitespace@48..49 " "
                          RBrace@49..50 "}"
                      Newline@50..51 "\n"
                      RBrace@51..52 "}"
                  Newline@52..53 "\n"
            "#]],
        );
    }

    /// One comment between arguments, one between the name and the `{`. Trivia after the `;` or `}`
    /// belong to the enclosing block.
    #[test]
    fn comments_and_line_breaks_inside_a_directive_belong_to_it() {
        check(
            "server # c\n{\n  listen 80 # port\n    default;  # trailing\n}\n",
            &expect![[r##"
                SourceFile@0..59
                  Directive@0..58
                    Name@0..6
                      Word@0..6 "server"
                    Whitespace@6..7 " "
                    Comment@7..10 "# c"
                    Newline@10..11 "\n"
                    Block@11..58
                      LBrace@11..12 "{"
                      Newline@12..13 "\n"
                      Whitespace@13..15 "  "
                      Directive@15..44
                        Name@15..21
                          Word@15..21 "listen"
                        Whitespace@21..22 " "
                        Arg@22..24
                          Word@22..24 "80"
                        Whitespace@24..25 " "
                        Comment@25..31 "# port"
                        Newline@31..32 "\n"
                        Whitespace@32..36 "    "
                        Arg@36..43
                          Word@36..43 "default"
                        Semicolon@43..44 ";"
                      Whitespace@44..46 "  "
                      Comment@46..56 "# trailing"
                      Newline@56..57 "\n"
                      RBrace@57..58 "}"
                  Newline@58..59 "\n"
            "##]],
        );
    }

    /// nginx doesn't record quoting, so a quoted name is a name. `if` conditions are plain tokens.
    #[test]
    fn quoted_name_and_if_condition() {
        check(
            "\"worker_processes\" 1;\nif ($a = \"b\") {}",
            &expect![[r#"
                SourceFile@0..38
                  Directive@0..21
                    Name@0..18
                      QuotedString@0..18 "\"worker_processes\""
                    Whitespace@18..19 " "
                    Arg@19..20
                      Word@19..20 "1"
                    Semicolon@20..21 ";"
                  Newline@21..22 "\n"
                  Directive@22..38
                    Name@22..24
                      Word@22..24 "if"
                    Whitespace@24..25 " "
                    Arg@25..28
                      Word@25..28 "($a"
                    Whitespace@28..29 " "
                    Arg@29..30
                      Word@29..30 "="
                    Whitespace@30..31 " "
                    Arg@31..34
                      QuotedString@31..34 "\"b\""
                    Arg@34..35
                      Word@34..35 ")"
                    Whitespace@35..36 " "
                    Block@36..38
                      LBrace@36..37 "{"
                      RBrace@37..38 "}"
            "#]],
        );
    }

    /// Only an unquoted name ending in `_by_lua_block` makes a raw block, empty ones included.
    #[test]
    fn raw_blocks() {
        check(
            "content_by_lua_block { ngx.say(\"}\") }\nset_by_lua_block $x {}\n\"content_by_lua_block\" {}",
            &expect![[r#"
                SourceFile@0..86
                  Directive@0..37
                    Name@0..20
                      Word@0..20 "content_by_lua_block"
                    Whitespace@20..21 " "
                    RawBlock@21..37
                      LBrace@21..22 "{"
                      RawBody@22..36 " ngx.say(\"}\") "
                      RBrace@36..37 "}"
                  Newline@37..38 "\n"
                  Directive@38..60
                    Name@38..54
                      Word@38..54 "set_by_lua_block"
                    Whitespace@54..55 " "
                    Arg@55..57
                      Word@55..57 "$x"
                    Whitespace@57..58 " "
                    RawBlock@58..60
                      LBrace@58..59 "{"
                      RBrace@59..60 "}"
                  Newline@60..61 "\n"
                  Directive@61..86
                    Name@61..83
                      QuotedString@61..83 "\"content_by_lua_block\""
                    Whitespace@83..84 " "
                    Block@84..86
                      LBrace@84..85 "{"
                      RBrace@85..86 "}"
            "#]],
        );
    }

    #[test]
    fn bom() {
        check(
            "\u{feff}# note\na;",
            &expect![[r##"
                SourceFile@0..12
                  Bom@0..3 "\u{feff}"
                  Comment@3..9 "# note"
                  Newline@9..10 "\n"
                  Directive@10..12
                    Name@10..11
                      Word@10..11 "a"
                    Semicolon@11..12 ";"
            "##]],
        );
    }

    /// The next line's words become arguments. Explaining that needs the directive database, so
    /// the parser reports nothing.
    #[test]
    fn missing_semicolon() {
        check(
            "listen 80\nserver_name a;",
            &expect![[r#"
                SourceFile@0..24
                  Directive@0..24
                    Name@0..6
                      Word@0..6 "listen"
                    Whitespace@6..7 " "
                    Arg@7..9
                      Word@7..9 "80"
                    Newline@9..10 "\n"
                    Arg@10..21
                      Word@10..21 "server_name"
                    Whitespace@21..22 " "
                    Arg@22..23
                      Word@22..23 "a"
                    Semicolon@23..24 ";"
            "#]],
        );
    }

    /// The error sits where the `;` is missing. Trailing trivia go after the directive.
    #[test]
    fn directive_at_end_of_file() {
        check(
            "listen 80 # c\n",
            &expect![[r##"
                SourceFile@0..14
                  Directive@0..9
                    Name@0..6
                      Word@0..6 "listen"
                    Whitespace@6..7 " "
                    Arg@7..9
                      Word@7..9 "80"
                  Whitespace@9..10 " "
                  Comment@10..13 "# c"
                  Newline@13..14 "\n"
                error 9..9: unexpected end of file, expecting ";" or "}"
            "##]],
        );
    }

    #[test]
    fn unclosed_block_hint_from_indentation() {
        check(
            "http {\n  server {\n    listen 80;\n  server {\n    listen 81;\n  }\n}\n",
            &expect![[r#"
                SourceFile@0..65
                  Directive@0..65
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..65
                      LBrace@5..6 "{"
                      Newline@6..7 "\n"
                      Whitespace@7..9 "  "
                      Directive@9..64
                        Name@9..15
                          Word@9..15 "server"
                        Whitespace@15..16 " "
                        Block@16..64
                          LBrace@16..17 "{"
                          Newline@17..18 "\n"
                          Whitespace@18..22 "    "
                          Directive@22..32
                            Name@22..28
                              Word@22..28 "listen"
                            Whitespace@28..29 " "
                            Arg@29..31
                              Word@29..31 "80"
                            Semicolon@31..32 ";"
                          Newline@32..33 "\n"
                          Whitespace@33..35 "  "
                          Directive@35..62
                            Name@35..41
                              Word@35..41 "server"
                            Whitespace@41..42 " "
                            Block@42..62
                              LBrace@42..43 "{"
                              Newline@43..44 "\n"
                              Whitespace@44..48 "    "
                              Directive@48..58
                                Name@48..54
                                  Word@48..54 "listen"
                                Whitespace@54..55 " "
                                Arg@55..57
                                  Word@55..57 "81"
                                Semicolon@57..58 ";"
                              Newline@58..59 "\n"
                              Whitespace@59..61 "  "
                              RBrace@61..62 "}"
                          Newline@62..63 "\n"
                          RBrace@63..64 "}"
                      Newline@64..65 "\n"
                error 65..65: unexpected end of file, expecting "}"
                  hint 16..17: this block is probably the one not closed: going by the indentation, its "}" belongs before line 4
            "#]],
        );
    }

    /// With two candidates, the hint takes the block whose dedented line comes first, here the
    /// `location` (line 4), not the `server` that holds it (line 6).
    #[test]
    fn unclosed_block_hint_takes_the_earliest_dedent() {
        check(
            "http {\n  server {\n    location / {\n    return 200;\n    }\n  listen 80;\n  }\n",
            &expect![[r#"
                SourceFile@0..74
                  Directive@0..74
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..74
                      LBrace@5..6 "{"
                      Newline@6..7 "\n"
                      Whitespace@7..9 "  "
                      Directive@9..73
                        Name@9..15
                          Word@9..15 "server"
                        Whitespace@15..16 " "
                        Block@16..73
                          LBrace@16..17 "{"
                          Newline@17..18 "\n"
                          Whitespace@18..22 "    "
                          Directive@22..56
                            Name@22..30
                              Word@22..30 "location"
                            Whitespace@30..31 " "
                            Arg@31..32
                              Word@31..32 "/"
                            Whitespace@32..33 " "
                            Block@33..56
                              LBrace@33..34 "{"
                              Newline@34..35 "\n"
                              Whitespace@35..39 "    "
                              Directive@39..50
                                Name@39..45
                                  Word@39..45 "return"
                                Whitespace@45..46 " "
                                Arg@46..49
                                  Word@46..49 "200"
                                Semicolon@49..50 ";"
                              Newline@50..51 "\n"
                              Whitespace@51..55 "    "
                              RBrace@55..56 "}"
                          Newline@56..57 "\n"
                          Whitespace@57..59 "  "
                          Directive@59..69
                            Name@59..65
                              Word@59..65 "listen"
                            Whitespace@65..66 " "
                            Arg@66..68
                              Word@66..68 "80"
                            Semicolon@68..69 ";"
                          Newline@69..70 "\n"
                          Whitespace@70..72 "  "
                          RBrace@72..73 "}"
                      Newline@73..74 "\n"
                error 74..74: unexpected end of file, expecting "}"
                  hint 33..34: this block is probably the one not closed: going by the indentation, its "}" belongs before line 4
            "#]],
        );
    }

    /// A `}` indented less than the block's line belongs to an outer block.
    #[test]
    fn unclosed_block_hint_from_a_closing_brace() {
        check(
            "http {\n  server {\n    listen 80;\n}\n",
            &expect![[r#"
                SourceFile@0..35
                  Directive@0..35
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..35
                      LBrace@5..6 "{"
                      Newline@6..7 "\n"
                      Whitespace@7..9 "  "
                      Directive@9..34
                        Name@9..15
                          Word@9..15 "server"
                        Whitespace@15..16 " "
                        Block@16..34
                          LBrace@16..17 "{"
                          Newline@17..18 "\n"
                          Whitespace@18..22 "    "
                          Directive@22..32
                            Name@22..28
                              Word@22..28 "listen"
                            Whitespace@28..29 " "
                            Arg@29..31
                              Word@29..31 "80"
                            Semicolon@31..32 ";"
                          Newline@32..33 "\n"
                          RBrace@33..34 "}"
                      Newline@34..35 "\n"
                error 35..35: unexpected end of file, expecting "}"
                  hint 16..17: this block is probably the one not closed: going by the indentation, its "}" belongs before line 4
            "#]],
        );
    }

    #[test]
    fn unclosed_block_without_a_hint() {
        check(
            "http {\n  server {\n    listen 80;\n",
            &expect![[r#"
                SourceFile@0..33
                  Directive@0..33
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..33
                      LBrace@5..6 "{"
                      Newline@6..7 "\n"
                      Whitespace@7..9 "  "
                      Directive@9..33
                        Name@9..15
                          Word@9..15 "server"
                        Whitespace@15..16 " "
                        Block@16..33
                          LBrace@16..17 "{"
                          Newline@17..18 "\n"
                          Whitespace@18..22 "    "
                          Directive@22..32
                            Name@22..28
                              Word@22..28 "listen"
                            Whitespace@28..29 " "
                            Arg@29..31
                              Word@29..31 "80"
                            Semicolon@31..32 ";"
                          Newline@32..33 "\n"
                error 33..33: unexpected end of file, expecting "}"
                  hint 16..17: this block is not closed
            "#]],
        );
    }

    /// The text with the first error's insert applied, if it has one.
    fn mended(input: &str) -> Option<String> {
        let insert = parse(input).errors().first()?.insert.clone()?;
        let mut text = input.to_owned();
        text.insert_str(insert.offset, &insert.text);
        Some(text)
    }

    #[test]
    fn obvious_inserts_mend_the_error() {
        for (input, expected) in [
            ("gzip on", "gzip on;"),
            ("http { gzip on }", "http { gzip on; }"),
            // The block the indentation says lost its `}`, indented as its directive.
            (
                "http {\n  server {\n    listen 80;\n}\n",
                "http {\n  server {\n    listen 80;\n  }\n}\n",
            ),
            (
                "http {\n\tserver {\n\t\tlisten 80;\n\tlocation / {\n\t}\n}\n",
                "http {\n\tserver {\n\t\tlisten 80;\n\t}\n\tlocation / {\n\t}\n}\n",
            ),
            // Otherwise at the end, on a line of its own.
            ("http {\n  gzip on;\n", "http {\n  gzip on;\n}\n"),
            ("http {\n  gzip on;", "http {\n  gzip on;\n}\n"),
            // The file's line ending.
            ("http {\r\n  gzip on;", "http {\r\n  gzip on;\r\n}\r\n"),
        ] {
            let text = mended(input);
            assert_eq!(text.as_deref(), Some(expected), "{input:?}");
            assert!(parse(expected).errors().is_empty(), "{expected:?}");
        }
        // Not obvious: a `}` with nothing to close, a stray `;`.
        for input in ["}", "gzip on; }", ";"] {
            assert_eq!(mended(input), None, "{input:?}");
        }
    }

    #[test]
    fn unexpected_closing_brace_at_top_level() {
        check(
            "a;\n}\nb;",
            &expect![[r#"
                SourceFile@0..7
                  Directive@0..2
                    Name@0..1
                      Word@0..1 "a"
                    Semicolon@1..2 ";"
                  Newline@2..3 "\n"
                  Error@3..4
                    RBrace@3..4 "}"
                  Newline@4..5 "\n"
                  Directive@5..7
                    Name@5..6
                      Word@5..6 "b"
                    Semicolon@6..7 ";"
                error 3..4: unexpected "}"
            "#]],
        );
    }

    /// The `}` ends the directive unterminated and still closes the block: one error.
    #[test]
    fn closing_brace_inside_a_directive() {
        check(
            "http { return 200 x }",
            &expect![[r#"
                SourceFile@0..21
                  Directive@0..21
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..21
                      LBrace@5..6 "{"
                      Whitespace@6..7 " "
                      Directive@7..19
                        Name@7..13
                          Word@7..13 "return"
                        Whitespace@13..14 " "
                        Arg@14..17
                          Word@14..17 "200"
                        Whitespace@17..18 " "
                        Arg@18..19
                          Word@18..19 "x"
                      Whitespace@19..20 " "
                      RBrace@20..21 "}"
                error 20..21: unexpected "}"
            "#]],
        );
    }

    #[test]
    fn closing_brace_inside_a_directive_at_top_level() {
        check(
            "return 200 x }",
            &expect![[r#"
                SourceFile@0..14
                  Directive@0..12
                    Name@0..6
                      Word@0..6 "return"
                    Whitespace@6..7 " "
                    Arg@7..10
                      Word@7..10 "200"
                    Whitespace@10..11 " "
                    Arg@11..12
                      Word@11..12 "x"
                  Whitespace@12..13 " "
                  Error@13..14
                    RBrace@13..14 "}"
                error 13..14: unexpected "}"
            "#]],
        );
    }

    #[test]
    fn stray_semicolons() {
        check(
            ";\nhttp {};",
            &expect![[r#"
                SourceFile@0..10
                  Error@0..1
                    Semicolon@0..1 ";"
                  Newline@1..2 "\n"
                  Directive@2..9
                    Name@2..6
                      Word@2..6 "http"
                    Whitespace@6..7 " "
                    Block@7..9
                      LBrace@7..8 "{"
                      RBrace@8..9 "}"
                  Error@9..10
                    Semicolon@9..10 ";"
                error 0..1: unexpected ";"
                error 9..10: unexpected ";"
            "#]],
        );
    }

    /// The block is wrapped in an error node, so its contents still parse and its `}` matches.
    #[test]
    fn block_without_directive() {
        check(
            "{ a; }\nb;",
            &expect![[r#"
                SourceFile@0..9
                  Error@0..6
                    Block@0..6
                      LBrace@0..1 "{"
                      Whitespace@1..2 " "
                      Directive@2..4
                        Name@2..3
                          Word@2..3 "a"
                        Semicolon@3..4 ";"
                      Whitespace@4..5 " "
                      RBrace@5..6 "}"
                  Newline@6..7 "\n"
                  Directive@7..9
                    Name@7..8
                      Word@7..8 "b"
                    Semicolon@8..9 ";"
                error 0..1: unexpected "{"
            "#]],
        );
    }

    /// The lexer reports it. The parser adds nothing about the end of the file.
    #[test]
    fn unterminated_quoted_string() {
        check(
            "http { a \"b;\n}",
            &expect![[r#"
                SourceFile@0..14
                  Directive@0..14
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..14
                      LBrace@5..6 "{"
                      Whitespace@6..7 " "
                      Directive@7..14
                        Name@7..8
                          Word@7..8 "a"
                        Whitespace@8..9 " "
                        Arg@9..14
                          ErrorToken@9..14 "\"b;\n}"
                error 9..10: missing terminating """ character
            "#]],
        );
    }

    #[test]
    fn junk_after_a_closing_quote() {
        check(
            "a \"b\"c;",
            &expect![[r#"
                SourceFile@0..7
                  Directive@0..7
                    Name@0..1
                      Word@0..1 "a"
                    Whitespace@1..2 " "
                    Arg@2..5
                      QuotedString@2..5 "\"b\""
                    Arg@5..6
                      ErrorToken@5..6 "c"
                    Semicolon@6..7 ";"
                error 5..6: unexpected "c"
            "#]],
        );
    }

    #[test]
    fn unterminated_raw_block() {
        check(
            "http { content_by_lua_block { ngx.say(1)",
            &expect![[r#"
                SourceFile@0..40
                  Directive@0..40
                    Name@0..4
                      Word@0..4 "http"
                    Whitespace@4..5 " "
                    Block@5..40
                      LBrace@5..6 "{"
                      Whitespace@6..7 " "
                      Directive@7..40
                        Name@7..27
                          Word@7..27 "content_by_lua_block"
                        Whitespace@27..28 " "
                        RawBlock@28..40
                          LBrace@28..29 "{"
                          RawBody@29..40 " ngx.say(1)"
                error 28..29: unexpected end of file, expecting terminating characters for lua code block
            "#]],
        );
    }

    #[test]
    fn empty_input() { check("", &expect!["SourceFile@0..0\n"]); }
}
