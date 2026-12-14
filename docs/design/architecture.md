# Architecture

## Crates

One library and one executable (A31), plus a build tool:

| crate             | kind | depends on        | contents                                                                       |
| ----------------- | ---- | ----------------- | ------------------------------------------------------------------------------ |
| `nginx-conf-lang` | lib  | -                 | syntax, directive db, workspace model, analysis, formatter                     |
| `nginx-conf`      | bin  | `nginx-conf-lang` | the `nginx-conf` command: `lsp`, `fmt`, `check`, `simulate` ([cli.md](cli.md)) |
| `xtask`           | bin  | -                 | runs the nginx oracle, regenerates the directive data (never a dependency)     |

The executable is a thin layer. Everything a second front end could want (a WASM playground, a
different CLI) is in the library. The binary holds argument parsing, terminal output, and the LSP
glue. A file's diagnostics, for one, are put together in the library (`config::checked` checks
every root, `config::diagnostics` adds the file's own): `check` and the server show the same
ones, and the server only maps them to `lsp-types`.

`xtask` follows the repository rules in `CLAUDE.md`: `publish.workspace = true`,
`[lints] workspace = true`, and an entry in the `self-clean` alias. A `cargo xtask` alias
(`run --package xtask --`) goes into `.cargo/config.toml`. It is the only crate allowed network
access, Docker and heavy dependencies (git, XML parsing), so those never reach the shipped binary.
Its first task is `cargo xtask oracle` (see "Verification" in
[implementation-plan.md](implementation-plan.md) and `tests/oracle/README.md`).

The library is one crate with modules (A17). Splitting it into `-syntax`, `-db`, `-fmt` crates
would enforce layering at compile time, but at this size a module boundary plus review is enough.
Revisit if incremental compile times of the library start to hurt the LSP edit-build loop.

## Library modules

```text
crates/nginx-conf-lang/src/
  syntax/        lexer, parser, SyntaxKind, rowan tree, typed AST wrappers     (syntax.md)
  db/            directive and variable model, embedded data, overlays, versions (directive-db.md)
  workspace/     virtual file system, roots, path mappings, include graph       (workspace-model.md)
  analysis/      what one file tells: contexts, argument words, cursor, suppression comments,
                 the names a directive defines and uses, the parameters of syntax lines,
                 what completion wants among arguments
  config/        what a root's whole configuration tells: ConfigTree, symbol tables, checks,
                 diagnostics, later effective values, simulator
  fmt/           formatter                                                      (formatter.md)
  settings       the settings object and how its sources merge           (language-server.md)
  code           the diagnostic codes and their default severities  (language-server.md)
  text           line index, UTF-8/UTF-16 offset conversion
```

`settings` is in the library because the server and the CLI read the same keys (the CLI from
the project settings file, A38).

Layering, enforced by review: `syntax` depends on nothing. `db` depends on nothing. `fmt` depends
on `syntax` and `text` only. It must not need `db`: the formatter has to give the same output
whether or not a directive is known. (The one place it is tempting is detecting commented-out
directives in comments; that uses a syntactic test instead, see [formatter.md](formatter.md).)
`code` depends on `settings` only (for the severities). `analysis` sits on `syntax` and `db`,
`workspace` on `analysis` (it reads include arguments and infers contexts) and `code`, and
`config` on `workspace` (A98, D86). Nothing below `config` depends on it, so the dependencies run
one way: a file's analysis never needs the include graph, and the include graph never needs the
resolved configuration.

### Why analysis lives in the library (D3)

Only the language server uses `analysis` today. It still goes into the library because a second
consumer is likely: a CI-oriented `check` mode, a future linter binary, or tests that should not
have to start an LSP session. The LSP-specific part (mapping to `lsp-types`, request routing,
capabilities) stays in the binary, under `src/lsp/`.

Feature handlers (completion, hover, ...) live there too and build `lsp-types` values
directly. rust-analyzer has an extra LSP-agnostic `ide` layer because it serves many front ends.
This project has one, so that layer would be conversion code with nothing to show for it.

What a handler knows about nginx rather than about the protocol still goes into `analysis` (A81):
which directives and variables the target version and the enabled modules offer
(`analysis::availability`, the one place that decides whether a module is on), what argument words
are (`analysis::args`: operators, numbers, variable references), and what a position points at
(`analysis::cursor`). A handler only picks from those and builds `lsp-types` values, so `check` and
later features reuse the rules. The binary uses `rowan` types only through the re-exports in
`syntax`.

## Data flow

```text
 text ──lexer──▶ tokens ──parser──▶ green tree (rowan, lossless)
                                         │
                       ┌─────────────────┴───────────────────┐
                       ▼                                     ▼
                  fmt::format                       workspace::IncludeGraph
                       │                         (roots, include sites, globs)
                       ▼                                     ▼
                 formatted text                    config::ConfigTree per root
                                       (directives with their resolved context and source spans)
                                                             │
                                                             ▼
                                   symbol tables, diagnostics, effective values, simulator
```

A `ConfigTree` is the logical configuration of one root with every `include` expanded. The same
file can appear in it more than once, once per include site, and each appearance has its own
context. See [workspace-model.md](workspace-model.md).

## No incremental computation framework (D2)

nginx configurations are small. A large real-world setup is a few thousand lines across tens of
files. Reparsing an edited file from scratch and rebuilding the `ConfigTree` of the roots that
include it should take well under a millisecond per thousand lines. `salsa` would add a lot of
conceptual weight for no measurable gain.

The plan:

1. On every change, reparse the changed file fully.
2. Rebuild the include graph edges leaving that file.
3. Rebuild the `ConfigTree` for each root that reaches the file.
4. Recompute diagnostics for files in those roots (debounced, see below).

`cargo bench -p nginx-conf-lang --bench workspace` (M4) times steps 2 to 4 over a synthetic
22,769-line workspace of 42 files (16k directives): about 12 ms in all, 0.5 ms per thousand lines
(2.5 ms include graph, 3.3 ms `ConfigTree`, 5.8 ms checks), plus 0.2 ms to reparse the edited
file. The server does all of it after every edit's debounce, for every root. If step 3 or 4
becomes visible in latency, cache per-file analysis results keyed by (file version, context)
before reaching for a framework.

## Threading (lsp-server)

`lsp-server` gives a synchronous message loop over stdio with a crossbeam channel. The model:

- The main loop owns the mutable state: open documents, VFS, include graph, settings.
- Requests that only read (hover, completion, goto, ...) run on the main thread against the
  current state. They take microseconds to low milliseconds, so the complexity of a worker pool
  and snapshots (rust-analyzer's approach) is not justified at the start.
- Diagnostics are computed after edits settle: a 150 ms debounce timer per file that each edit to
  that file restarts, then one pass, then `publishDiagnostics` if the file's diagnostics changed.
  Typing in one file doesn't hold back another's. Opening a file or changing the settings computes
  them at once.
- `$/cancelRequest` is accepted and answered with `RequestCancelled` if the request has not
  started. Since requests finish quickly, nothing cancels mid-flight.
- If profiling later shows a slow request (likely candidates: workspace symbols over many roots,
  the request simulator), move read-only requests onto a small thread pool fed with an `Arc`
  snapshot of the state. Keeping state immutable after each update (rebuild instead of mutate in
  place) makes that move cheap later.

## Error handling

- Library code returns `Result` with `thiserror` error enums per module.
- The binary uses `anyhow` (or plain boxed errors) at the top level.
- The language server must never exit because of a bad file. Every handler runs under
  `std::panic::catch_unwind`. A panic is logged and answered with an `InternalError` response, so
  a parser bug costs one request, not the session.

## Testing strategy

- **Parser.** Inline `expect-test` snapshots of the CST debug dump for each grammar case. Every
  error recovery path gets a test. (`expect-test` over `insta`: the snapshot sits next to its
  input, and updating needs no extra tool, just `UPDATE_EXPECT=1`.)
- **Round trip.** For every input, the text of the tree equals the input, byte for byte, in the
  lexer's tokens, with every node where the tree shape allows it. This is checked over every input
  of up to four pieces of an alphabet of special characters, as a property test (`proptest`), and
  with `cargo-fuzz` against the lexer and parser (`fuzz/`, run on demand, not in CI).
- **Formatter.** Input/output file pairs under `tests/fmt/`, named by the rule they check, plus
  three invariants checked on every pair and on the corpus: idempotence, token-stream equivalence,
  and no line over the line width (100 columns by default) unless nothing on it can be broken (a comment, a block header, a
  multi-line token, a raw body, or at most a name and one argument). The same invariants run as a
  property test over generated configurations and formatter options, and as a `cargo-fuzz` target (`fmt`).
- **Corpus.** Real configurations with permissive licences, vendored in `tests/corpus/` with their
  licence files: nginx's own default configs (`conf/`), the default configs of Debian and Ubuntu
  (A47: not Alpine's or Fedora's, whose licences are unclear), the configs in nginx's
  `nginx-tests` repository (BSD-2-Clause), the h5bp `server-configs-nginx` project (MIT) and the
  config sections of lua-nginx-module's tests (BSD-2-Clause), which exercise raw blocks. Every
  corpus file must parse without errors, format idempotently and pass equivalence.
- **LSP features.** Fixture tests in the style of rust-analyzer: a multi-file fixture in one
  string, with a `$0` cursor marker, checked against expected output with `expect-test` or
  `insta`. Example:

  ```text
  //- /nginx.conf
  http { include conf.d/*.conf; upstream backend { server 127.0.0.1:8080; } }
  //- /conf.d/site.conf
  server { location / { proxy_pass http://back$0end; } }
  ```

- **LSP protocol.** A few end-to-end tests that drive the binary over stdio
  (`initialize`, `didOpen`, `formatting`, `shutdown`) to cover the main loop and capability
  negotiation.

## Dependencies (initial picks)

| purpose                | crate                                  | note                                                                 |
| ---------------------- | -------------------------------------- | -------------------------------------------------------------------- |
| lossless tree          | `rowan`                                | D1                                                                   |
| LSP transport, types   | `lsp-server`, `lsp-types`              | A13                                                                  |
| line/column mapping    | `line-index`                           | from rust-analyzer, handles UTF-16                                   |
| display width          | `unicode-width`                        | the 100-column limit counts display width                            |
| data (de)serialisation | `serde`, `serde_json`, `toml`          |                                                                      |
| glob for `include`     | `glob` or `globset`                    | must match nginx's `glob(3)` semantics                               |
| file discovery in CLI  | `ignore`                               | respects `.gitignore`                                                |
| diff in `fmt --diff`   | `similar`                              | unified diff, colored by hand                                        |
| atomic writes in CLI   | `tempfile`                             | write to a temporary file in the same directory, then rename         |
| fuzzy matching         | `strsim`                               | "did you mean" suggestions                                           |
| regex validation       | `regex-syntax` or `fancy-regex` parser | PCRE is not Rust regex. See [language-server.md](language-server.md) |
| tests                  | `expect-test`, `proptest`              | dev-dependencies                                                     |

Check each crate's maintenance status when adding it. These are first candidates, not commitments.
