# CLAUDE.md

This file records what an edit breaks with **no compiler, test or CI signal**. Anything a red
build, a failing test or a comment at the point of edit already tells you is deliberately not
repeated here. `docs/development_notes.md` has the longer human-oriented notes, including the
release steps.

## What this repository is

A language server, a formatter and command-line checks for Nginx configuration files, all in one
executable, as a `cargo` workspace:

| crate                    | kind | role                                                                |
| ------------------------ | ---- | ------------------------------------------------------------------- |
| `crates/nginx-conf-lang` | lib  | everything a front end needs: syntax, formatter, analysis           |
| `crates/nginx-conf`      | bin  | the `nginx-conf` executable: `lsp`, `fmt`, `check`, `simulate`      |
| `crates/xtask`           | bin  | repository tasks (`cargo xtask ...`): nginx oracle, data generation |

The root `Cargo.toml` is a virtual manifest. Commands run from the **workspace root**, which is
also where `Cargo.lock`, `target/`, `LICENSE` and every dotfile sit.

**The only dependency edge between workspace crates is `nginx-conf → nginx-conf-lang`.** The
library never depends on the binary, and nothing depends on `xtask`. Code a second front end could
want belongs in the library, not in the binary. `xtask` is the only crate allowed heavy
dependencies and network or Docker access, so those never reach the shipped executable.

## Nothing is published to crates.io

The executables will ship as GitHub release assets. Every crate inherits `publish = false` from
`[workspace.package]`, and `[workspace.metadata.release]` keeps `publish = false` for
`cargo release` as well. Keep it that way:

- New crates get `publish.workspace = true`, like the existing ones.
- Dependencies between workspace crates are **path-only**, with no `version = ...`. All crates
  share the single version in `[workspace.package]`, so a pinned version would just be one more
  string to keep in sync.
- No crates.io-only metadata (`keywords`, `categories`, `[package.metadata.docs.rs]`).

## Commands

`.cargo/config.toml` defines aliases that bundle the flags this workspace wants everywhere. Prefer
them over retyping the long forms:

```sh
cargo +nightly fmt # ALWAYS nightly - see below
cargo chk          # check   --workspace --all-targets --all-features
cargo clp          # clippy  --no-deps --workspace --all-targets --all-features
cargo tests        # test    --workspace --all-features   (`cargo tests --doc` for doctests only)
cargo docs         # doc     --no-deps --all-features --workspace
cargo nextests     # nextest run --workspace --all-features --show-progress only
cargo self-clean   # cleans build artifacts only for crates in this workspace
```

`xtask` is a binary too, so a bare `cargo run` is ambiguous. Use `cargo run -p nginx-conf -- fmt`
(and `cargo xtask ...` for the other one).

`cargo-nextest` runs **no doctests**, so pair `cargo nextests` with `cargo tests --doc`.

**Formatting requires nightly.** `.rustfmt.toml` relies on nightly-only options. Plain `cargo fmt`
on stable warns about each one and then **reformats anyway with them dropped**, which mangles the
code while exiting 0. Always run `cargo +nightly fmt`.

`cargo docs` denies rustdoc warnings through `[build] rustdocflags` in `.cargo/config.toml`. Don't
"simplify" that to `[env] RUSTDOCFLAGS`. The comment on it explains why that silently does nothing.

When a crate is added or renamed, update the `self-clean` alias by hand, since it lists every
package explicitly.

## Lints

The clippy lint set lives in `[workspace.lints.clippy]` in the root `Cargo.toml`, and each crate
opts in with `[lints] workspace = true`. A crate without that line silently gets **no** lints.
Cargo can't override single workspace lints per crate: to change a lint for one crate, drop
`[lints] workspace = true` there and copy the whole `[lints.clippy]` section into it.

## The nginx oracle

`tests/oracle/*.toml` holds facts checked against a real `nginx -t` (format and workflow in
`tests/oracle/README.md`). `cargo xtask oracle` needs Docker and records results into those files.
The tests and CI only read the recordings. Two things give no signal:

- A recording is marked stale when a case's image, context or snippet changes, but **not** when the
  wrapper in `crates/xtask/src/oracle.rs` changes. After changing the wrapper, rerun
  `cargo xtask oracle` and review the diff.
- Recorded results are written by the oracle only. Never edit them by hand to make a test pass. A
  disagreement with `expect` means the case, or the design doc it came from, is wrong.

## The corpus and the fuzz targets

- `tests/corpus/` is written by `tests/corpus/vendor.py` from upstream clones. Every file is a
  config that real nginx runs, so a parse error there is a parser bug: never edit or drop a
  corpus file to make a test pass. The files are stored byte for byte (`-text` in
  `.gitattributes`).
- `fuzz/` is a separate workspace (cargo-fuzz, nightly). `cargo chk`, `cargo clp` and CI never
  build it, so an API change can break it silently. After changing the `syntax` API, run
  `cargo +nightly fuzz build`.

## The directive database

`crates/nginx-conf-lang/data/nginx.json` and `nginx-cross-check.txt` are written by
`cargo xtask gen-db` only. A hand edit passes every test and is silently lost at the next run: facts
the scrapers get wrong go into overlays (`data/overlays/`), or into a scraper fix. The JSON is over
a megabyte, so query it with `jq` instead of reading it.

Two kinds of data next to it are hand-maintained and have no regeneration check:

- `data/overlays/inherit.toml` was read from the merge functions of nginx 1.31.11. A `gen-db` run
  for a newer nginx doesn't re-check it; look at the merge functions of the directives it lists
  when nginx changes inheritance (as 1.29.3 did with `add_header_inherit`).
- `data/modules/*.toml` started as `cargo xtask draft-module` output and carries hand corrections
  (marked "hand"). Never overwrite a module file with a new draft: merge the draft in by hand.

## Design docs and the decision log

Nothing checks that `docs/design/` matches the code. Follow the "docs follow the code" ground rule
in `docs/design/implementation-plan.md`: the commit that changes behaviour also changes the doc
that describes it, not a later "docs:" commit. Every decision the code makes that the docs didn't
already settle gets a row in the decision log in `docs/design/README.md`: under Asked when the
user decided it, under Default otherwise. Keep commits small enough that this stays easy.

## The changelog

`CHANGELOG.md` is kept by hand, and its sections are the GitHub release notes. A commit that
changes something a user would notice (a feature, a visible fix, a changed default, output format
or setting) adds a line under `## unreleased` itself; nothing else will. Internal changes get no
line. A release tag without its `## vX.Y.Z (date)` section fails the release workflow.

## GitHub Actions

The repository uses **SHA-256 object IDs**. `actions/checkout` (through v7) can't fetch from it and
fails with "couldn't find remote ref <64-hex id>". Every workflow checks out by hand: copy the
"Check out" step of `.github/workflows/ci.yml`. Lint workflows with `actionlint` before pushing.

The release targets are listed four times: the table in `docs/design/vscode-integration.md`, the
build matrix in `.github/workflows/release.yml`, `targets` in `crates/nginx-conf/about.toml`, and
`scripts/targets.mjs` in the extension repository, which downloads the archives by these names.
Nothing checks that they agree, so change all four together.

`editor_claims` in `crates/nginx-conf-lang/src/workspace.rs` copies the `filenames` and
`filenamePatterns` of the extension's `package.json`; `nginx-conf check` names the files it claims
that no root reaches. Change the two together.
