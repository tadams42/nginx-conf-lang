# nginx oracle cases

Facts about nginx's behaviour (lexical rules, where a directive is allowed, ...) are checked
against a real `nginx -t` instead of a reading of its C source. The design is in
`docs/design/implementation-plan.md` under "Verification".

- `cargo xtask oracle [FILE]...` runs the cases in Docker and writes each result into the case's
  `[case.recorded]` table. Without arguments it runs every `tests/oracle/*.toml`. It exits with 1
  if a result disagrees with a case's `expect`.
- `cargo nextests` (no Docker) reads the recordings in `crates/nginx-conf-lang/tests/oracle.rs`.
  It fails when a case has no recording, when the recording is stale (the case's snippet, context
  or nginx version changed since), or when the recording disagrees with `expect` or `message`.
  The same test runs every snippet through the lexer. It fails if the lexer's tokens or errors
  differ from the case's `lex` and `lex_errors`, or if the lexer reports an error for a snippet
  nginx accepts.
- It also runs every snippet through the parser. It fails if the parser reports an error for a
  snippet nginx accepts, or none for one nginx rejects with a syntax error (`unexpected ...`,
  `too long ...`, a Lua block error). It skips the few errors the lexer deliberately doesn't
  emulate, listed in `NOT_EMULATED` in `crates/nginx-conf-lang/tests/oracle.rs`. In
  `parser.toml`, one of the parser's messages must equal the case's `message`.
- And it runs every case through the correctness checks (`unknown-directive`, `wrong-context`,
  `block-shape`, `arity`, `duplicate`, `invalid-value`, `unknown-variable`), as the root of a
  workspace of its own with the case's `files`. An error nginx reports with one of those must be
  found at the line nginx names, with nothing before it in that file (an unknown variable, which
  nginx names without a line, by its name), and a case nginx accepts must get no correctness
  error. `LENIENT` in the test lists the cases where the checks knowingly accept what nginx
  rejects. `diagnostics.toml` holds the cases written for the checks, `symbols.toml` those about
  variables and the names directives define and use.

Re-running the oracle is a deliberate act: after adding or changing cases, or bumping the nginx
version. Review the diff of the recorded results like code.

## Format

```toml
# Default nginx version for every case in this file (Docker image `nginx:<version>-alpine`).
# `openresty = "<version>"` instead uses `openresty/openresty:<version>-alpine`.
nginx = "1.30"

[[case]]
name = "hash inside a word is not a comment"
context = "http"
snippet = 'add_header X-A foo#bar;'
expect = "ok"                # "ok" or "error": what nginx -t should say
# message = 'unexpected "b"' # optional: a substring of one recorded message
# openresty = "1.31.9.1"     # optional: overrides the file's default, e.g. for Lua cases
# The lexer's tokens for the snippet. Required in `lexical*.toml`, optional elsewhere.
lex = ['Word add_header', 'Word X-A', 'Word foo#bar', ';']
# lex_errors = ['unexpected "b"'] # optional: the lexer's error messages, default none
# files = { "conf.d/a.conf" = "root /a;\n" } # optional: more files, next to the config

# Written by `cargo xtask oracle`, don't edit:
[case.recorded]
input = "aea1e485d3570ecd"   # fingerprint of image, context and snippet
version = "nginx/1.30.9"     # `nginx -v` of the image that produced the result
status = "ok"
messages = []                # nginx's messages, paths replaced with snippet line numbers
```

`lex` lists the tokens without whitespace and newlines. `{`, `}` and `;` stand for themselves.
Every other token is its kind and its text, such as `Comment # note`, `QuotedString "a"`,
`RawBody ...` or `ErrorToken b`, and `Bom` for a byte order mark. A text longer than 60 bytes is
shortened to its first 20 bytes and its length: `Word aaaaaaaaaaaaaaaaaaaa... (4096 bytes)`. These
fields are claims about the lexer, not about nginx, so changing them doesn't make a recording
stale.

`context` puts the snippet where it needs to be. The snippet always sits on lines of its own, after
a one-line prefix:

| context         | prefix                                                                                                                           |
| --------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| `main`          | `events {}`                                                                                                                      |
| `events`        | `events {`                                                                                                                       |
| `http`          | `events {} http {`                                                                                                               |
| `server`        | `events {} http { server {`                                                                                                      |
| `location`      | `events {} http { server { location / {`                                                                                         |
| `if`            | `events {} http { server { location / { if ($uri) {`                                                                             |
| `if-in-server`  | `events {} http { server { if ($uri) {`                                                                                          |
| `limit-except`  | `events {} http { server { location / { limit_except GET {`                                                                      |
| `upstream`      | `events {} http { upstream oracle { server 127.0.0.1:9;`                                                                         |
| `stream`        | `events {} stream {`                                                                                                             |
| `stream-server` | `events {} stream { server { listen 127.0.0.1:9;`                                                                                |
| `mail`          | `events {} mail {`                                                                                                               |
| `js-main`       | `load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {}`                              |
| `js-http`       | `load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {} http {`                       |
| `js-stream`     | `load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {} stream {`                     |
| `acme-issuer`   | `load_module modules/ngx_http_acme_module.so; events {} http { resolver 127.0.0.1; acme_issuer oracle { uri https://127.0.0.1/;` |
| `mail-server`   | `events {} mail { server { listen 127.0.0.1:9; protocol smtp; auth_http 127.0.0.1:9;`                                            |

A case with `files` gets a directory of its own: the config is `nginx.conf` in it, and each file
is written at its path relative to it, so the directory is the prefix relative `include` paths
resolve against. Messages name that directory `<prefix>` (`open() "<prefix>/b.conf" failed ... in
<prefix>/conf.d/a.conf:1`). The files are part of the fingerprint, so changing one makes the
recording stale.

A message about a line outside the snippet says "in the wrapper before/after the snippet". That is
common for errors that only show up at the next token, such as an unterminated directive running
into the wrapper's closing `}`.
