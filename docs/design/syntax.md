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
no grammar file. The rules below are from that function and must be checked against its current
source before the lexer is written (**to verify**: each rule gets a test whose expected result was
confirmed with a real `nginx -t`).

1. Whitespace (space, tab, CR, LF) separates tokens. Newlines have no meaning. A directive can
   span any number of lines.
2. `;` ends a directive. `{` ends a directive's arguments and opens a block. `}` closes a block.
3. `#` starts a comment **only at the start of a token**. In `foo#bar` the `#` is part of the word.
   A comment runs to the end of the line.
4. `"` and `'` start a quoted string only at the start of a token. Inside a word they are
   ordinary characters.
5. After a closing quote the next character must be whitespace, `;`, `{` or `)`. Anything else is
   an error (`unexpected "x"`).
6. `\` escapes the next character in both quoted and unquoted tokens. So `\;` in a word does not
   end the directive.
7. `${` inside a word does not open a block: `$` followed by `{` starts the bracketed variable form
   `${name}`.
8. Inside an unquoted word, `}` does not end the token. It is recognised as a block close only at
   the start of a token. (`return 200 ok}` is one argument `ok}`, not a closing brace.)
9. A regex that contains `{` or `;` must be quoted, for example
   `location ~ "^/a{2,3}$"`. Unquoted, the `{` opens a block.
10. `if` conditions have no lexical support. `if ($host = "a")` is the tokens `if`, `($host`, `=`,
    `"a"` and `)`. The parentheses are just characters of the first and last word (or separate
    tokens). The `if` module reassembles the condition from the tokens.

### Raw blocks (embedded Lua)

lua-nginx-module registers every `*_by_lua_block` directive with its own block parser, which scans
the body as Lua (strings, long brackets `[[...]]`, `[=[...]=]`, comments `--`, `--[[...]]`) to find
the matching `}`. Lexing that body with nginx rules gets braces inside Lua strings wrong.

The lexer therefore switches mode after `{` when the directive name ends in `_by_lua_block`. That
covers `content_by_lua_block`, `access_by_lua_block`, `init_by_lua_block` and the
`stream-lua-nginx-module` equivalents. The suffix rule is syntactic and does not need the directive
database, which keeps the formatter independent of it. In raw mode the lexer emits one `RAW_BODY`
token for everything between the braces, tracking only enough Lua syntax to find the closing brace.

If another module with raw blocks needs support later, it gets an entry in a small, hardcoded list
in the lexer next to the suffix rule.

## Tree shape

`rowan` provides the lossless green/red tree (D1). Node and token kinds:

```text
SOURCE_FILE
  DIRECTIVE              name, arguments, then `;` or a BLOCK
    NAME                 WORD token
    ARG*                 WORD | QUOTED_STRING
    SEMICOLON | BLOCK | RAW_BLOCK
  BLOCK                  `{` (DIRECTIVE | COMMENT | trivia)* `}`
  RAW_BLOCK              `{` RAW_BODY `}`
  ERROR                  anything the parser could not place

tokens: WORD, QUOTED_STRING, L_BRACE, R_BRACE, SEMICOLON, COMMENT, WHITESPACE, NEWLINE, RAW_BODY,
        ERROR_TOKEN
```

Notes on the shape:

- **Comments and whitespace are tokens inside the tree**, attached to the innermost enclosing node,
  as rust-analyzer does. The formatter decides from the surrounding newlines whether a comment
  belongs to the line above (trailing) or stands on its own line. The tree does not guess.
- **Newlines are separate from other whitespace.** Both the formatter and blank-line tracking ask
  "how many newlines are between these two things" constantly.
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
and the analysis layer explains likely mistakes.

| input problem                       | tree                                   | diagnostic and fix                                                                                                                  |
| ----------------------------------- | -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| missing `;`                         | the next line's words become arguments | if an argument on a later line is a known directive name, report "missing `;`" at the end of the earlier line and offer a quick fix |
| missing `}` at end of file          | open blocks closed at EOF              | error at EOF. A second hint points at the block whose contents' indentation suggests where the `}` was lost                         |
| unexpected `}` at top level         | `ERROR` node with the brace            | "unexpected `}`"                                                                                                                    |
| unterminated quoted string          | string runs to EOF, `ERROR_TOKEN`      | error at the opening quote                                                                                                          |
| junk after a closing quote (`"a"b`) | `ERROR_TOKEN`                          | same message nginx gives                                                                                                            |
| directive at EOF without `;`        | `DIRECTIVE` without terminator         | "expected `;` or `{`"                                                                                                               |

The missing-semicolon heuristic needs the directive database, so it lives in `analysis`, not in
the parser.

## Encoding

nginx reads bytes. The parser works on `&str`. A file that is not valid UTF-8 is decoded lossily
for the server with a warning diagnostic on line 1. The formatter refuses to touch it.

A UTF-8 byte order mark is not skipped by nginx and makes the first directive name invalid
(**to verify**). The parser keeps it as a token, the server reports it, and the formatter leaves it
alone (removing it is a quick fix, not a formatting decision).

## Templates

The official nginx Docker image runs `envsubst` on `/etc/nginx/templates/*.template`. `${VAR}` is
also valid nginx variable syntax, so those files parse fine. Template languages with their own
syntax (Jinja `{{ }}`, `{% %}`, ERB) are out of scope: they produce syntax errors, and the
formatter refuses such files.
