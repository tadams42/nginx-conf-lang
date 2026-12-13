# Roadmap

Milestones in implementation order. Each ends in something usable and testable. The VS Code
extension can start after M3, because by then the server is worth bundling.

## M0. Syntax

- merge the placeholder crates `nginx-conf-ls` and `nginx-conf-fmt` into one binary crate
  `crates/nginx-conf` with subcommands (A31), and update `CLAUDE.md`,
  `docs/development_notes.md`, `README.md` and the `self-clean` alias to match
- `xtask` crate with `cargo xtask oracle`, CI workflow
- lexer with all rules from [syntax.md](syntax.md), each rule with a test confirmed against real
  `nginx -t`
- raw Lua block mode
- rowan tree, typed AST wrappers
- error recovery cases
- round-trip property test, fuzz target
- test corpus vendored (nginx-tests, h5bp, distro defaults), every file parses cleanly

## M1. Formatter

- `fmt::format` with every rule in [formatter.md](formatter.md), comment reflow included
- safety net (token and comment-word equivalence)
- idempotence and equivalence over fixtures and corpus
- `nginx-conf fmt`: paths, stdin, `--check`, `--diff`, exit codes, atomic writes

The formatter is useful on its own, so this can be released before the server exists.

## M2. Directive database

- `cargo xtask gen-db`
- nginx.org XML scraper, C source scraper, version history over tags
- `THIRD_PARTY_NOTICES.md` with the nginx.org copyright notice
- overlay merge, cross-check failures fixed
- lua-nginx-module and headers-more definitions
- load-time benchmark

## M3. Server skeleton (first extension release)

- `lsp-server` main loop, initialise/shutdown, incremental text sync, settings from both sources
- formatting
- syntax diagnostics
- document symbols, folding ranges
- semantic tokens (syntactic part: directive names known/unknown, variables, strings, comments)
- directive-name completion and directive hover, context taken from the current file only
- release workflow with all targets

## M4. Workspace model

- root discovery, walk-up, `roots`, `pathMappings`
- include graph with globs, cycles, file watching
- context per include site, orphan inference, `nginx/status`
- `ConfigTree`
- context, arity, unknown-directive, duplicate and value diagnostics
- Docker templates (`*.template`, `*.stream-template`): envsubst placeholders get no value check,
  default context from the suffix ([workspace-model.md](workspace-model.md), A67)
- 20k-line benchmark
- formatter options (A76 to A79): `format.indentStyle`, `format.indentWidth`, `format.lineWidth`
  from `nginx-conf.json` and editor settings, the `fmt` flags and per-file settings lookup, Lua
  bodies shifted with their block
- left over from M3: `nginx-conf --version` also prints the nginx version range of the embedded
  database ([language-server.md](language-server.md), "Logging"), and `--version --verbose` prints
  the licence notices ([cli.md](cli.md), "Licence notice"). The crate licences were generated only
  at release time (A73, D57); now they are committed and embedded (A96)

## M5. Cross-references

- symbol tables: variables (including regex captures), upstreams, named locations, zones,
  `log_format` names
- `unknown-variable`, with a template's envsubst placeholders exempt (A92)
- goto definition, references, rename, workspace symbols
- argument completion (all rows of the completion table)
- variable hover: the docs of embedded variables (already in `nginx.json`), the defining lines of
  user-defined ones
- document links, signature help, code actions for the M4 diagnostics
- `nginx-conf check`

## M6. Include refactorings

Split from M5, so that M5 could close and be reviewed without it (A119).

- extract a block to an include file, inline an include, rewrite `include` paths when a file is
  renamed or moved (`workspace/willRenameFiles`) (A70)

## M7. Depth

- target-version setting and version diagnostics
- effective-value hover and inlay hints
- `nginx/resolvedConfig`, `nginx/syntaxTree`, `nginx/roots`
- regex validation (PCRE dialect)
- closing-brace inlay hints

## M8. Request simulator

- server and location selection as specified in [language-server.md](language-server.md), with
  tests checked against real nginx
- `nginx/simulateRequest` and `nginx-conf simulate`
- version 2: following `rewrite ... last` and `try_files` to named locations
- `unreachable-location` diagnostic, built on the location-selection code (A69)

## M9. Pitfall lints (A8)

- lint framework (per-lint enable and severity)
- the first set from [language-server.md](language-server.md), including the gixy-ng checks
  adopted in A68 and `inherit-dropped` for every array-replace directive

## M10. More modules

- remaining third-party modules from [directive-db.md](directive-db.md)
- `extraDirectives` for user modules
- scheduled `gen-db` workflow
