# Implementation plan

How the [roadmap](roadmap.md) gets built: in which sessions, in what order, how each one is
checked, and the opening prompt for each. The roadmap says _what_. This document says _how_.

## Ground rules

- **One fresh session per row in the session table.** A session starts from the design docs, not
  from an earlier session's memory. It ends with a commit and an updated status table. Long
  sessions get summarised and lose detail. Short ones start small and stay focused.
- **The human coordinates.** Milestone boundaries are where priorities get checked, the result gets
  tried on real configs, and the next session gets started. No long-running orchestrator.
- **Few subagents.** Tightly coupled code (lexer + parser, formatter rules) is written in the main
  session. Subagents are for independent research that returns a conclusion (reading nginx C
  sources, mapping the nginx.org XML), and for reviews that shouldn't be anchored on the
  implementer's reasoning.
- **Parallel sessions only along the dependency graph** below, each in its own git worktree.
- **Commit on `main`** (personal Rust repository, see the global git policy), in small commits. Run
  `cargo +nightly fmt`, `cargo clp` and `cargo nextests` plus `cargo tests --doc` before each one.
- **The docs follow the code.** When implementation shows a design doc is wrong or incomplete, the
  same commit fixes the doc and, for a real decision, adds a row to the decision log in
  [README.md](README.md). A decision that changes formatter output or user-facing behaviour goes to
  the user first.
- **Never read generated data into context.** `nginx.json` will be megabytes. Query it with `jq` or
  tests.

## Dependency graph

```text
S1 foundation ──▶ S2 lexer ──▶ S3 parser ──▶ S6 fmt layout ──▶ S7 fmt comments ──┐
       │                           │                                              │
       │                           └──────────────────────────────┐               │
       └──▶ S4 db scrape ──▶ S5 db overlays ──────────────────────┴──▶ S8 server skeleton
                                                                                  │
                                    X1 extension (own repo) ◀──── S9 release ◀────┘
                                                                                  │
                                                                     dogfooding checkpoint
                                                                                  │
          M4:  S19 settings file ─▶ S18 formatter options ─▶ X2 extension settings
                      │
                      └──▶ S10 workspace ─▶ S11 ConfigTree ─▶ S12 ─▶ S13 ─▶ S21 ─▶ S22 ─▶ S14 ─▶ S16
                                                │
                                                └──▶ S15     S17 (needs only S5)
               S20 --version extras (needs nothing, any time)
                         (X2.. extension sessions run alongside, as server features land)
```

M4 runs in this order: S19, S18, S10, S11, with S20 slotted in anywhere (A80). The formatter
options come first because they are what daily use misses most, and they need only the project
settings file, not the include graph. S18 and S10 both depend on S19 alone and could run in
parallel worktrees, but both touch the server's settings handling, so running them one after the
other is simpler.

S4 and S5 (directive database) don't need the parser and can run alongside S2 to S7. The
extension repository can start once S9 has published a release, and once this repository is public
(A74): X1 downloads the release assets, and editors fetch the `$schema` URL, without a token.

## Verification

Checking is mostly automated, and the checks are built **before** the code they check.

### The nginx oracle (built in S1)

The design rules out running `nginx -t` from the editor (A11), but it is the best test oracle there
is. Every lexer rule, every "directive allowed here" fact and every request-simulator decision is
checked against a real nginx instead of a reading of its C code.

- `cargo xtask oracle` takes oracle cases, wraps each snippet in a minimal config for its context
  (`main`, `http`, `server`, `location`, `stream`, ...), runs `nginx -t` in a Docker container
  (`nginx:<version>-alpine`, `openresty/openresty:<version>-alpine` for Lua cases, one container
  per image for all cases), and records exit status and the error messages.
- Cases and their recorded results live in `tests/oracle/*.toml`, committed. The oracle writes
  each result into the case's `[case.recorded]` table, next to the author's `expect`, so a design
  claim nginx disagrees with fails a test instead of being overwritten. The full format, the
  contexts and the wrapper are in `tests/oracle/README.md`:

  ```toml
  nginx = "1.30"  # default for the file, image nginx:1.30-alpine

  [[case]]
  name = "hash inside word is not a comment"
  context = "http"
  snippet = 'add_header X-A foo#bar;'
  expect = "ok"

  [case.recorded]  # written by `cargo xtask oracle`
  input = "aea1e485d3570ecd"
  version = "nginx/1.30.9"
  status = "ok"
  messages = []
  ```

- Normal test runs (`cargo nextests`, CI) read the recorded results and need no Docker. They
  fail when a recording is missing, stale (the case's image, context or snippet changed) or
  disagrees with `expect`. Re-running the oracle is a deliberate act after adding cases or bumping
  the nginx version, and the diff of the recorded results is reviewed like code.
- For the request simulator (S15) the oracle starts nginx for real, with each `location` answering
  `return 200 "<id>"`, and sends requests with `curl` inside the container.

### Invariants (built in S3 and S6)

Byte-for-byte round trip of the parser, formatter idempotence, token and comment-word equivalence,
and the 100-column limit. They run over fixtures, the vendored corpus and fuzzed input
(`proptest` in CI, `cargo-fuzz` on demand), so whole classes of bugs are caught without anyone
reading output.

### CI (from S1)

A GitHub Actions workflow on every push: `cargo chk`, `cargo clp`, `cargo nextests`,
`cargo tests --doc`, `cargo +nightly fmt --check`, `cargo docs`. "Done" means green CI.

### Review at milestone end

After each milestone (not each session), run a review in a **fresh** session that gets the diff and
the relevant design doc, not the implementing session's summary. `/code-review` does this. Then the
human tries the result on real configurations.

Mark each review here when its fixes are in:

| milestone | review | scope and outcome                                                                    |
| --------- | ------ | ------------------------------------------------------------------------------------ |
| M0        | done   |                                                                                      |
| M2        | done   |                                                                                      |
| M1        | done   | decisions A61 to A65                                                                 |
| M3        | done   | `f833dff..377fc83`; fixed through `1c7d742`, A81 to A83, D57, D58; `v0.1.0-rc.2` cut |
| M4        | done   | `46de2a7..99179f2`; fixed through `f2ff1b6` and this row, A98 to A105, D85           |
| M5        | done   | `0be2a86..40932c1`; fixed through `8ca96ee` and this row, A120, D99, D100            |

## Session table

Update the status column at the end of each session.

| id  | scope                                                            | roadmap | depends on | status |
| --- | ---------------------------------------------------------------- | ------- | ---------- | ------ |
| S1  | foundation: crate merge, CLI skeleton, CI, `xtask`, nginx oracle | M0      | -          | done   |
| S2  | lexer                                                            | M0      | S1         | done   |
| S3  | parser, tree, recovery, corpus, fuzzing                          | M0      | S2         | done   |
| S4  | directive db: scrapers, `nginx.json`                             | M2      | S1         | done   |
| S5  | directive db: model, loader, overlays, third-party, notices      | M2      | S4         | done   |
| S6  | formatter: layout, alignment, wrapping, safety net, `fmt` CLI    | M1      | S3         | done   |
| S7  | formatter: comments and reflow                                   | M1      | S6         | done   |
| S8  | server skeleton                                                  | M3      | S3, S5, S7 | done   |
| S9  | release workflow                                                 | M3      | S8         | done   |
| X1  | extension repo: skeleton (own repository)                        | -       | S9         | done   |
| S19 | project settings file: `nginx-conf.json` lookup, merge, reload   | M4      | S8         | done   |
| S18 | formatter options: settings, `fmt` flags, Lua bodies shifted     | M4      | S19        | done   |
| X2  | extension: formatter settings, pinned server bumped              | -       | S18        | done   |
| S10 | workspace model: roots, include graph, contexts, `nginx/status`  | M4      | S19        | done   |
| S11 | `ConfigTree`, correctness diagnostics, templates, benchmark      | M4      | S10        | done   |
| S20 | `--version` extras: nginx range, licence notices                 | M4      | -          | done   |
| S12 | symbol tables, goto, references, rename                          | M5      | S11        | done   |
| S13 | `check`, document links, signature help, quick fixes             | M5      | S12        | done   |
| S21 | argument completion                                              | M5      | S13        | done   |
| S23 | settings file: `.nginx-conf-lang.toml` only (A132)               | M4      | -          | done   |
| S24 | nested settings files, one scope each (A133)                     | M4      | S23        | done   |
| X3  | extension: one settings file name, pinned server bumped          | -       | S24        | todo   |
| S22 | include refactorings, `willRenameFiles`                          | M6      | S21        | todo   |
| S14 | versions, effective values, custom views, regex validation       | M7      | S22        | todo   |
| S15 | request simulator                                                | M8      | S11        | todo   |
| S16 | pitfall lints                                                    | M9      | S14        | todo   |
| S17 | more modules, `extraDirectives`, scheduled `gen-db`              | M10     | S5         | todo   |

After S9 and X1 comes the **dogfooding checkpoint**: install the extension, use it on real
configurations for a while, and let what hurts most reorder S10 to S17.

## Session prompts

To start a session, paste this, with `S1` replaced by the session's id from the session table:

> Read `CLAUDE.md`, `docs/design/README.md` and `docs/design/implementation-plan.md`. This session
> is S1. Find its prompt under "Session prompts" in the implementation plan and follow it. Read only
> the design docs that prompt lists. Follow the ground rules in the implementation plan. When done,
> run the full check, update the status table and any design doc the work proved wrong, and commit.

That is the whole prompt. The session finds its own instructions below. Add a line after it only to
change something for that one run.

The session-specific prompts:

**S1. Foundation.** Docs: `architecture.md`, `cli.md`, `roadmap.md`.
Merge the placeholder crates into `crates/nginx-conf` (bin) with `lsp`, `fmt`, `check`, `simulate`
subcommands that report "not implemented yet". A bare run prints help. Update `CLAUDE.md`,
`docs/development_notes.md`, `README.md` and the `self-clean` alias. Add the `xtask` crate and the
`cargo xtask` alias. Add the CI workflow. Build `cargo xtask oracle` and the offline oracle test
runner as described under "Verification", with a handful of seed cases from the lexical rules in
`syntax.md`.

**S2. Lexer.** Docs: `syntax.md`.
Before writing the lexer, have one subagent read `src/core/ngx_conf_file.c` (`ngx_conf_read_token`)
from the nginx source and report each tokenisation rule with line references. Correct `syntax.md`
where it differs. Turn every rule into oracle cases, run the oracle, then implement the lexer
including raw Lua block mode. Every rule has a test backed by an oracle case.

**S3. Parser.** Docs: `syntax.md`, `architecture.md` (testing).
rowan tree, `SyntaxKind`, typed AST wrappers, the error-recovery table. Round-trip property test
and a `cargo-fuzz` target. Vendor the corpus with licence files (check each licence first). Every
corpus file must parse without errors.

**S4. Directive database scrapers.** Docs: `directive-db.md`. Can run alongside S2/S3 in a
worktree.
Have one subagent map the structure of the nginx.org XML (directive elements, contexts, appeared-in,
variable sections, commercial markers) from a few module files and report it, before the scraper is
written. `cargo xtask gen-db` with the XML scraper, the `ngx_command_t` scraper and version history
over release tags. Cross-check failures are listed, not silenced. Check the nginx.org `LICENSE`
again. Don't read `nginx.json` into context, query it.

**S5. Directive database in the library.** Docs: `directive-db.md`.
The Rust data model, the loader (`LazyLock`, embedded JSON plus TOML overlays), overlays for the
cross-check failures from S4, `inherit` and `Ref` data for the important directives,
lua-nginx-module and headers-more definitions, `THIRD_PARTY_NOTICES.md`, a load-time benchmark.

**S6. Formatter, layout.** Docs: `formatter.md` (rules 1 to 25 and 37 to 39, refusals, safety net,
command line).
Write the fixture tests for each rule first, then the formatter. Safety net and idempotence checks
over fixtures and corpus. `nginx-conf fmt` with every option and exit code. Comments in this
session are only placed and indented (rules 26, 27, 29), not reflowed.

**S7. Formatter, comments.** Docs: `formatter.md` (rules 26 to 36).
Comment classification, marker normalisation, reflow, the `# nginx-conf: fmt off/on` escape hatch,
control lines. Fixture tests for every class in the classification table, including adversarial
ones (commented-out config, tables, URLs, licence headers). (The prompt also asked for a
`pre-commit` hook; dropped, A59.) Then run the formatter over the whole corpus and look at the
diff for anything a human would object to.

**S8. Server skeleton.** Docs: `language-server.md` (capabilities, settings, semantic tokens),
`architecture.md` (threading, error handling).
`nginx-conf lsp`: main loop on `lsp-server`, incremental sync, position encoding, settings from
`initializationOptions` and `workspace/configuration`, panic isolation. Formatting, syntax
diagnostics, document symbols, folding, syntactic semantic tokens, directive-name completion and
directive hover with context from the current file only. A few end-to-end stdio tests.

**S9. Release.** Docs: `vscode-integration.md` (shipping).
Release workflow on `v*` tags: every target in the table, static musl on Linux, checksums,
`THIRD_PARTY_NOTICES.md` in each archive, `nginx-conf.schema.json` attached. Do a test release.
S8 left the schema out: first derive it from `nginx_conf_lang::settings::Settings` with
`schemars` (`language-server.md`, "Schema"), commit it at the repository root, and add a test that
fails when the committed file is out of date.

**X1. Extension skeleton** (run in the extension's own repository). Docs: its `docs/design.md`,
and this repository's `vscode-integration.md`.
Language contribution, TextMate grammar with embedded Lua, `language-configuration.json`, editor
defaults, language client starting `nginx-conf lsp`, `server.path`, per-target VSIX packaging from a
pinned server release.

**S19. Project settings file.** Docs: `language-server.md` ("Settings", "Project settings file"),
`formatter.md` (where the options come from, D56), `cli.md`.
Everything about `nginx-conf.json` except what its keys do. In the library: parse the file (JSON
with comments and trailing commas: pick a small crate or strip them before `serde_json`, and log the
choice), resolve relative paths against its directory, warn about editor-only keys, and merge the
sources with `Settings::merge` in the documented order (S18 reverses it for `format.*`). Lookup is
the binary's: for the server, the top of each workspace folder, and walking up from the file for
files outside every folder; for the CLI, D56's per-file walk-up to the git or filesystem root,
cached per directory. The server watches the file (`workspace/didChangeWatchedFiles`, registered
dynamically), re-reads it, puts parse and validation errors on the file itself as diagnostics, and
otherwise carries on as if it didn't exist. Add a first `nginx/status` notification, announced under
`experimental`, that names the settings file in effect and its health. S10 adds the root and the
context to it. Tests: lookup over temporary directory trees, merge order per key, end-to-end
reloading over stdio. No `format.*` keys yet; they come with S18.

**S18. Formatter options.** Docs: `formatter.md` (the options at the top, rules 1, 14 to 17, 33,
38, safety net, command line), `language-server.md` (settings, project settings file).
Builds on S19's `nginx-conf.json` loading. Write the fixtures first: pairs for tabs, an indent width
of 4, a line width of 80, and Lua bodies that shift and ones the guard keeps. `fmt::Options` passed
to `format`, replacing `INDENT` and `WIDTH`. The safety net's rule for shifted Lua bodies. Property
test and fuzz target with random options, corpus under tabs and width 80. The `format` keys in
`Settings`, with the reversed precedence, and the regenerated schema. `textDocument/formatting`
resolves the options per document. `fmt`'s flags, `--config`, `--no-config` and per-file settings
lookup (S19 left `project::Lookup` in the binary for it, unused so far). Then tell the extension: its `null`-default declarations need the three new keys (X2).
Last, offer to cut a release candidate for the extension to pin.

**X2. Extension formatter settings** (run in the extension's own repository). Docs: its
`docs/design.md` ("Settings"), and this repository's `language-server.md` ("Settings").
Declare `format.indentStyle`, `format.indentWidth` and `format.lineWidth` with `null` defaults and
the documented ranges, pin the release candidate cut after S18, and check in a development host that
the extension's editor defaults and the server's formatting agree.

**S10. Workspace model.** Docs: `workspace-model.md` (all but "The resolved configuration" and
the placeholder and value parts of "Docker templates"), `language-server.md` ("Context without the
workspace model", `nginx/status`, `nginx/reloadWorkspace`).
Start with the "To verify" in "Roots": oracle cases showing what a relative `include` resolves
against, before any code relies on it. Then, in the library, behind a file-system trait so tests
run on in-memory trees: root discovery in the documented order (`roots`, workspace scan respecting
`.gitignore`, walk-up), `pathMappings`, the include graph with nginx's glob order, missing files,
cycles, and include sites labelled with their context; the context set of a file; the orphan
pragma and inference table; the default context of `*.template` and `*.stream-template` files.
In the server: files not open are read from disk and kept fresh through watched files,
directive completion and hover use the file's real contexts instead of D44's guess, and
`nginx/status` carries the root and context of the active file. The diagnostics this milestone
promises are S11's; S10 reports only what the graph itself finds (missing include, cycle, the
once-per-root `pathMappings` hint).

**S11. `ConfigTree` and correctness diagnostics.** Docs: `workspace-model.md` ("The resolved
configuration", "Docker templates"), `language-server.md` ("Diagnostics catalogue": correctness,
hints, suppression comments).
The `ConfigTree` per root, each node keeping its source file and range. Then the correctness
diagnostics with fixtures first, one per code: context, arity, unknown directive, duplicate,
value, checked once per context of a file and naming the include site. `diagnostics.disabled`,
`diagnostics.severity` and the suppression comments. Envsubst placeholders in templates: not
unknown variables, no value check. Every diagnostic with an nginx error message gets an oracle
case. Run the diagnostics over the corpus: nginx runs every file in it, so each correctness error
there is a bug in the check or the database, unless the file needs a module the database lacks.
Last, the 20k-line benchmark from the roadmap, with the numbers in the commit message. S10 left
two pragma diagnostics for here: the hint when include sites contradict a pragma, and an error for
a pragma naming no context (`analysis::context::pragma` returns it). Known gaps from S10: URIs of
files the editor didn't open are built from resolved paths (a linked workspace folder, or macOS's
`/var` → `/private/var`, gives URIs the editor doesn't know); closed files under a walk-up root
outside the folders get the server's settings, not that root's `nginx-conf.json`; the
`**/nginx.conf` watcher isn't registered for folders added later.

**S20. `--version` extras.** Docs: `cli.md` ("Licence notice"), `language-server.md` ("Logging"),
D57. Can run in a worktree alongside any other M4 session.
`nginx-conf --version` adds the nginx version range of the embedded database. `--version
--verbose` prints `THIRD_PARTY_NOTICES.md` and the crate licences, which means generating the
crate licences at build time instead of only at release (A73): find a way that keeps
`cargo build` working offline and without `cargo about` installed, or bring the trade-off back to
the user before building it.

**S12. Symbol tables and cross-references.** Docs: `roadmap.md` (M5), `language-server.md`
(the capabilities rows for definition, references, rename and workspace symbols; "Hover";
`unknown-variable` and `unknown-named-location` in the catalogue; "Semantic tokens"),
`workspace-model.md` ("The resolved configuration", "Docker templates"), `architecture.md`
("Library modules").
Oracle cases first (`tests/oracle/symbols.toml`): what defines a variable (`set`, `map`, `geo`,
named captures in every regex, `set_by_lua*`), that names ignore case, that http and stream are
apart, which `$` is no variable (regexes, table keys, Lua, directives that don't compile values),
what refers to an upstream. Per-file extraction in `analysis` (variable references and
definitions, named captures, the upstream in a URL), the symbol table per `ConfigTree` in
`config`, replacing check's `defined_variables`. `unknown-variable` (A106: not in orphans, not in
a root with an unresolved include) and `unknown-named-location` (named locations are per
`server`). The server keeps the tables from each rebuild: goto definition (include targets
too), references, `prepareRename` and rename over every root reaching the file (A107),
workspace symbols, variable hover, the `function` and `macro` tokens. The rest of M5 is split
three ways (A110): S13, S21 and S22, and S22 later became M6 of its own (A119).

**S13. `check`, links, signature help, quick fixes.** Docs: `roadmap.md` (M5), `cli.md`
(`nginx-conf check`), `language-server.md` (the capabilities rows for document links, signature
help and code actions; the quick-fix column of the catalogue; "How the checks run").
First move the assembly of a file's diagnostics out of the server, so the server and `check`
share it: every front end shows the same diagnostics. Then `nginx-conf check` with every flag in
`cli.md`, the three output formats and the exit codes: warnings and errors printed, lower
severities only when `--deny` asks for them (A111); only what the roots reach, and no root found
is a usage error (A112); a `PATH` is always a root (A113). Quick fixes are computed in the library
with the finding that needs them (did you mean, the nearest enum value, remove a duplicate, remove
the BOM, insert an obvious `;` or `}`), and the server only offers them; after touching the
`syntax` API, run `cargo +nightly fuzz build`. Document links for `include` and `Path`
arguments; signature help from the database's syntax lines.

**S21. Argument completion.** Docs: `roadmap.md` (M5), `language-server.md` ("Completion",
"Context of a file"), `directive-db.md` (argument kinds).
Every row of the completion table that S8 left out. The database types only about half the
arguments (the slot handlers through `handler-args.toml`, and the `args.toml` overlay), so first
list which rows the data supports, and bring the gaps (more `Path`, `Enum` or `Ref` kinds) to the
user before adding overlays. (Done: A114 to A117.)

**S23. One settings file: `.nginx-conf-lang.toml`** (A132, A134). Docs: `language-server.md`
("Project settings file", "Precedence"), `cli.md`, `formatter.md` (D56), `vscode-integration.md`,
`README.md`, `docs/development_notes.md`.
The project settings file is `.nginx-conf-lang.toml` and nothing else: no plain
`nginx-conf-lang.toml`, no JSON. This removes A128, A129 (several files in one directory, which one
wins), A131 (the JSON spelling of the file), D102 (`--config` by extension) and A127's name list.
Decided with it:

- The old names are not settings files any more: `nginx-conf-lang.toml`, `nginx-conf-lang.json`
  and `.nginx-conf-lang.json` are neither looked for nor warned about, in the server or the CLI.
  A clean, hard split, since v0.2.0 was released a day earlier (the user's call).
- `--config PATH` reads any path as TOML; the explicit path is the user's choice. A JSON file just
  fails to parse, as any broken file does.
- The JSON project-file reader goes (`settings/project/json.rs`, `jsonc-parser`). Trace every use
  before deleting: D62 renames TOML keys into camelCase in place and reads settings from that tree,
  and editor settings still arrive in camelCase.
- `nginx-conf-lang.schema.json` is no longer generated, committed or released (A134, the user's
  call): its generation, the file, the asset in `.github/workflows/release.yml` and every doc
  mention go. `nginx-conf-lang.toml.schema.json` stays, and is the one schema the extension's
  test reads after X3.
- D103 (a key in the other spelling warns) stays for TOML: people paste camelCase keys from their
  VS Code settings.

Tests use `nginx-conf-lang.json` and the plain TOML name in many places (`tests/check.rs`,
`tests/fmt.rs`, `tests/lsp.rs`, `settings/project.rs`); move them to `.nginx-conf-lang.toml`, with
at most one test that a plain `nginx-conf-lang.toml` is not read. A `breaking:` line in
`CHANGELOG.md`. (Done: D109, D110.)

**S24. Nested settings files** (A133). Docs: `language-server.md` ("Where it is found",
"Precedence"), `workspace-model.md` ("Roots"), `cli.md` (`check`: which roots, the flags),
`formatter.md` (D56).
D64 reads the settings file at the top of each workspace folder and no other. A repository backing
up several servers' configurations side by side breaks that:

```text
hosted-configs/
  forgejo.tellus.hr/
    .nginx-conf-lang.toml          roots = ["etc/nginx/nginx.conf"], /etc/nginx → etc/nginx
    etc/nginx/nginx.conf           the server's root: include /etc/nginx/sites-enabled/*
    etc/nginx/sites-enabled/...    → home/tellus/forgejo.tellus.hr/nginx.conf
    home/tellus/forgejo.tellus.hr/nginx.conf   a snippet: top-level upstream and server
  npm.tellus.hr/
    ...                            another server, its own /etc/nginx
```

Opened at `hosted-configs/`, the editor ignores the nested file, the folder's scan makes the
snippet a root because of its name, and it gets `wrong-context` errors "(as the root)". One file at
the top can't help: `pathMappings` belong to the file, not to a root, and `/etc/nginx` means a
different directory for each server. `nginx-conf check` run inside `forgejo.tellus.hr/` does find
the nested file (D56's walk up), so the editor and the command line disagree; for formatting they
already do, since `fmt` takes a nested file's `format` keys and the editor the folder's.

Every settings file is read, and each one's directory is a **scope** of its own:

1. **The nearest file wins, with no merging.** A document's settings come from the nearest
   `.nginx-conf-lang.toml` above it, as `fmt` (D56) and the editor outside folders (D64) already
   do; files further up don't add to it. Merging, as `.editorconfig` does, would save repeating
   `format` and `diagnostics`, but needs merge rules for every key (merging `roots` means nothing)
   and a marker to stop it. An explicit `extend = "../.nginx-conf-lang.toml"` can come later if
   the repetition hurts.
2. **A scope owns its subtree.** The folder's scan for `nginx.conf` doesn't enter a directory that
   holds a settings file. There that file's `roots` decide, or, without `roots`, the scan runs
   again with that file's `pathMappings`. The walk up from an open file stops at the top of its
   scope. A `roots` entry naming a file inside a nested scope gets a warning on the entry and is
   ignored, so a root never has two sets of mappings.
3. **Settings about the running nginx come from the root's scope, settings about a file from the
   file's own.** A root may include a file in another scope, such as shared snippets at the top of
   the repository. `version`, `modules`, `pathMappings` and `extraDirectives` describe the nginx the
   root is started with, so they come from the root's scope; a file two roots reach is checked once
   per root, as now. `format` and `diagnostics` come from the file's own scope, so a file formats as
   `fmt` formats it and its diagnostics don't change with who includes it.
4. **The editor settings `roots` and `pathMappings` apply to the folder's scope only.** They are
   written relative to the workspace folder, and applied everywhere one setting would override
   every server's mappings. The other editor settings override every scope as they override the one
   file now; `format` keeps A77, the file winning.
5. **`check` builds the same scopes as the editor.** The walk up from the current directory (D56)
   still finds the current directory's own scope; in addition, the walk that scans for
   `nginx.conf` (which respects `.gitignore`) finds the settings files below, one scope each.
   `--root` and `--path-mapping` describe one configuration, so they turn nested discovery off and
   the scope is the current directory's, as `--root` turns the scan off now. `--config` uses one
   file for everything, as in `fmt`, and `--no-config` none.

What follows without a decision: `nginx/status` already names the settings file covering a
document, so the extension's status bar needs no change; D64's `**/` watch glob already covers
nested files. Log 1 to 5 in the decision log (A133 is the summary row; D64 is superseded inside
folders, D56 unchanged), and much of L7 is answered: configurations for different nginx versions
in separate directories get a `version` each.

Acceptance: the layout above, as a temporary tree in `tests/check.rs` (run from `hosted-configs/`,
the snippet checked inside `http`, no `wrong-context`) and in `tests/lsp.rs` (workspace folder one
level above the nested file, same result for the opened snippet, and `nginx/status` naming the
nested file). Then run the release build over the real tree,
`~/projects/tellus-build-repositories/hosted-configs/`, from its top and from inside
`forgejo.tellus.hr/`, and report the output. A `feat:` line in `CHANGELOG.md`. (Done: A135 to A139,
D111 to D116; D93 replaced by D113. The `**/` glob covers nested files only for editors without
relative patterns: with them the server now watches `**/.nginx-conf-lang.toml` in each folder,
D116.)

**X3. One settings file name in the extension** (run in the extension's own repository, after a
server release with S23 and S24). Docs: its `CLAUDE.md`, `docs/design.md`,
`docs/development_notes.md`, `README.md`, and this repository's `language-server.md` ("Project
settings file").
Drop the `jsonc` language entry for the settings file and `jsonValidation`; cut `tomlValidation`'s
`fileMatch` down to `.nginx-conf-lang.toml`. The server no longer releases
`nginx-conf-lang.schema.json` (A134): remove it from `SCHEMA_ASSETS` in `scripts/targets.mjs` and
its test, and switch `src/manifest.test.ts` to the bundled `server/nginx-conf-lang.toml.schema.json`,
converting its kebab-case keys to camelCase before comparing them with the declared settings. That
schema has the same `definitions`, `$ref`s, `enum`/`oneOf` `const` values and `minimum`/`maximum`
as the JSON one had, but no `null` in any `type` (a single string, not an array, where the JSON
one had `["boolean", "null"]`), and a nested object's reference is `allOf: [{ "$ref": ... }]`
instead of `anyOf: [{ "$ref": ... }, { "type": "null" }]`, so the test's `definition()` must look in
`allOf` too. Bump `serverVersion` and the pinned `tomlValidation` URL together, to a server release
that exists. A `breaking:` line in its `CHANGELOG.md`.

**S22. Include refactorings.** Docs: `roadmap.md` (M6), `language-server.md` ("Refactorings"), `workspace-model.md`
(roots, path mappings).
Extract to include, inline include, and `workspace/willRenameFiles`, each one `WorkspaceEdit`,
with tests over in-memory trees.

**S14 to S17.** Same pattern: the preamble, the roadmap section, and the design doc sections they
implement (`language-server.md` sections, mostly). Write their specific prompts at the dogfooding
checkpoint after M4, when using M4 day to day can reorder and shape them. Notes from now:

- S15 builds the request-simulator oracle (real nginx answering `return 200 "<id>"`) before the
  matching logic.
- S17 is the one place where a multi-agent workflow pays off: many independent modules with the same
  shape of work.
- S12 leaves for later: nginx also stops at a zone or `log_format` name nothing defines
  (`"proxy_cache" zone "x" is unknown`, `unknown log format "x"`; oracle cases in
  `symbols.toml`), which no code reports yet; the `unused-variable`, `unused-upstream` and
  `not-an-upstream` hints; goto from `$1` to its regex. A `$` in a directive that compiles
  nothing is text only for the few the oracle or the corpus showed (`server_name`, `error_log`,
  `lua_package_path`, ...).
- S21 leaves for later: `$1` completion, which needs to know the regex in scope (D97); checking
  `Options` parameters, whose specs `listen` and upstream `server` now have (D28); `Ref` kinds for
  the zones no directive refers to (`ssl_session_cache shared:`, `lua_shared_dict`); re-opening
  completion after `backlog=` or a directory is inserted, which only VS Code's own command can do.
- S11 leaves for later: about 90 custom handlers return "is duplicate" only on a conflict, and only
  the 7 the corpus showed and stream `limit_conn` are overlaid (D80): an oracle pass over the rest
  settles them. The value checks stay lenient (D77) until the database tells a size from an
  offset and seconds from milliseconds. An orphan's includes are not followed (D81). `plus-only`
  has no oracle case: open-source nginx calls such a directive unknown, and the agreement test
  would need to accept that.

## Review prompt (fresh session, at milestone end)

> Review the changes since `<commit>` against `docs/design/<doc>.md`. Report deviations from the
> design, missing tests for rules the doc states, and bugs. Don't fix anything yet.

Or run `/code-review` with the same scope.
