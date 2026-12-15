# Formatter

`nginx-conf fmt` and the language server's `textDocument/formatting` run the same function,
`nginx_conf_lang::fmt::format(&str, &Options) -> Result<String, FormatError>`. It has three
options, the ones nearly every opinionated formatter exposes (rustfmt, ruff, Prettier, Biome), and
no others (A76):

| option        | values         | default | meaning                                                      |
| ------------- | -------------- | ------- | ------------------------------------------------------------ |
| `indentStyle` | `space`, `tab` | `space` | what one level of indentation is made of                     |
| `indentWidth` | 1 to 8         | `4`     | spaces per level, or the columns a tab counts as (D54)       |
| `lineWidth`   | 40 to 320      | `100`   | the width directives are wrapped to and comments reflowed to |

Alignment, wrap style, blank lines and comment handling stay fixed. The rules below are written for
the defaults: "one level" means one indentation unit (4 spaces, or a tab), and "100 columns" means
the line width.

Where the options come from (A77, A78):

- `format.indent-style`, `format.indent-width` and `format.line-width` in the project settings file,
  or as `format.indentStyle` and so on in the editor's settings ([language-server.md](language-server.md#settings-d11)), and `fmt`'s flags
- built-in defaults, then editor settings, then the settings file, then `fmt`'s flags, later
  sources winning per key. For these keys the project file beats the editor, the reverse of every
  other setting (A38), so the editor and `nginx-conf fmt --check` in CI agree whenever the project
  sets them. Editor settings cover configurations with no project file, such as `/etc/nginx` over
  Remote-SSH
- the editor's `FormattingOptions` (`tabSize`, `insertSpaces`) are ignored, and there is no
  `.editorconfig` lookup

Any two installations of the same version produce identical output for identical input and
options. The library takes the options as a value (`fmt::Options`) and never reads files; finding
them is the binary's job. The ranges above are enforced where the options come in, the settings
and the flags: an out-of-range number in the settings file is an error on that number.

## Example

Input:

```nginx
http {
    include mime.types;
    default_type  application/octet-stream;
    sendfile on;  keepalive_timeout 65;
    #comment without space that is quite long and goes on and on, well past the one hundred character limit for sure
    server {

        listen 80;
        server_name example.com www.example.com api.example.com static.example.com media.example.com cdn.example.com;
        location / { try_files $uri $uri/ =404; }
    }
    map $http_upgrade $connection_upgrade {
        default upgrade;
        '' close;
    }
}
```

Output:

```nginx
http {
    include           mime.types;
    default_type      application/octet-stream;
    sendfile          on;
    keepalive_timeout 65;
    # comment without space that is quite long and goes on and on, well past the one hundred
    # character limit for sure
    server {
        listen      80;
        server_name example.com
            www.example.com
            api.example.com
            static.example.com
            media.example.com
            cdn.example.com;
        location / {
            try_files $uri $uri/ =404;
        }
    }
    map $http_upgrade $connection_upgrade {
        default upgrade;
        ''      close;
    }
}
```

## Rules

### Indentation and structure

1. Each block level indents by one level: 4 spaces by default (`indentStyle`, `indentWidth`). Top
   level is column 0.
2. One statement per line. `a; b;` on one line becomes two lines.
3. `{` goes on the directive's line, after one space. `}` goes on its own line at the directive's
   indentation.
4. Single-line blocks are expanded: `location / { return 200; }` becomes three lines.
5. An empty block stays on one line: `events {}`. A block that holds only comments is expanded.
6. Whitespace between arguments becomes exactly one space, except for alignment (below). Two
   arguments with no whitespace between them stay that way (A51). nginx lexes a quote directly
   followed by `)` as two tokens, so `if ($a = "0") {` keeps its `"0")`. When wrapping, the pair
   moves as one unit.
7. Argument text is never changed. Quotes, escapes, case, and variable syntax are kept byte for
   byte (A7).

### Alignment (A6, A12)

8. A **run** is a sequence of simple directives (ending in `;`, not blocks) at the same level, with
   no blank line, comment line or block directive between them.
9. Within a run, the first argument of every directive starts at the same column: the longest name
   in the run, plus one space. A run of one directive is just name, space, arguments.
10. There is no cap. One long name (`proxy_next_upstream_timeout`) pushes the whole run right. The
    way to avoid that is a blank line, which starts a new run. A directive that would fit on one
    line with one space after its name, but not at the run's column, leaves the run instead of
    being wrapped (A123): it keeps one space, and the rest of the run stays aligned. Whether a
    directive wraps then depends on its own length, not on a neighbour's name. One too long even
    with one space stays in the run and is wrapped (A22).
11. Inside table blocks (`map`, `geo`, `types`, `split_clients`, `charset_map`) the key is treated
    as the name, so tables line up as columns by the same rule. No special case is needed.
12. A directive with no arguments (`ip_hash;`, `http2_push_preload;`) stays in the run (it doesn't
    split it), but its name is left out of the width calculation, since it has no value to align.
    The same goes for a directive whose first argument doesn't follow its name on the same line,
    because a comment comes between them (rule 29, A63).
13. Only the first argument is aligned. Later arguments are separated by single spaces.

### Line width and wrapping (A4, A19)

14. Width is measured in display columns (`unicode-width`) and includes indentation. Each level
    counts `indentWidth` columns, a tab included (D54). The padding that aligns values (rule 9) is
    always spaces, so a run lines up however wide the reader's editor shows a tab.
15. A directive whose formatted line (aligned, with `;`) fits in the line width (100 columns by
    default) is put on one line,
    even if the input had it on several. Existing line breaks between arguments are not kept,
    with one exception (A124): a directive with two quoted arguments or more that the input had a
    line break between its arguments in keeps the wrapped layout of rule 16 whatever its width.
    Those are the pieces of one string, a `log_format`'s above all, which authors split where the
    logged line reads best; written on one line, they stay on one line.
    Rules 15 and 16 apply to directives ending in `;`. Block headers (`location ~* "..." {`,
    `if (...) {`, `map ... {`) are always one line, whatever their length (A30).
16. A directive that does not fit is wrapped: the name and first argument stay on the first line
    (at the aligned column), and every further argument goes on its own line, indented one level
    deeper than the directive (A21). `;` follows the last argument.
17. A single token longer than the remaining width is never split. The line is allowed to exceed
    the line width. Long URLs and long quoted `log_format` pieces are the usual cases.
18. A quoted string containing a literal newline is kept as is. Its lines are not re-indented,
    because the newlines are part of the value. The same goes for a word with an escaped newline
    (`a\` at the end of a line): nginx has no line continuation, so the newline is part of the
    word ([syntax.md](syntax.md), rule 6). A directive holding such a token is never wrapped
    (A52): it gets the one-line layout of rule 15, whatever the width of its lines.

`log_format` and similar directives that are made of many quoted pieces come out as:

```nginx
log_format main
    '$remote_addr - $remote_user [$time_local] "$request" '
    '$status $body_bytes_sent "$http_referer" '
    '"$http_user_agent" "$http_x_forwarded_for"';
```

### Blank lines (D9)

19. Runs of blank lines collapse to one.
20. No blank lines directly after `{` or directly before `}`.
21. No blank lines at the start of the file. Exactly one newline at the end. A file with no
    statements and no comments formats to nothing (just the BOM, if it has one) (A55).
22. Otherwise the author's blank lines (zero or one) are kept. They are how authors group
    directives, and with rule 8 they also control alignment.

### Trailing whitespace, line endings, encoding

23. Trailing whitespace is removed. A `\r` ending a comment counts, in a `fmt off` region too: one
    is only there at the end of a file with no `\n` after it, and the line break the formatter adds
    would make a CRLF of it (A66).
24. Line endings follow the file: if its first line break between tokens is CRLF, every line ends
    in CRLF; otherwise LF (D8, A62). A line break inside a token doesn't count, since the output's
    first line break between tokens has to be one the formatter wrote, or formatting the output
    again could pick the other ending. Line-ending policy belongs to git (`.gitattributes`), not to the formatter.
    Rules 23 and 24 apply to the lines the formatter lays out. Trailing whitespace and line breaks
    inside a token (rule 18) or a Lua body (rule 38) are part of it and kept.
25. A UTF-8 BOM is left in place (the language server reports it). Non-UTF-8 input is refused.
    U+FEFF anywhere else is part of a word. When such a word would come first in the output, one
    line break stays before it, since at the very start it would read as a BOM (D32).

### Comments (A3)

Comments are where a formatter most easily destroys information. Prose, commented-out
configuration, ASCII tables and licence headers all start with `#`, and only prose can be safely
reflowed.

**Placement.**

26. A comment on its own line is indented to the level of the statement that follows it. At the end
    of a block it is indented to the level of the block's contents.
27. A trailing comment (`listen 80; # public`) stays on its line, after one space.
28. A trailing comment is never moved or reflowed, even when it makes the line longer than the line
    width (F4). Like an unbreakable token (rule 17), it is allowed to overflow. The trailing
    comment is also left out of the width test in rules 15 and 16, so a long comment never forces a
    directive to wrap. When a directive does wrap, its trailing comment stays after the `;`.
29. A comment between the arguments of a multi-line directive forces the wrapped layout (rule 16),
    and the comment stays after the argument it followed. A comment that was on a line of its own
    stays on a line of its own, one level deeper than the directive. Where the comment ends a line
    that something must follow (A53):
    - after the name: the arguments start on the next line, one level deeper
    - after the last argument of a `;` directive: the `;` goes on a line of its own, one level
      deeper
    - after the last argument of a block header: the `{` goes on a line of its own, at the
      directive's indentation

    ```nginx
    resolver
      # (1)
      1.1.1.1
      # (2)
      8.8.8.8
      valid=60s;
    ```

**Normalising the marker.**

30. `#text` becomes `# text` when the character after `#` is a letter or digit. `##`, `#!`, `#-`,
    `#=`, `#*` and any other punctuation are left alone, so banner lines (`#####`, `# ---`) survive.
    A lone `#` (an empty comment line) stays `#`. This applies to every comment line, commented-out
    code, trailing comments and comments between arguments included (`#listen 80;` becomes
    `# listen 80;`) (A64). Only `nginx-conf: fmt off` regions and control lines are exempt.
    "Verbatim" in the table below means the text after the normalised marker.

**Blocks and classification.** Consecutive own-line comments with no blank line or statement
between them form a comment block, and so do consecutive own-line comments between a directive's
arguments (rule 29). The block is taken as the formatter prints it, at one indentation: how the
input indented the `#`s doesn't split it, or a second run would see a different block (D37). Each
line of a block is classified, in this order:

| class              | detection                                                                                                                                                                                          | treatment                              |
| ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------- |
| control line       | `#`, any spaces or tabs, then `nginx-conf:` (rule 36, `allow(...)`, `context=`) (D35)                                                                                                              | verbatim, marker not normalised        |
| commented-out code | the text after `#` lexes as nginx without an error token, and its last token other than a comment is `;`, `{` or `}` (so a lone `}`, and `content_by_lua_block {` though its body never closes)    | verbatim (only re-indented)            |
| empty              | `#` and nothing else                                                                                                                                                                               | paragraph separator, kept              |
| preformatted       | `#` not followed by a space (`##`, `#!`, `#-`, which rule 30 leaves alone), a tab anywhere, a run of 2+ spaces between words (tables), box drawing (U+2500 to U+257F), or mostly punctuation (D38) | verbatim                               |
| list item          | text starts with `- `, `* `, `+ `, or `N. `/`N) `                                                                                                                                                  | starts a new paragraph, hanging indent |
| preformatted       | prose indented by 2+ more spaces than the block's first prose or list line, unless it continues a list item (rule 31)                                                                              | verbatim                               |
| prose              | everything else                                                                                                                                                                                    | reflowed                               |

"Mostly punctuation" means fewer than half of the characters other than whitespace are letters or
digits (`# -----`, `# | a |`). The commented-out-code test is syntactic. It must not need the
directive database (see [architecture.md](architecture.md)), so the formatter's output doesn't
depend on which modules the database knows.

**Reflow.**

31. A paragraph is a maximal sequence of prose lines. A list item and the lines after it that are
    indented exactly to its text are one paragraph. A prose line after a list item that is not
    indented to its text starts a new paragraph.
32. A line ending in `:` ends its paragraph. (`Example:` followed by a commented-out directive is
    common, and joining them would be wrong even if the next line were prose.)
33. A paragraph is rewrapped only when one of its lines is longer than the line width at its new
    indentation (A57). Otherwise its lines are kept as written, however short, so hand-wrapped
    comments, licence headers and lines like "Self signed certs ... / Don't use them in production!"
    stay as they are. A rewrapped paragraph's words are joined with single spaces and filled
    greedily so that indentation plus `#` plus the text fits in the line width. Every line keeps the
    first line's spaces after `#`. List items wrap with a hanging indent under their text (A58).
34. A word that cannot fit is placed alone on its line and may exceed the line width (URLs).
35. Comments inside Lua bodies are part of the body: never normalised or reflowed, only moved with
    it (rule 38).

A break is never put where a second run of the formatter would read the lines differently, since
formatting must be idempotent (D39): a line must keep its class (a list item's first line stays a
list item, every other line stays prose, not commented-out code or punctuation) and must not end
in `:` (rule 32), and the next line must not start with a list marker (`-`, `1.`) or
`nginx-conf:`. Where the greedy break isn't allowed, the line gives up words until one is. Where
none is, it takes words past the width until one is.

**Escape hatch.**

36. Lines between `# nginx-conf: fmt off` and `# nginx-conf: fmt on` (both on their own lines, in
    the same block, not between a directive's arguments) are emitted exactly as written: their
    indentation, blank lines, trailing whitespace and line endings included. The two control lines
    themselves are indented like any comment. A `fmt off` with no `fmt on` after it in its block
    runs to the end of the block, or of the file (D36), and ends with its last statement or comment:
    whitespace after that on its last line is dropped like any trailing whitespace (A61). A `fmt on`
    inside a nested block or after a statement doesn't end the region. This is for hand-aligned
    tables and generated sections. Kept by decision A27.

### Embedded Lua (A20, A79)

37. The `*_by_lua_block {` line is formatted like any block directive.
38. The body is shifted as a unit (A79). The indentation every non-blank line starts with (the
    longest run of spaces and tabs common to all of them, compared byte for byte) is replaced by the
    indentation of the block's contents, one level deeper than the directive. The rest of each
    line, the indentation of lines relative to each other, and blank lines are kept byte for byte.
    A line holding only spaces and tabs (and the `\r` of a CRLF) counts as blank, so it neither
    takes part in the common indentation nor moves (A88).
    Only lines after the body's first line break count, so text on the `{` line never moves. A body
    on one line is unchanged.
    - A body containing `[[`, `[=`, `\z` or a backslash right before a line break is kept byte for
      byte as a whole (D55). Each can open a Lua string that spans lines, and the shift would change
      the string. Spotting them needs no Lua lexer, and a `[[` that opens no string only costs the
      shift.
    - Spaces and tabs after the `{` when nothing else follows on that line are trailing whitespace
      and dropped (A54). No Lua token can be open there.
39. The closing `}` is put at the directive's indentation if it is alone on its line. A one-line
    block (`content_by_lua_block { ngx.say("ok") }`) stays on one line, and rule 4 doesn't apply.

## Refusals (D6)

The formatter returns an error and changes nothing when:

- the file has syntax errors (any `ERROR` node or token)
- the file is not valid UTF-8
- the safety check below fails

The language server shows the reason in a message (`window/showMessage`, once per document version)
and returns no edits. Formatting half-broken input would mean guessing at structure, and a wrong
guess that the user saves is worse than no formatting.

## Safety net (D7)

After formatting, before returning, the formatter re-lexes its own output and compares it to the
input:

- the sequence of non-trivia tokens (words, quoted strings, `;`, `{`, `}`, raw bodies, the BOM)
  must be identical, byte for byte. A raw body is compared without the whitespace rules 38 and 39
  change: spaces and tabs before its first line break when nothing precedes them, and after its
  last line break when nothing follows them. When rule 38 shifted the body, its lines after the
  first line break are compared without their leading spaces and tabs, and the check confirms on
  its own that the body holds none of the sequences that make rule 38 keep a body as it is
- the sequence of comment words (the text after each comment's `#`, split on whitespace, so the
  marker normalisation of rule 30 and reflow don't change it) must be identical

Any difference is a formatter bug. The formatter returns `FormatError::Internal` with the first
mismatch instead of output, so a bug costs a refused format, never a changed config. The check is
cheap (two linear scans) and stays on in release builds.

Tests additionally check idempotence, `format(format(x)) == format(x)`, on every fixture, on the
corpus and under fuzzing. Fixtures run with the default options unless they name others. The
property test and the fuzz target draw the options at random, and the corpus is also formatted
with tabs and with a line width of 80.

## Command line

```text
nginx-conf fmt [OPTIONS] [PATH]...

  PATH            files or directories. Directories are searched recursively for nginx files
                  (see below), respecting .gitignore. No PATH, or `-`, reads stdin, writes stdout.

  --check         don't write; list files that would change; exit 1 if any would
  --diff          don't write; print a unified diff; exit 1 if any file would change
  --stdin-filepath <PATH>
                  name used in messages when reading stdin, and where its settings are looked for
  --indent-style <space|tab>
  --indent-width <N>
  --line-width <N>
                  the formatter options; each overrides the settings file (A78)
  --config <FILE> use this settings file (TOML, any name) instead of discovering one
  --no-config     ignore any settings file
  --color <auto|always|never>
  -q, --quiet     only errors (and the output: the diff, stdin mode's text)
  -V, --version
```

Exit codes: `0` success (or nothing to change), `1` `--check`/`--diff` found changes, `2` an input
could not be formatted (syntax error, I/O error, refusal). With several inputs, every input is
attempted and the highest exit code wins.

What goes where (A56):

- stdout carries the output: the formatted text in stdin mode (even when unchanged, so an editor
  can always take it), the diff of `--diff`, the file names `--check` lists (`<stdin>`, or the
  `--stdin-filepath` name, for stdin). After an error, stdin mode prints nothing on stdout.
- stderr carries messages: `formatted PATH` for each file rewritten, and errors as
  `PATH:LINE:COLUMN: error: message` (column in characters), with a `note:` line for a syntax
  error's hint. An error with no position in the file (one that can't be read or written, input
  that isn't UTF-8) is `PATH: error: message` (A65).
- `-q` drops the `formatted` lines and the `--check` list. Errors, the diff and stdin mode's
  output stay, since they are what was asked for.
- `--color` colors the diff and the `error` label. `auto` means: when the stream is a terminal and
  `NO_COLOR` is not set.

Only the three option flags change the output. They are for one-off runs and scripts. CI should
rely on the project settings file, which the editor reads too. Every other flag is about which files to
touch and how to report.

Each file's settings come from the nearest settings file (`.nginx-conf-lang.toml`, A132) found by
walking up from the file's directory to the enclosing git repository root or the filesystem root,
whichever comes first (D56). The editor takes a file's `format` keys from the nearest settings file
above it too (A135), so a file nested in a workspace folder formats the same in both.
For a symbolic link that is the directory of the file it leads to, so `sites-enabled/example`
formats like the file in `sites-available/` it points at (A86). Stdin is looked up from the
`--stdin-filepath` directory, links resolved the same way, or the current directory without it.
Only the `format` keys are used, and warnings about the file (editor-only keys) aren't shown.
`--config` reads any path as TOML (D109). A
file that can't be read or has errors is an error for the files it covers (exit code 2): its
errors are reported once, as `.nginx-conf-lang.toml:LINE:COLUMN: error: message`, then each file it
covers as `PATH: error: not formatted, ... has errors` (A87).

Directory search picks up `nginx.conf`, `*.conf`, `*.nginx`, `*.conf.template` and the files of
standard nginx layouts (`sites-available/*`, `sites-enabled/*`, `conf.d/*`, `snippets/*`).
Anything else has to be named explicitly. Plain `*.conf` is ambiguous on its own, but in a directory
the user pointed the formatter at it is a reasonable default. A file named explicitly is formatted
whatever its name. The search skips hidden files and directories, and honours `.gitignore` inside
a git repository (the `ignore` crate's defaults, as in ripgrep).

Symbolic links are followed, and each file is formatted once even when several paths lead to it.
The link stays a link: `sites-enabled/example` pointing into `sites-available/` rewrites the file
in `sites-available/`. A link that leads back to a directory above it is a loop: it is reported
as an error (exit code 2), and the rest of the search is still formatted (D40).

Writes are atomic: write to a temporary file in the same directory, then rename, keeping the
original permissions. A file whose formatting changes nothing is not written.

Integration points beyond the editor:

- CI runs `nginx-conf fmt --check`. There is no pre-commit hook or other per-tool integration
  (A59): `fmt` with file arguments and `--check` is the interface such tools call.

- stdin/stdout mode is what editors and formatter plugins call when they don't use the language
  server
