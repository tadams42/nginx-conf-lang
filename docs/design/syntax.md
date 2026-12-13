# Syntax

The formatter and the language server share one parser. It has to be:

- **Lossless.** The tree holds every byte of the input, comments and whitespace included, so the
  formatter can see comments and the server can map any offset back to a node.
- **Error tolerant.** The server parses half-typed text on every keystroke and must still give a
  useful tree.
- **Faithful.** It splits text into tokens exactly the way nginx does. A parser that is more
  lenient or stricter than nginx produces wrong diagnostics and, worse, lets the formatter change
  what a file means.

## nginx's lexical rules

nginx tokenises configuration in `ngx_conf_read_token()` in `src/core/ngx_conf_file.c`. There is
no grammar file. The rules below come from that function in nginx 1.30 (the file is identical in
1.30.0 and 1.30.9), with line numbers from that version. Every rule has a case in
`tests/oracle/lexical*.toml` that a real `nginx -t` confirmed, and the same case states the tokens
the lexer must produce for it. What the oracle can't reach (the end of the file, NUL bytes, error
ranges) has unit tests in the lexer.

1. Exactly four bytes separate tokens: space, tab, CR and LF (lines 633, 663, 753). Form feed,
   vertical tab, NUL and non-ASCII bytes are word bytes. (Rust's `is_ascii_whitespace` includes
   form feed, so it is the wrong test.) Newlines matter in one place only, see rule 3. A directive
   can span any number of lines.
2. `;` ends a directive and `{` ends a directive's arguments and opens a block, also in the middle
   of an unquoted word: `server{` is `server` and `{`. `}` closes a block. A `;` or `{` with no
   directive before it, and a `}` while a directive is still open, are errors
   (`unexpected ";"`, `unexpected "{"`, `unexpected "}"`, lines 669 to 690). Nothing has to follow a
   `}`: `}return 200 x;` is fine, and `};` is an error. Those errors are the parser's, not the
   lexer's.
3. `#` starts a comment **only at the start of a token** (line 692). In `foo#bar` the `#` is part
   of the word. A comment can sit between the arguments of a directive. It runs to the next LF
   (line 618). A CR does not end it, so in a file with CR-only line breaks a comment swallows
   everything up to the next LF.
4. `"` and `'` start a quoted string only at the start of a token (lines 701 to 711). Inside a word
   they are ordinary characters. A quoted string can contain raw newlines and can be empty. nginx
   doesn't record that an argument was quoted, so `"worker_processes" 1;` is a valid directive.
   An unterminated quoted string runs to the end of the file.
5. After a closing quote the next byte must be whitespace, `;`, `{` or `)` (lines 632 to 656).
   Anything else is the error `unexpected "x"`: `"a"b`, `"a""b"`, `"a"#b` and `"a"}` are all
   errors. Quoted strings never join a neighbour. The `)` is not swallowed: it starts the next
   token, so `if ($a = "b")` ends with the arguments `b` and `)`, and `"1")x` is `1` and `)x`.
   For a non-ASCII character nginx quotes only its first byte, which is not valid UTF-8 alone, so
   the lexer's message quotes the whole character.
6. `\` makes the next byte inert, in quoted and unquoted tokens alike, whatever that byte is (lines
   627, 696, 729). `\;` does not end a directive, and a `\` at the start of a token starts a word,
   so `\#x` and `\"x` are words. nginx then unescapes every token (lines 771 to 801), and only
   these escapes change: `\"`, `\'` and `\\` lose the backslash, and `\t`, `\r`, `\n` become tab, CR
   and LF. Every other escape keeps **both** bytes, so `a\;b` is the value `a\;b` and `\{` in a
   regex is a literal brace, not part of a quantifier. A backslash before a newline is not a line
   continuation: both bytes stay in the token.
7. A `{` directly after an unescaped `$` does not end a word, which allows the bracketed variable
   form `${name}` (lines 713, 723). Every `{` in a row after the `$` is skipped (`a${{b` is one
   word), and nothing tracks the closing `}`. `$a{` ends the word at the `{`, and so does `a\${`.
8. Inside an unquoted word, `}` does not end the token. It is recognised as a block close only at
   the start of a token. (`return 200 ok}` is one argument `ok}`, and the directive is still open.)
9. A regex that contains `{` or `;` must be quoted, for example
   `location ~ "^/a{2,3}$"`. Unquoted, the `{` opens a block, and escaping it does not help
   (rule 6).
10. `if` conditions have no lexical support. `if ($host = "a")` is the tokens `if`, `($host`, `=`,
    `"a"` and `)`. The parentheses are just characters of the first and last word (or separate
    tokens, rule 5). The `if` module reassembles the condition from the tokens.

### Token length

nginx reads the file through a 4096-byte buffer (`NGX_CONF_BUFFER`) and rejects a token that does
not fit: `too long parameter "<first 10 bytes>..." started`, or
`too long parameter, probably missing terminating """ character` while inside quotes (lines 555
to 577). The limit depends only on the text, not on where the token sits in the file, but it is
not just the token's length. nginx counts from the token's start (after the opening quote for a
quoted string, at the `#` for a comment) to the byte where it returns or starts the next token.
That gives these limits, each confirmed from both sides in `tests/oracle/lexical-limits.toml`:

| token                               | rejected from            |
| ----------------------------------- | ------------------------ |
| word followed by `;` or `{`         | 4096 bytes               |
| word followed by whitespace         | 4095 bytes               |
| quoted, followed by `;`, `{` or `)` | 4095 between the quotes  |
| quoted, followed by whitespace      | 4094 between the quotes  |
| comment                             | 4096 bytes, `#` included |

Nothing is rejected if the file ends before nginx needs the byte that no longer fits: a 4096-byte
word is fine as the last thing in a file, and a 4095-byte one followed by a space needs one more
byte after the space to be rejected.

The same measure covers two error cases. A quoted string followed by anything else (rule 5) is
measured as if a `;` followed it: when it is too long, nginx runs out of buffer before it reads the
junk and reports only the length. An unterminated quoted string is too long once 4096 bytes follow
its opening quote and the file goes on, with the "probably missing terminating" message.

The lexer reports these as errors on an otherwise normal token, and reports the length error
instead of the junk or unterminated-string error, as nginx does.

### Raw blocks (embedded Lua)

lua-nginx-module registers every `*_by_lua_block` directive with its own block parser
(`ngx_http_lua_conf_lua_block_parse` in `src/ngx_http_lua_directive.c`), which reads the body as
raw bytes to find the matching `}`. Lexing that body with nginx rules gets braces inside Lua
strings and comments wrong, and treats `#` as a comment.

The lexer therefore switches mode after `{` when the directive name ends in `_by_lua_block`. The
19 such directives of lua-nginx-module all have that suffix, and no other directive uses the block
parser. `stream-lua-nginx-module` (`preread_by_lua_block` and others) has its own copy of the
parser, which was not checked. The directive head before the `{` is ordinary nginx syntax: it may
hold comments and line breaks, `set_by_lua_block $res {` takes an argument, and
`content_by_lua_block{` needs no space. The suffix rule is syntactic and does not need the
directive database, which keeps the formatter independent of it. In raw mode the lexer emits one
`RAW_BODY` token for everything between the braces (none for `{}`). After the closing `}` the
nginx rules apply again, so `};` is an error.

The scanner is lua-nginx-module's, not Lua's. It looks for these patterns, leftmost first, and the
earlier one in this list wins at the same position:

- `{` and `}` change the nesting level. The block ends when it reaches zero.
- `[[`, `[=[`, `[==[` ... open a long string, and `--[[` (with any level) a long comment. Each
  closes at the first `]]` with the same number of `=`. Nothing inside is scanned. A missing close
  is the error
  `Lua code block missing the closing long bracket "]]", the inlined Lua code may be too long`,
  with the close of the right level in the quotes. lua-nginx-module only looks for the close in its
  4096-byte buffer, which starts at or before the long string's `[` or the long comment's first
  `-`. So a close that ends more than 4096 bytes after that start gives the same error wherever
  the bracket sits in the file. The lexer reports it there and goes on scanning after the close.
- `--` otherwise starts a line comment, up to the LF. `---[[` and `--x[[` are line comments.
- `"..."` and `'...'` are strings on one line, where `\` escapes any byte except LF. A quote
  without a match on its line is plain text, and scanning goes on after it. One consequence differs
  from Lua: `"a\` at the end of a line (a valid Lua string continuation) is not a string, so a `}`
  on the next line closes the block.
- Everything else, `#` and `;` included, is plain text. A stray `]]` is ignored.

The end of the file inside the body is the error
`unexpected end of file, expecting terminating characters for lua code block`.

Not emulated: lua-nginx-module scans with less lookahead than a whole line in some buffer
positions, so a string or comment longer than about 2 KiB can be cut at a buffer boundary and its
rest scanned as code. That depends on the byte offset in the file, and only affects Lua lines over
2 KiB long. For the same reason lua-nginx-module's `too long lua code block` error, after about
4 KiB of Lua without a brace, string, comment or long bracket, is not reported. Neither is the
missing-long-bracket error for a long string or comment of 4096 bytes or less that doesn't fit in
the rest of the buffer: an oracle case has a 4096-byte one fail at the start of a file and pass
2 KiB further in.

A quoted directive name (`"content_by_lua_block" {`) also switches nginx to Lua mode, since nginx
doesn't record quoting, but the lexer only looks at unquoted names.

If another module with raw blocks needs support later, it gets an entry in a small, hardcoded list
in the lexer next to the suffix rule.

## Tree shape

`rowan` provides the lossless green/red tree (D1). Node and token kinds:

```text
SOURCE_FILE
  BOM?                   only at the very start
  DIRECTIVE              name, arguments, then `;`, a BLOCK, a RAW_BLOCK or nothing
    NAME                 WORD | QUOTED_STRING | ERROR_TOKEN
    ARG*                 WORD | QUOTED_STRING | ERROR_TOKEN
    SEMICOLON | BLOCK | RAW_BLOCK
  BLOCK                  `{` (DIRECTIVE | ERROR | trivia)* `}`, the `}` missing at EOF
  RAW_BLOCK              `{` RAW_BODY? `}`, the body missing if empty, the `}` at EOF
  ERROR                  anything the parser could not place

tokens: WORD, QUOTED_STRING, L_BRACE, R_BRACE, SEMICOLON, COMMENT, WHITESPACE, NEWLINE, RAW_BODY,
        BOM, ERROR_TOKEN
```

In the code the kinds are `SyntaxKind` variants in CamelCase (`SourceFile`, `QuotedString`, ...).

Notes on the shape:

- **Comments and whitespace are tokens inside the tree**, attached to the innermost enclosing node,
  as rust-analyzer does. Trivia between the name, the arguments and the `;` or `{` belong to the
  `DIRECTIVE` (`server # c` + newline + `{` has the comment inside the directive). Trivia before a
  directive's name or after its `;` or block belong to the enclosing `BLOCK` or `SOURCE_FILE`, and
  so do trivia after the last argument of an unterminated directive. The formatter decides from
  the surrounding newlines whether a comment belongs to the line above (trailing) or stands on its
  own line. The tree does not guess.
- **A name can be quoted.** nginx doesn't record quoting (rule 4), so `"worker_processes" 1;` is a
  directive with a `QUOTED_STRING` name. An `ERROR_TOKEN` (an unterminated string, junk after a
  closing quote) is a name or an argument like any other token. The lexer has reported it.
- **Raw blocks follow the lexer.** A directive gets a `RAW_BLOCK` instead of a `BLOCK` when its name
  is a `WORD` ending in `_by_lua_block`, the same test the lexer uses to switch modes, so
  `content_by_lua_block {}` is a `RAW_BLOCK` without a body.
- **Newlines are separate from other whitespace.** Both the formatter and blank-line tracking ask
  "how many newlines are between these two things" constantly. A `NEWLINE` is an LF or a CRLF. A
  lone CR is `WHITESPACE`. `NEWLINE` tokens are not the only line breaks, though: a `WORD` can
  hold an escaped LF (`a\<LF>b`), a `QUOTED_STRING` and a `RAW_BODY` raw LFs, and a `COMMENT` a
  lone CR. Line counting has to look inside tokens.
- **One `WORD` per argument.** Variables inside a word (`$host`, `${scheme}`, `$1`) and inside
  double-quoted strings are not separate tokens. A small sub-lexer in `syntax::interp` splits a
  word into literal and variable parts on demand. That keeps the tree true to nginx's tokens and
  avoids a mismatch between "argument" and "token" in every position calculation.
- **Table bodies are ordinary blocks.** `map`, `geo`, `types`, `split_clients` and `charset_map`
  contain `key value;` entries rather than directives. Lexically they are the same, so the parser
  builds normal `DIRECTIVE` nodes. The analysis layer reads them as entries when the directive
  database marks the parent as a table block.

Typed wrappers over the untyped tree live in `syntax::ast`: `ast::Directive::name()`, `args()`,
`block()`, `ast::Block::directives()` and so on, as in rust-analyzer's `ast` module.

## Error recovery

The parser does not try to be clever about what the user meant. It builds the tree nginx would see,
and the analysis layer explains likely mistakes. Its messages are nginx's (`ngx_conf_parse` and
`ngx_conf_read_token`). nginx stops at the first error, while the parser goes on and reports one
error per cause: when the lexer has reported that the input ends inside a quoted string or a raw
block, the parser reports nothing more about the end of the file.

| input problem                       | tree                                                                      | error, then what analysis adds                                                                                                        |
| ----------------------------------- | ------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| missing `;`                         | the next line's words become arguments                                    | none from the parser. If an argument on a later line is a known directive name, analysis reports "missing `;`" and offers a quick fix |
| missing `}` at end of file          | open blocks closed at EOF, the `BLOCK` without `}`                        | `unexpected end of file, expecting "}"` at EOF, with a hint (2)                                                                       |
| `}` with no block to close          | `ERROR` node with the brace                                               | `unexpected "}"`                                                                                                                      |
| `}` while a directive is open       | the `DIRECTIVE` ends unterminated, the `}` closes the block               | `unexpected "}"`                                                                                                                      |
| `;` with no directive (also `};`)   | `ERROR` node with the `;`                                                 | `unexpected ";"`                                                                                                                      |
| `{` with no directive               | `ERROR` node around a normal `BLOCK`, so its `}` still matches            | `unexpected "{"`                                                                                                                      |
| unterminated quoted string          | string runs to EOF, `ERROR_TOKEN`                                         | the lexer's, at the opening quote (1)                                                                                                 |
| junk after a closing quote (`"a"b`) | `QUOTED_STRING`, then `ERROR_TOKEN` up to the next whitespace, `;` or `{` | the lexer's: the same message nginx gives, or the length error if the string is too long                                              |
| directive at EOF without `;`        | `DIRECTIVE` without terminator                                            | `unexpected end of file, expecting ";" or "}"`, empty, right after the directive's last token                                         |
| raw block body runs to EOF          | `RAW_BLOCK` without `}`                                                   | the lexer's                                                                                                                           |
| blocks nested over 100 deep         | the rest of the input in one flat `ERROR` node (3)                        | `blocks nested more than 100 deep are not supported`, at the `{`                                                                      |

(1) nginx only reports the end of the file in the middle of a directive, so the message is the
lexer's own: `missing terminating """ character`. Past 4096 bytes it is nginx's length error
instead (see "Token length").

(2) The block still open at EOF is often not the one that lost its `}`: the braces after the lost
one match differently from what the author meant. The indentation tells. Inside the outermost
unclosed block, a block is a candidate when it holds a directive indented no deeper than the
block's own line, or a `}` indented less. Of the candidates, the hint takes the one whose such line
comes first in the file, which may be nested inside another candidate (A46). It points at that
block's `{` and names the line its `}` probably belongs before. Without a candidate it points at
the innermost unclosed block.

Three errors also carry the text that mends them (`SyntaxError::insert`), which the editor offers
as a quick fix (D94): the `;` of a directive cut off by the end of the file, or by the `}` of an
open block, and the `}` of the block at EOF, on a line of its own before the line the hint names,
or at the end without a candidate, indented as the block's directive, its line ending the file's
first one.

(3) rowan hashes and drops trees recursively. A tree nested thousands of levels deep is slow to
build and overflows the stack when it is dropped, which `catch_unwind` in the server can't catch.
nginx has no such limit, but real configurations nest a handful of levels (D20).

The missing-semicolon heuristic needs the directive database, so it lives in `analysis`, not in
the parser.

## Encoding

nginx reads bytes. The parser works on `&str`. A file that is not valid UTF-8 is decoded lossily
for the server with a warning diagnostic on line 1. The formatter refuses to touch it.

A UTF-8 byte order mark is not skipped by nginx: it is the start of the first token, which nginx
then reads as a word whatever follows. `\uFEFFworker_processes 1;` has an unknown directive name,
and `\uFEFF# note` is the directive `\uFEFF#` with the comment's words as arguments (both
confirmed by oracle cases).

The lexer emits the BOM as a `BOM` token without an error and lexes the rest as if it were not
there (D18), so `# note` after it is a comment. When anything but a word byte follows the BOM (a
`#`, a quote, `;`, `{`, `}` or whitespace), its tokens differ from nginx's. The file is rejected
either way: the server reports the BOM as an error (A39), and removing it, which is the quick fix,
makes the lexer's tokens nginx's. The formatter leaves the BOM alone (removing it is a quick fix,
not a formatting decision). Only a BOM at the very start is a `BOM` token. Anywhere else U+FEFF
is a word character, as it is for nginx.

## Templates

The official nginx Docker image runs `envsubst` on `/etc/nginx/templates/*.template`. `${VAR}` is
also valid nginx variable syntax, so those files parse fine. How the server treats their
placeholders is in [workspace-model.md](workspace-model.md#docker-templates-a67). Template
languages with their own syntax (Jinja `{{ }}`, `{% %}`, ERB) are out of scope: they produce syntax
errors, and the formatter refuses such files.
