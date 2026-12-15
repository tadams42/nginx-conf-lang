# Language server

`nginx-conf lsp` speaks LSP over stdio, built on `lsp-server` and `lsp-types` (A13). It is meant for
VS Code first, but nothing in it is VS Code-specific: any LSP client can start it. This repository
ships no integration for any editor, and the VS Code extension lives in its own repository (A60).

Priorities: **P0** is needed for a first usable release, **P1** is what makes it "rich", **P2**
comes later. Milestones are in [roadmap.md](roadmap.md).

## Capabilities

| LSP feature                            | priority | what it does here                                                                                                              |
| -------------------------------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `textDocument/publishDiagnostics`      | P0       | syntax, context, arity, unknown names, version. See the catalogue below                                                        |
| `textDocument/formatting`              | P0       | the embedded formatter (A9), the same code as `nginx-conf fmt`                                                                 |
| `textDocument/documentSymbol`          | P0       | outline: `http` > `server` (named by `server_name` and `listen`) > `location` (modifier and path), plus `upstream`, `map`, ... |
| `textDocument/foldingRange`            | P0       | blocks, runs of comment lines, Lua bodies                                                                                      |
| `textDocument/semanticTokens/full`     | P0       | see "Semantic tokens"                                                                                                          |
| `textDocument/completion`              | P0/P1    | directive names (P0), arguments (P1). See "Completion"                                                                         |
| `textDocument/hover`                   | P0/P1    | directive docs (P0), variables, argument values, effective values (P1)                                                         |
| `textDocument/definition`              | P1       | upstreams, named locations, variables, zones, `log_format` names, include targets                                              |
| `textDocument/references`              | P1       | the same symbols                                                                                                               |
| `textDocument/rename`, `prepareRename` | P1       | variables, upstreams, named locations, zones, `log_format` names                                                               |
| `textDocument/documentLink`            | P1       | `include` and other path arguments open the file                                                                               |
| `textDocument/signatureHelp`           | P1       | directive syntax with the current argument highlighted. Triggers on space after the name                                       |
| `textDocument/codeAction`              | P1       | quick fixes listed in the diagnostic catalogue, and the include refactorings (see "Refactorings")                              |
| `textDocument/selectionRange`          | P1       | word → argument → directive → block → parent block                                                                             |
| `textDocument/inlayHint`               | P1       | closing-brace hints (`} server example.com`), off by default: effective values                                                 |
| `workspace/symbol`                     | P1       | servers, upstreams, named locations across every root                                                                          |
| `workspace/willRenameFiles`            | P1       | rewrites `include` lines when a file they name is renamed or moved (see "Refactorings")                                        |
| `textDocument/rangeFormatting`         | P2       | formats the smallest run of whole statements covering the range, aligned with its run                                          |
| `textDocument/codeLens`                | P2       | "N references" on upstreams. "Simulate request" on `server` blocks                                                             |
| `textDocument/diagnostic` (pull)       | no       | push is universal (D10). Revisit if an editor needs pull                                                                       |
| `textDocument/onTypeFormatting`        | no       | the editor's indentation rules cover typing. Formatting is a whole-file action                                                 |

Position encoding: the server offers UTF-8 through `general.positionEncodings` when the client lists
it, and falls back to UTF-16 (which VS Code uses). Conversions go through `line-index`, in the
library's `text` module. Only `\n` ends a line there, as for nginx: the protocol also counts a lone
`\r`, but editors normalise line endings, so it doesn't occur (A83). Positions past the end of a
line or of the text are clamped, never an error.

Text sync: incremental. Edits are applied to the stored text in order, each to the text the one
before left, then the file is reparsed in full (D2).

Formatting a file with syntax errors returns no edits and no error: format-on-save would otherwise
report an error on every save, and the `syntax` diagnostics already say what is wrong. A formatter
bug (the safety net refusing its own output) is an error response, so it gets seen (D45). A file
that isn't nginx configuration, though the editor took it for one by its name, gets no edits
either, and no diagnostics or semantic tokens (A125,
[workspace-model.md](workspace-model.md#files-that-arent-nginx-a125)).

### Context of a file

Completion, hover and semantic tokens take a block's context from the directive that opens it, and
the top level of a file from the workspace model ([workspace-model.md](workspace-model.md)): the
places its include sites are in, `main` for a root, and for an orphan its pragma, its template
suffix or what its contents suggest. A file included in a table block (`map $a $b { include
m.conf; }`) holds that table's entries, not directives (D68). This is `workspace` and
`analysis::context` in the library.

The last step of the orphan inference is the old guess from before the workspace model (D44): the
contexts in which every directive at the file's top level is allowed, a directive that would leave
none skipped, and any context for a file with nothing to go by.

## Completion

The completion context is computed from the tree at the cursor:

| cursor position                                                                                   | candidates                                                                                                                                                |
| ------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| start of a statement                                                                              | directives valid in the context, filtered by target version. Snippets insert argument placeholders and `{ }` for block directives                         |
| argument of a `Flag`                                                                              | `on`, `off`                                                                                                                                               |
| argument of an `Enum`                                                                             | its values; a list that takes several (`ssl_protocols`) leaves out those already there                                                                    |
| `Options` argument (`listen`, `server` in `upstream`, `access_log`, ...)                          | parameters not set yet (`ssl`, `http2`, `default_server`, `backlog=`); after `name=`, the values of a flag, enum or reference                             |
| after `$`                                                                                         | variables: those the configuration defines (named captures included), then embedded ones and prefix families (`http_`) of enabled modules, not NGINX Plus |
| `proxy_pass`, `fastcgi_pass`, `grpc_pass`, ...                                                    | upstream names, after the scheme where one is needed (`http://`, offered first); hostnames are free text                                                  |
| after `@` in `try_files`, `error_page`, `post_action`                                             | named locations of the enclosing `server`, or of every `server` outside one                                                                               |
| `Ref` arguments                                                                                   | names of the referenced kind (zones, `log_format` names), with `off` for a cache and the predefined `combined` log format                                 |
| `Path` arguments                                                                                  | files and directories of an absolute path, through the root's path mappings; a relative one only for `include`, against the root's directory (A117)       |
| `location` modifier position                                                                      | `=`, `~`, `~*`, `^~`, `@`                                                                                                                                 |
| `return` status position, `error_page` codes                                                      | HTTP status codes with reason phrases and nginx's own (444, 499, ...); 300 to 599 for `error_page`                                                        |
| `add_header`, `more_set_headers`; `proxy_set_header`, `grpc_set_header`, `more_set_input_headers` | common response headers; common request headers                                                                                                           |
| inside `types { }`                                                                                | MIME types, from nginx's `conf/mime.types`, with their extensions                                                                                         |
| inside a Lua body                                                                                 | nothing. The editor's Lua support handles it                                                                                                              |

A `$` completes only where `unknown-variable` would read a variable (`analysis::symbols`): not in
a regex, Lua or Perl code, a name being defined, a table's key, or a directive that compiles
nothing. Numbered captures (`$1`) are not offered: nothing tracks which regex is in scope yet
(D97). The analysis is `analysis::completion`, which says what is wanted and lists the fixed
words; the server looks the rest up in the symbol tables, the database and the disk. A candidate
replaces only its part of the argument: the name after `$` or `@`, the value after `=`, a URL's
host, a path's last component, and never the quotes (D98). Argument candidates keep that order,
the configuration's own names first; the editor filters them by what was typed.

Trigger characters: `$`, `@`, `/`, `=`. Directive names complete on identifier characters without a
trigger. A directive name is completed where a statement starts: at the start of the file or after
`;`, `{` or `}`. A word after another word on an unterminated line is an argument, as nginx reads
it.

Offered directives: never NGINX Plus ones (D5), only those of enabled `modules`, and only those in
the target version: `since` at most the target, and a removed directive only when the target
predates its removal. Without a `version` setting the target is the newest stable release known,
the newest with an even minor version (D49). A snippet inserts the arguments of the directive's
first syntax line as one placeholder, then `;`, or `{ }` around the cursor for a block directive.
The whole name under the cursor is replaced, and when arguments already follow it on its line, the
name alone is inserted.

Ordering: exact prefix matches first, then directives from modules already used in the file, then
the rest alphabetically. Deprecated directives are marked with `CompletionItemTag::Deprecated` and
sorted last.

## Hover

| target               | content                                                                                                               |
| -------------------- | --------------------------------------------------------------------------------------------------------------------- |
| directive name       | syntax lines, default, contexts, module, "since 1.x" (target-version mismatch marked), the prose, a link to nginx.org |
| variable use         | embedded: its docs. User-defined: the defining line(s) as a code block. Template placeholder: a note on envsubst      |
| size / time argument | the value in bytes or seconds (`1h30m` → 5400 s)                                                                      |
| enum value           | its description                                                                                                       |
| `location` modifier  | what it means and where it falls in matching order                                                                    |
| upstream / zone ref  | the definition as a code block                                                                                        |
| any directive (A16)  | **effective value** section: see below                                                                                |

### Effective values

nginx inherits most settings from the enclosing level unless the inner level sets them. Array-type
directives (`add_header`, `proxy_set_header`, `fastcgi_param`, ...) are replaced as a whole, so one
`add_header` in a `location` drops every `add_header` from `server`. This trips people up often, and
the hover makes it visible:

```text
client_max_body_size  (effective here: 50m)
  set in   server { } at conf.d/api.conf:12
  shadows  http { } at nginx.conf:31  (10m)
  default  1m
```

For an array-replace directive, hover on any of them in a `location` lists the full effective set
and the outer entries it discards. The `inherit` field in the directive database
([directive-db.md](directive-db.md)) drives this. An opt-in inlay hint shows the effective value of
selected directives at the end of a `location` header.

## Goto, references and rename

They read the symbol tables of the resolved configurations (`config::symbols`): variables,
upstreams, named locations, zones and `log_format` names, keyed as nginx scopes them (see
"Names used" under the catalogue). A file several roots reach, or one included in two places, is
looked up in each, and what they find is merged, each place once (A107).

- **Definition** of a name lists every place that defines it: two `set`s of one variable are two.
  On an `include` it lists the files the include brings in, in nginx's order. An embedded variable
  has none.
- **References** list the uses, and the definitions too when the editor asks for them.
- **Rename** edits the name only, so `${name}`, `@name` and `keys_zone=name:10m` keep their shape.
  `prepareRename` refuses an embedded variable and an envsubst placeholder with a message saying
  why, and a new name that the kind can't take (a variable of other than letters, digits and `_`,
  or one starting with a digit, which would read as a capture; `:` or `/` in an upstream or zone)
  is refused (D90).
- An upstream is used by a URL argument whose host has no port (`proxy_pass http://b/`,
  `fastcgi_pass b`): nginx rejects `http://b:8080` when `b` is an upstream, so that form is no use
  of it (D91).
- **Workspace symbols** are the virtual servers (named by `server_name`, else their first
  `listen`), upstreams and named locations of every root, matched by a case-insensitive
  substring of the query.

## Links and signature help

**Document links** open what a path names, when it names one file (D95):

- an `include` without a glob opens the file the include graph found for it, path mappings
  applied, so a missing file or a file no root reaches gets none;
- an absolute `Path` argument (in the directive database, every argument naming a file or
  directory on disk, A114) opens the file it names, through the path mappings of each root
  reaching the document, when that file exists. A relative one gets none: nginx resolves it
  against its compiled-in prefix (`ngx_conf_full_name(cycle, name, 0)`, `/usr/share/nginx` on
  Debian), not against the configuration's directory as it does for `include`. A value with a
  variable gets none, and so does a directory, which the editor can't open.

**Signature help** shows the syntax lines of the directive whose arguments the cursor is among,
one signature per line, as hover finds the directive. A line's parameters are its words after the
name, with `|` alternatives and a bracketed group spanning words (`[ = | ~ ]`) kept as one, and a
lone `...` repeating the word before it. The cursor's argument fills the parameter of the same
index, the repeating last one past the end; the active signature is the first line that takes that
many arguments. With more arguments than a line takes, no parameter of it is highlighted (D96).
It triggers on a space and answers `null` on a name, past a `;` or `{`, in a comment and in a Lua
body. An unterminated directive takes the next line's words as arguments, as nginx reads it.

## Diagnostics catalogue

Every diagnostic has a stable code (shown in the editor, used to disable it in settings and in
`# nginx-conf: allow(code)` comments, see "Suppression comments" below).

### Correctness (on by default)

| code                      | severity | condition                                                                      | quick fix                          |
| ------------------------- | -------- | ------------------------------------------------------------------------------ | ---------------------------------- |
| `syntax`                  | error    | see [syntax.md](syntax.md)                                                     | insert `;` / `}` when obvious      |
| `unknown-directive`       | error    | name not in the db for this context or any other                               | "did you mean" (edit distance ≤ 2) |
| `plus-only`               | warning  | NGINX Plus directive                                                           | -                                  |
| `wrong-context`           | error    | directive exists, but not here. Lists where it is allowed                      | -                                  |
| `block-shape`             | error    | a block directive with `;`, or a simple one with a block (A93)                 | -                                  |
| `arity`                   | error    | argument count outside the allowed range                                       | -                                  |
| `invalid-value`           | error    | bad flag, enum, size, time or number                                           | nearest valid enum value           |
| `duplicate`               | error    | a second non-repeatable directive at the same level                            | remove                             |
| `duplicate-location`      | error    | two `location` blocks with the same modifier and pattern                       | -                                  |
| `unknown-variable`        | error    | variable defined nowhere in the root's `ConfigTree`, but see (\*) and A106     | did you mean                       |
| `unknown-named-location`  | warning  | `@name` used but not defined in its `server`                                   | -                                  |
| `include-not-found`       | warning  | non-glob target missing, a directory, unreadable (A90); A106 checks then off   | -                                  |
| `include-cycle`           | error    | include forms a cycle                                                          | -                                  |
| `regex`                   | error    | the regex fails to parse (see note below)                                      | -                                  |
| `needs-quotes`            | error    | unquoted argument where nginx would split at `{` or `;` (a regex with `{2,3}`) | add quotes                         |
| `unreachable-location`    | warning  | a `location` nginx can never select. See below                                 | -                                  |
| `default-server-conflict` | error    | two `default_server` for the same address:port                                 | -                                  |
| `server-name-conflict`    | warning  | same `server_name` on the same address:port twice (nginx warns too)            | -                                  |
| `version`                 | warning  | directive newer than, or removed before, the target version                    | -                                  |
| `deprecated`              | warning  | deprecated directive                                                           | replace with successor             |
| `bom`                     | error    | UTF-8 byte order mark: nginx reads it into the first word (A39)                | remove BOM                         |
| `encoding`                | warning  | non-UTF-8 content                                                              | -                                  |
| `context-pragma`          | error    | a `# nginx-conf: context=...` pragma names no context (A94)                    | -                                  |

(\*) In a Docker template such a variable is an envsubst placeholder, see
[workspace-model.md](workspace-model.md#docker-templates-a67).

How the checks run (M4: `unknown-directive`, `plus-only`, `wrong-context`, `block-shape`, `arity`,
`duplicate`, `invalid-value`):

- **Once per place.** They read the root's `ConfigTree`, so a file included in two places is checked
  in both, and `duplicate` sees one level across the files included into it, as nginx does. A
  diagnostic found in only some places names the include sites it comes from ("when included from
  nginx.conf:6"), as related information too (D78). A site several includes deep is its whole chain
  ("nginx.conf:3 → a.conf:2"), so two copies of a file that one `include` brings into different
  places are told apart (A101). Paths in a site are relative to the directory holding every root
  checked, so the sites of two roots read apart (`a/nginx.conf:2`, `b/nginx.conf:2`). The places
  finding the same thing report it once; a name it suggests ("did you mean") and the fix that writes
  it stay only when every place suggests the same name (A120). A duplicate whose first copy is
  elsewhere in each root is reported once per first copy, each pointing at its own (D100). A file no
  root reaches is checked alone in its own context (pragma, template suffix or inference), its
  includes not followed; a directive allowed in any of the contexts it may be in is allowed (D81).
- **nginx's order, one per directive.** A directive gets at most one: unknown name, context,
  block shape, argument count, duplicate, value, the order of `ngx_conf_handler` and the slot
  handlers. So the diagnostic is the error `nginx -t` stops at (D76). Nothing inside the block of
  an unknown directive is checked.
- **Names.** `unknown-directive` suggests a known name at most two edits away, preferring one
  allowed here (D84). A directive whose modules the `modules` setting leaves out is unknown too;
  one only NGINX Plus has is `plus-only`. A directive removed before the target version is the
  `version` diagnostic's (M7), not unknown (D79).
- **Values** follow the slot handlers: `on`/`off` and enums in any case, sizes with `k`, `m` or
  `g`, times as numbers with falling units (`1h30m`, `500ms`, a last bare number), numbers as
  digits. The database doesn't tell a size from an offset or seconds from milliseconds, and a
  plain size from one that takes variables, so the checks accept what either takes (D77).
  Arguments of other kinds, and of directives that may be one of several entries, are not
  checked.
- **Names used** (M5: `unknown-variable`, `unknown-named-location`) come after a directive's one
  diagnostic, as nginx checks variables once the whole configuration is read. They read the root's
  symbol table (`config::symbols`): a variable is known if anything in the protocol's configuration
  defines it (`set`, `map`, `geo`, a named capture in any regex, `set_by_lua*`, ..., and any whole
  `$name` argument of a directive the database doesn't know or whose module is off, A109) or it is
  embedded in that protocol (http's `$host` is unknown in `stream`), whatever its case; `$1` to `$9` are
  captures, never unknown, one digit each (`$0` and `${1}` are variables, as nginx reads them). `$` in a regex, a table's key, a `location`, Lua or Perl code (D87) or a
  directive that compiles nothing (`server_name`, `error_log`) is text. A named location is looked
  up in the `server` holding the reference; one used at `http` level is looked up in whichever
  server a request reaches, so it isn't checked (D88). Neither is reported in a file no root
  reaches, nor anywhere in a root with an include that names no readable file or that no path
  mapping covers, since what is missing may define the name (A106). In a Docker template a variable
  nothing defines is a placeholder, not unknown. The message suggests a defined or embedded variable
  at most two edits away.
- Every rule is an oracle case (`tests/oracle/diagnostics.toml`, `tests/oracle/symbols.toml`),
  and a test runs the checks over every recorded case: an error nginx reports must be found at
  its line (an unknown variable, which nginx names without a line, by its name), and a
  configuration nginx accepts gets none. The vendored corpus gets no correctness error either,
  but for modules the database lacks.

Every front end shows the same diagnostics for a file: the library puts them together
(`config::diagnostics`) from the file's syntax, what the include graphs and the checks found in
it, its suppression comments and the settings, and the codes and their default severities are one
list (`code::Code`, A99). The server only turns them into protocol values. A client that can't
show related information gets what the related places add folded into the message: a syntax
error's hint, the first of two duplicates (`"gzip" directive is duplicate (the first is at
conf.d/a.conf:3)`). Include sites add nothing there, since the message names them already (A100).

Quick fixes are computed in the library with the diagnostic they mend (`config::check::Fix`, a
title and edits to the diagnostic's file), so the server only offers them as `quickfix` code
actions, those of the diagnostics the requested range touches, worked out again from the
document. Each is one edit the reader could make without thinking (D94):

- `syntax`: a `;` after a directive that the end of the file or a block's `}` cuts off, and the
  `}` of a block left open at the end of the file, on a line of its own indented as the block's
  directive: before the line the indentation says it belongs before, else at the end. Nothing for
  a `}` with nothing to close, or a stray `;` or `{`.
- `unknown-directive`, `unknown-variable`: the name the message suggests, the variable's name
  only, so `${name}` keeps its braces.
- `invalid-value`: for a flag or an enum, the value at most two edits away (case ignored, the
  first of equals), inside the quotes if the argument has them.
- `duplicate`: removes the second directive, its whole line when nothing else is on it.
- `bom`: removes the byte order mark.

PCRE note: nginx uses PCRE2, Rust's `regex` crate is a different dialect. Validation should accept
the PCRE features nginx configs use (lookaround, backreferences, possessive quantifiers, named
groups `(?<name>)` and `(?P<name>)`). A crate that parses PCRE-compatible syntax (`fancy-regex`'s
parser, or a small dedicated parser) is needed. When unsure, the check stays silent: a false
`regex` error is worse than a missed one.

`unreachable-location` (A69) reuses the request simulator's location selection, and reports only
what it can prove, at one nesting level:

- a regex location after an earlier regex location with the same modifier and pattern, or after a
  catch-all regex (one that matches every URI: `~ /`, `~ .`, `~ ^/`, `~* .*`);
- a prefix location without `^~` while that level has a catch-all regex, since the regex wins for
  every URI the prefix matches (`=` and `^~` locations are still reachable).

Proving that one PCRE pattern matches everything another does is impractical (backreferences and
lookaround make it undecidable), so anything beyond these cases stays silent, as for `regex`.

### Hints (on by default, low severity)

| code                     | condition                                                                                                                                                                                                                                                                                        |
| ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `unused-variable`        | `map`/`set` variable defined but never read                                                                                                                                                                                                                                                      |
| `unused-upstream`        | upstream never referenced                                                                                                                                                                                                                                                                        |
| `not-an-upstream`        | `proxy_pass http://name` where `name` is no upstream. Fine for hostnames, so it is a hint: "resolved by DNS at startup"                                                                                                                                                                          |
| `root-unmapped`          | absolute include (a path, or a glob matching nothing) no mapping, set or assumed, covers resolves to nothing: suggests `pathMappings`, once per root, information severity. Such includes get no `include-not-found` (A90). Says that `unknown-variable` is then off (A106, A121)                |
| `mapping-assumed`        | a path mapping was guessed from the root's layout for an absolute include no set mapping covers ([workspace-model.md](workspace-model.md#path-mappings), A121): names both sides, once per root, on the include it was guessed from, information severity                                        |
| `path-not-found`         | a path argument (`ssl_certificate`, `root`, `auth_basic_user_file`, ...) names a file that doesn't exist after path mappings. **Off unless `checkPaths` is set** (A34): repositories rarely hold certificates or web roots, while on a live server over Remote-SSH the check is worth turning on |
| `unused-suppression`     | an `allow(...)` comment suppressed nothing, for a code the server reports today (an `allow` of a later milestone's lint never counts as unused)                                                                                                                                                  |
| `context-pragma-ignored` | a `# nginx-conf: context=...` pragma in a root, or in a file included somewhere else than it says: the include sites win (A33, A94)                                                                                                                                                              |

### Suppression comments (A32)

A comment on its own line suppresses diagnostics by code:

```nginx
# nginx-conf: allow(if-in-location)
location /old {
  if ($arg_v = 1) { set $legacy 1; }
}
```

- Placed directly above a statement, it applies to that statement. If the statement is a block, it
  applies to everything inside the block as well. Other own-line comments may sit between the
  two; a blank line ends its reach (A95).
- Placed before the first directive of a file, it applies to the whole file.
- Above an `include` it applies to that `include` line only, not to the files it brings in, which
  have allow comments of their own (A95).
- Suppression comes before the settings: an `allow` for a code `diagnostics.disabled` turns off
  still counts as used.
- Several codes go in one list: `allow(unknown-directive, version)`.
- Syntax errors (`syntax`) can't be suppressed.
- An `allow` that suppressed nothing gets the `unused-suppression` hint, so stale suppressions are
  found.

All in-file control comments share the `# nginx-conf:` prefix (`allow(...)`, `context=...`,
`fmt off`, `fmt on`). A control line is `#`, any spaces or tabs, then `nginx-conf:` (D35), so
`#nginx-conf: allow(x)` counts too. The formatter treats every such line as a control line and
never reflows, joins or normalises it ([formatter.md](formatter.md)). The server recognises
exactly the same lines, by reusing the formatter's predicate (`fmt::comment::control` in the
library, crate-private until the server needs it), so a line the formatter keeps as a pragma is
never ignored as one.

### Pitfall lints (A8, later milestone)

Built on the same framework: a lint is a function over the `ConfigTree` that emits diagnostics with
a code, default severity and optional fix. Each one can be turned off and given a different
severity in settings. Planned first set, inspired by gixy:

- `alias-traversal`: `location /files { alias /data/; }` (missing trailing slash on the location)
- `inherit-dropped`: an inner occurrence of an array-replace directive (`add_header`,
  `proxy_set_header`, `fastcgi_param`, ... : every directive whose `inherit` is `ArrayReplace`)
  silently discards the outer ones. Not when `add_header_inherit`/`add_trailer_inherit` asks for
  `merge` (1.29.3). The effective-value machinery already computes this. gixy-ng covers only
  `add_header` (`add_header_redefinition`)
- `if-in-location`: `if` used with anything other than `return`/`rewrite ... last`
- `proxy-pass-uri-in-regex`: `proxy_pass` with a URI part inside a regex location (a config error in
  nginx too)
- `host-header-spoofing`: `$http_host` used where `$host` is safer
- `ssrf-proxy-pass-variable`: `proxy_pass` built from a request-controlled variable
- `resolver-missing`: variables in `proxy_pass` without a `resolver`
- `weak-ssl`: `ssl_protocols` including SSLv3/TLSv1/TLSv1.1

Adopted from gixy-ng (A68), with gixy-ng's check name in brackets:

- `ssl-stapling-without-resolver`: `ssl_stapling on` in effect for a server with `ssl` listens
  and no `resolver` in effect there (`ssl_stapling_without_resolver`)
- `version-disclosure`: `server_tokens on` or `build` in effect for a server, set explicitly or
  by default when the root's `http` never turns it off (`version_disclosure`)
- `unanchored-regex`: a regex `location` whose pattern has neither `^` at the start nor `$` at
  the end (`unanchored_regex`)
- `try-files-without-cache`: `try_files` with no `open_file_cache` (or `open_file_cache off`) in
  effect, so each request stats files (`try_files_is_evil_too`)
- `map-without-default`: a `map` or `geo` block with no `default` entry (`hash_without_default`)
- `return-bypasses-allow-deny`: `return` in the same block as `allow`/`deny`, which runs before
  the access phase and so ignores them (`return_bypasses_allow_deny`)

## Semantic tokens

Legend (standard types where they fit, custom ones declared in the legend):

| token type         | applied to                                                             | modifiers                                  |
| ------------------ | ---------------------------------------------------------------------- | ------------------------------------------ |
| `keyword`          | known directive names                                                  | `deprecated`                               |
| `namespace`        | block directives (`http`, `server`, `location`, ...)                   |                                            |
| `variable`         | `$var` and `${var}`, in words and quoted strings of both kinds         | `declaration`, `defaultLibrary` (embedded) |
| `string`           | quoted strings, excluding variable ranges                              |                                            |
| `number`           | numbers, sizes, times                                                  |                                            |
| `regexp`           | regex arguments                                                        |                                            |
| `operator`         | `location` modifiers, `if` operators (`=`, `!=`, `~`, `~*`, `-f`, ...) |                                            |
| `enumMember`       | flag and enum values                                                   |                                            |
| `function`         | upstream and named-location references                                 | `declaration` at definition                |
| `macro`            | envsubst placeholders in Docker templates (A67)                        |                                            |
| `comment`          | comments                                                               |                                            |
| `unknownDirective` | names not in the db or of a disabled module (custom type, error-like)  |                                            |

nginx expands variables in single-quoted strings too, since the quotes are gone before it compiles
a value (`log_format main '$remote_addr ...'`).

Until arguments are typed by the directive database, some types come from the token's shape and
position (D48): `number` for a word of digits, unit letters and at most one `.` (`80`, `10m`,
`1h30m`, not `127.0.0.1`), `enumMember` for `on` and `off`, `regexp` for a `location` pattern after
`~` or `~*`, the right side of a regex operator in `if`, and the first argument of `rewrite`. The
keys of table entries (`text/html` in `types`, `default` in `map`) are no directives and get no
token, except `include`, which tables allow; their values are classified like arguments. Every
token is cut at line breaks, since clients need not support tokens that span lines.

What a directive defines and uses comes from the same reading as the symbol tables
(`analysis::symbols`): `declaration` for a variable it defines (`set`, `map`, `geo`, ...),
`function` for an upstream or named-location name, `declaration` too where it is defined
(`upstream b`, `location @b`). A placeholder (`macro`) is a variable neither the database nor any
resolved configuration of the file defines, so it alone needs the file's roots. It is looked for in
every argument, `listen ${NGINX_PORT}` too, since envsubst rewrites the text before nginx reads it.

The TextMate grammar in the extension gives immediate colouring before the server starts. Semantic
tokens then refine it (known vs unknown names, variables inside strings, regexes). Lua bodies get
no semantic tokens; the grammar embeds the Lua grammar there.

## Refactorings (A70)

Code actions of kind `refactor`, plus file-rename handling. All of them produce one
`WorkspaceEdit`, so a single undo reverts them.

- **Extract to include file.** On a block directive, or on a selection of whole statements: move
  the statements into a new file and leave `include <path>;` in their place. The new file goes
  next to the current one, named after the block (`api.example.com.conf` for a `server` by its
  first `server_name`, `location-api.conf` for `location /api/`), with a numeric suffix when the
  name is taken. The `include` path is written the way nginx resolves it: relative to the root's
  prefix, or absolute when the current file's includes are absolute (mapped back through
  `pathMappings`). A code action can't ask for a name, so renaming the file afterwards is the way
  to choose one, and `willRenameFiles` keeps the `include` in step.
- **Inline include.** On a non-glob `include`: replace it with the included file's statements,
  re-indented to the include site. The file itself is kept, since other sites may include it.
  Glob includes are not offered.
- **`workspace/willRenameFiles`.** Registered for every file (includes are followed whatever the
  extension). When a file or directory reached by a non-glob `include` moves, the `include` lines
  naming it are rewritten, in every root that reaches it, keeping each one's style (relative to
  the prefix or absolute, mapped back through `pathMappings`). Globs are never rewritten. Files
  moved outside the editor aren't covered: the next scan just reports `include-not-found`.

## Custom requests and notifications (A16)

All under the `nginx/` prefix. The server announces each one in
`ServerCapabilities.experimental` (as rust-analyzer does), so a client can check support instead of
relying on matching versions.

| method                  | kind         | params → result                                                                                                                      |
| ----------------------- | ------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `nginx/syntaxTree`      | request      | `{ textDocument }` → indented CST dump as text. Debug aid                                                                            |
| `nginx/resolvedConfig`  | request      | `{ root }` → full text of the resolved config with `# --- from file:line ---` markers, plus a source map so the client can jump back |
| `nginx/simulateRequest` | request      | see below                                                                                                                            |
| `nginx/roots`           | request      | → roots, their include graphs, orphan files with inferred contexts                                                                   |
| `nginx/status`          | notification | server → client, per open document: its settings file and that file's health, its roots and context (see below)                      |
| `nginx/reloadWorkspace` | request      | no params → `null`, once every folder is scanned again and every file, settings files included, read again (A103)                    |

### `nginx/status`

The server can't know which document the editor shows, so it describes each open document in its
own notification, sent when the document opens and whenever what it says changes. The editor keeps
the last one per document and shows the active document's (D63).

```jsonc
{
  "uri": "file:///srv/site/conf/conf.d/site.conf",
  "settings": {
    "file": "file:///srv/site/.nginx-conf-lang.toml", // null when no settings file covers the document
    "health": "error", // "ok", "warning" (keys ignored) or "error"
    "message": ".nginx-conf-lang.toml has an error and is ignored: invalid type: string \"bom\", expected a sequence",
  },
  // The roots reaching the document, empty for an orphan.
  "roots": ["file:///srv/site/conf/nginx.conf"],
  "context": {
    // "root", "include", "pragma", "template", "inferred", "unknown" or "foreign" (A125)
    "source": "include",
    // The contexts of its top level; empty when unknown, or for a file of table entries
    "contexts": ["http"],
    // "table": "map", only for a file included in a table block
  },
}
```

`message` is there only when `health` isn't `ok`. An orphan shows `roots: []` and `source:
"inferred"`, from which the editor can say "no root, context inferred: server" (A91).

### Request simulator

Given a request, report which `server` and which `location` nginx picks, and why.

```jsonc
// params
{ "root": "file:///.../nginx.conf", "scheme": "https", "host": "api.example.com",
  "port": 443, "address": "0.0.0.0", "uri": "/v1/users/42?x=1", "method": "GET" }

// result
{
  "server":   { "location": { "uri": "...", "range": { ... } }, "reason": "server_name exact match" },
  "location": { "location": { ... }, "reason": "regex ~ ^/v1/users/(\\d+)$ matched; longest prefix /v1/ had no ^~" },
  "captures": { "1": "42" },
  "trace":    [ "listen 443 ssl matched: 3 servers", "...", "..." ]
}
```

Algorithm, mirroring nginx:

1. **Server selection.** Keep servers whose `listen` matches address and port (a server without
   `listen` listens on `*:80`, or `*:8000` when not run as root; the simulator assumes 80). Among
   them, match `Host` against `server_name` in nginx's order: exact name, longest wildcard starting
   with `*.`, longest wildcard ending with `.*`, first matching regex in config order. Fall back to
   the `default_server` for that listen socket, else the first server for it.
2. **URI normalisation.** Decode `%XX`, resolve `.` and `..`, merge slashes when `merge_slashes` is
   on (default), and drop the query string for matching.
3. **Location selection.** Exact `=` match wins immediately. Otherwise remember the longest prefix
   match; if it has `^~`, it wins. Otherwise test regex locations in config order, with regex
   locations nested inside the longest prefix match checked first. The first regex match wins;
   with none, the remembered prefix wins. Then repeat inside the chosen location for nested
   locations.
4. **Report** captures (numbered and named) and the directives in the chosen location that could
   send the request elsewhere: `try_files`, `rewrite`, `return`, `error_page`, `if`. Version 1 lists
   them without evaluating them. Version 2 follows `rewrite ... last` and `try_files` fallbacks to
   named locations. Filesystem checks are impossible, so those are always shown as branches.

The same logic is available on the command line (`nginx-conf simulate`, see [cli.md](cli.md)). Every step
gets table-driven tests whose expected results were confirmed against a real nginx.

## Settings (D11)

One JSON object. The server accepts it in `initializationOptions` and also pulls it with
`workspace/configuration` (section `nginx-conf-lang`) after `initialized` and on
`workspace/didChangeConfiguration`. Editors that only support one of the two mechanisms still work.
A client without `workspace/configuration` may push the object in `didChangeConfiguration`, under
`nginx-conf-lang` or bare. The editor's object is laid over `initializationOptions` with the merge
rules below. A key whose value is wrong (a number out of range, a misspelt severity) is logged
and dropped, and the rest of the object is used (A102). A value that isn't an object at all is
logged and ignored, keeping the settings in effect (D46).

| key                          | type     | default                  | meaning                                                      |
| ---------------------------- | -------- | ------------------------ | ------------------------------------------------------------ |
| `roots`                      | string[] | `[]` (discover)          | root config files ([workspace-model.md](workspace-model.md)) |
| `pathMappings`               | object   | `{}`                     | deployed prefix → workspace path                             |
| `version`                    | string   | newest stable known      | target nginx version                                         |
| `modules`                    | string[] | all bundled              | third-party modules to enable (`lua`, `headers-more`, ...)   |
| `extraDirectives`            | string[] | `[]`                     | user TOML module definitions                                 |
| `diagnostics.disabled`       | string[] | `[]`                     | diagnostic codes to turn off                                 |
| `diagnostics.severity`       | object   | `{}`                     | code → `error`/`warning`/`info`/`hint`                       |
| `diagnostics.workspace`      | bool     | `true`                   | report for every reachable file, not just open ones          |
| `inlayHints.closingBrace`    | bool     | `true`                   |                                                              |
| `inlayHints.effectiveValues` | bool     | `false`                  |                                                              |
| `lints.enable`               | bool     | `false` until lints ship |                                                              |
| `checkPaths`                 | bool     | `false`                  | warn when files named by path arguments don't exist (A34)    |
| `format.indentStyle`         | string   | `"space"`                | `space` or `tab` (A76)                                       |
| `format.indentWidth`         | number   | `4`                      | spaces per level, or the columns a tab counts as             |
| `format.lineWidth`           | number   | `100`                    | the width directives wrap and comments reflow to             |

The `format.*` keys are the formatter's only options (A76, [formatter.md](formatter.md)).
`textDocument/formatting` ignores the editor's `FormattingOptions` (`tabSize`, `insertSpaces`), so
the output depends on these settings alone. `format.indentWidth` accepts 1 to 8 and
`format.lineWidth` 40 to 320, as whole numbers, written `4` or `4.0` like the schema's `integer`
allows (D62). In the settings file a number out of range is an error on the number;
in the editor's object that one key is logged and dropped (A102).

### Project settings file (A38)

Facts about a configuration (its roots, where it is deployed, which nginx it targets, which
diagnostics the team has agreed to ignore) belong in the repository, not in each developer's
editor. The server and the CLI therefore also read a project settings file,
`.nginx-conf-lang.toml` (A132):

```toml
#:schema https://raw.githubusercontent.com/tadams42/nginx-conf-lang/main/nginx-conf-lang.toml.schema.json
roots = ["deploy/nginx/nginx.conf"]
version = "1.26"
modules = ["lua", "headers-more"]

[path-mappings]
"/etc/nginx" = "deploy/nginx"

[diagnostics]
# the legacy vhosts use `if` on purpose
disabled = ["if-in-location"]
```

**Name.** Named after the project (`nginx-conf-lang`), not the executable, so the file doesn't
read as an nginx configuration written in TOML, and hidden with a dot as editor and tool
settings files usually are (A132). It is the only name, and TOML the only format: one name
leaves nothing to decide when a directory holds several. The names v0.2.0 also read
(`nginx-conf-lang.toml`, `.nginx-conf-lang.json`, `nginx-conf-lang.json`) are not settings files
any more: not looked for and not warned about, a clean split a day after that release. The CLI
stays silent about the warnings of the file it uses (D101).

**Where it is found.** Every settings file in a workspace folder is read, and each one's directory
is a **scope** of its own (A133). A document's settings come from the nearest
`.nginx-conf-lang.toml` above it, up to the top of the innermost workspace folder holding it, and
from the file at that top, whether or not it exists, when there is none nearer. The nearest file
wins, and files further up add nothing to it (A135): merging, as `.editorconfig` does, would save
repeating `format` and `diagnostics`, but needs merge rules for every key (merging `roots` means
nothing) and a marker to stop it. An `extend = "../.nginx-conf-lang.toml"` key can come later if the
repetition hurts. The folders' files are looked for with the scan for roots (`.gitignore` respected,
`.git`, `node_modules` and `target` skipped), once, and again after one appears or goes, or at every
refresh for an editor that can't watch files (D116). For files opened outside any workspace folder
(`/etc/nginx` over Remote-SSH), the nearest settings file walking up from the file's directory to
the filesystem root, so `/etc/nginx/.nginx-conf-lang.toml` works (D64). The walk stops at the first
directory holding the file. A file that isn't open, outside the folders, uses the nearest file a
walk up from an open document found (D83).

A scope owns its subtree ([workspace-model.md](workspace-model.md#roots), A136): its `roots`, or
its own scan for `nginx.conf` with its `pathMappings`, decide where the roots in it are. So a
repository backing up several servers' configurations side by side gives each server's directory
its own settings file, with that server's `/etc/nginx` mapping, and configurations for different
nginx versions in separate directories get a `version` each. A `roots` entry naming a file inside
a nested scope gets a warning on the entry, and `health: "warning"`, and is ignored, so a root
never has two sets of mappings (D115). A file with an error still bounds its scope, whose settings
are then the editor's alone, as for a folder whose file has an error (D111).

A root may include a file in another scope, such as shared snippets at the top of the repository.
The settings about the nginx the root is started with, `version`, `modules`, `pathMappings` and
`extraDirectives`, come from the root's scope, and so does `checkPaths`, since the checks run once
per root (D112); a file two roots reach is checked once per root. The settings about the file,
`format` and `diagnostics`, come from the file's own scope, so a file formats as `nginx-conf fmt`
formats it and its diagnostics don't change with who includes it (A137).

**Format.** TOML, which allows comments, since people want to note why a diagnostic is
disabled. `--config PATH` reads any path as TOML, whatever its name, as the explicit path is the
user's choice; a JSON file fails to parse, as any broken file does (D109).

TOML spells the keys in kebab-case (`check-paths`, `format.indent-style`), as TOML files usually
do (A130). TOML has no `null`: a key is set or left out. The keys of `path-mappings` and
`diagnostics.severity` are data (paths, diagnostic codes) and are never renamed. The document is
parsed into a tree that keeps every key's and value's position, each setting's key is renamed in
place to the camelCase the editor's settings use, and the settings are read from that tree with
the editor's deserializer, so errors land on the offending token (D62).

A file holding no value (empty, or only comments) sets nothing. Relative paths (`roots`,
`pathMappings` values, `extraDirectives`) resolve against the directory holding the file.

**Which keys.** The project keys: `roots`, `pathMappings`, `version`, `modules`,
`extraDirectives`, `checkPaths`, `diagnostics.disabled`, `diagnostics.severity`, `lints.*` and
`format.*` (the editor's spelling). Editor presentation keys (`inlayHints.*`,
`diagnostics.workspace`) are editor-only. In the file they produce a warning and are ignored. A
setting spelled in the editor's camelCase (`indentStyle`), as when it is pasted from the editor's
settings, gets a warning naming the kebab-case spelling and is ignored; any other unknown key is
ignored silently (D103, D110).

**Precedence.** Built-in defaults, then the settings file, then editor settings, with later
sources winning per key. The editor's `roots` and `pathMappings` are relative to the workspace
folder, so they apply to the folder's own scope only, not to the scopes of settings files nested
in it, whose mappings they would otherwise override; the other editor settings apply in every
scope (A138). Editor settings only win where the user actually set them. The
`format.*` keys are the exception (A77): for them the settings file wins over editor settings, so
formatting in the editor matches `nginx-conf fmt` in CI whenever the project sets them. VS Code
returns declared defaults for unset keys, so the extension declares every project key with a
`null` default, and the server treats `null` as "not set". Objects (`pathMappings`,
`diagnostics.severity`) merge per entry. Lists replace as a whole.

**Reloading.** The server watches the files through `workspace/didChangeWatchedFiles`, registered
dynamically, and re-reads them on change. With relative patterns it watches
`**/.nginx-conf-lang.toml` in each workspace folder, nested files included, and
`.nginx-conf-lang.toml` in each directory a walk up looked in. Without
them it watches the same name under `**/`, which editors apply inside the
workspace folders only, so a file outside them is read again only when a document opens or closes
(D64). A client that can't register watchers at run time gets none, and every file is read again
only when a document opens or closes. A file that fails to parse or validate gets an error on itself, at the offending token, and
`health: "error"` in `nginx/status`, and the server carries on as if the file didn't exist. An
editor-only or misspelled key gets a warning on itself and `health: "warning"`, and the rest of the
file applies. The status notification also names the settings file in effect, so "why is this
diagnostic off?" has a visible answer.

**Schema.** The Rust settings struct derives a JSON Schema (`schemars`, draft 7) of the file,
`nginx-conf-lang.toml.schema.json`, with the keys in kebab-case and without `null`. It is the only
schema: none is generated for the editor's camelCase settings any more (A134). It is committed at
the repository root and attached to releases. The extension contributes it through
`tomlValidation` for the Even Better TOML extension (D104), and its tests check the settings it
declares against it, converting the keys to camelCase. A TOML file can also name its schema itself
with a `#:schema` comment, which TOML editors read. A test fails when the committed file is out of
date (`UPDATE_EXPECT=1` rewrites it).

The schema leaves out the editor-only keys and rejects unknown keys (A72), so a typo such as
`diagnostic` is flagged while it is typed. It allows `$schema`. The server itself still ignores
unknown keys, so an older server accepts a newer file.

## Command line

Editors start the server as `nginx-conf lsp`. The same analysis is available without an editor
through `nginx-conf check` and `nginx-conf simulate`. See [cli.md](cli.md).

## Logging and diagnostics of the server itself

- Logs go to stderr (the editor shows them in an output channel), level set by `NGINX_CONF_LOG`
  (`tracing` with an env filter).
- `nginx-conf --version` prints the version and the git commit on its first line, and the nginx
  version range of the embedded database on a second, `nginx 0.1.0 to 1.31.11` (A97). `--verbose`
  adds the licence notices ([cli.md](cli.md), "Licence notice").
