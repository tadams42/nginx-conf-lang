# CLAUDE.md

This file records what an edit breaks with **no compiler, test or CI signal**. Anything a red
build, a failing test or a comment at the point of edit already tells you is deliberately not
repeated here. `DEV_NOTES.md` has the longer human-oriented notes, including the release steps.

## What this repository is

A language server and a formatter for Nginx configuration files, as a `cargo` workspace:

| crate                    | kind | role                                         |
| ------------------------ | ---- | -------------------------------------------- |
| `crates/nginx-conf-lang` | lib  | everything shared by the two executables     |
| `crates/nginx-conf-ls`   | bin  | language server                              |
| `crates/nginx-conf-fmt`  | bin  | formatter                                    |

The root `Cargo.toml` is a virtual manifest. Commands run from the **workspace root**, which is
also where `Cargo.lock`, `target/`, `LICENSE` and every dotfile sit.

**The dependency edges are `nginx-conf-ls → nginx-conf-lang` and `nginx-conf-fmt →
nginx-conf-lang`, and nothing else.** The two binaries never depend on each other, and the library
never depends on either. Code needed by both belongs in the library; don't duplicate it across the
binaries.

Each binary's `main.rs` has a `use nginx_conf_lang as _;` placeholder. It exists only to silence
cargo's unused-dependency warning, so remove it once that binary uses the library for real.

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

There are two binaries, so `cargo run` needs `--bin nginx-conf-ls` or `--bin nginx-conf-fmt`.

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
