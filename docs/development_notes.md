# Dev notes

Every command below is run from the repository root.

## Layout

This is a `cargo` workspace with three crates, none of them published to crates.io:

- `crates/nginx-conf-lang` - library with everything the executable is built on
- `crates/nginx-conf` - the `nginx-conf` executable, with the `lsp`, `fmt`, `check` and `simulate`
  subcommands
- `crates/xtask` - repository tasks, run as `cargo xtask <task>` (never shipped)

`xtask` is a binary as well, so `cargo run` needs to be told which one to run:

```sh
cargo run -p nginx-conf -- fmt some.conf
cargo xtask --help
```

The design documents are in `docs/design/`, starting with `docs/design/README.md`.

## Building, linting and testing

Formatting the code requires `nightly`:

```sh
cargo +nightly fmt
```

It can be useful to build docs with warnings:

```sh
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace
```

Linting requires `--all-targets` and `--all-features` so that it lints both, the code using optional
crate features and the code for tests:

```sh
cargo check --workspace --all-targets --all-features
cargo clippy --no-deps --workspace --all-targets --all-features
```

`clippy` skips re-linting files unchanged since the last build (incremental cache). To get a fresh
lint of all local source without recompiling dependencies use:

```sh
cargo clean --package nginx-conf-lang --package nginx-conf --package xtask
cargo clippy --no-deps --workspace --all-targets --all-features
```

Running tests requires `--all-features` so that tests using optional crate features are also ran:

```sh
cargo test --all-features
```

There are `cargo` aliases set up for most of these commands in `./.cargo/config.toml`:

```sh
cargo chk
cargo clp
cargo docs
cargo tests
cargo nextests
cargo self-clean
```

CI (`.github/workflows/ci.yml`) runs every one of these on each push, with clippy warnings turned
into errors (`cargo clp -- -D warnings`).

## The nginx oracle

Facts about nginx's behaviour are tested against a real `nginx -t`. The cases live in
`tests/oracle/*.toml`, and `tests/oracle/README.md` describes the format. Running the oracle needs
Docker:

```sh
cargo xtask oracle                            # every case file
cargo xtask oracle tests/oracle/lexical.toml  # one file
```

It writes the results back into the case files. Review that diff like code and commit it. Normal
test runs and CI only read the recorded results and need no Docker.

## Snapshot tests

Parser tests compare the tree's debug dump with an inline snapshot (`expect-test`). After a
deliberate change to the tree, rewrite the snapshots and review the diff:

```sh
UPDATE_EXPECT=1 cargo tests -p nginx-conf-lang
```

## The corpus

`tests/corpus/` holds real configurations (nginx's defaults, h5bp, nginx-tests,
lua-nginx-module's tests), each source with its licence. `tests/corpus/README.md` lists the
sources and commits, and `tests/corpus/vendor.py` regenerates the files from fresh clones. Every
file must parse without errors. nginx accepts all of them, so a failure is a parser bug, not a
reason to edit or drop the file.

## Fuzzing

`fuzz/` holds [`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) targets. It is a workspace
of its own and needs nightly, so neither `cargo chk` nor CI builds it. After changing the
`syntax` API, check that it still compiles:

```sh
cargo binstall cargo-fuzz                     # once
cargo +nightly fuzz build                     # does it still compile?
cargo +nightly fuzz run parse fuzz/corpus/parse tests/corpus/nginx-tests \
  tests/corpus/lua-nginx-module -- -max_total_time=300 -max_len=65536
cargo +nightly fuzz run fmt fuzz/corpus/fmt tests/corpus/nginx-tests \
  tests/corpus/lua-nginx-module crates/nginx-conf-lang/tests/fmt -- -max_total_time=300 -max_len=65536
```

`parse` checks the lexer and parser, `fmt` the formatter: no refusal of input without syntax
errors, idempotence, output that parses. `fmt` takes the formatter options from the first two
bytes of each input, so the seed files above lose their first two characters, which does no harm.
If `cargo fuzz` tries to build for `x86_64-unknown-linux-musl` and fails (a `cargo-fuzz` installed
as a musl build defaults to its own target), add `--target x86_64-unknown-linux-gnu`.

New inputs go into the first directory (`fuzz/corpus/<target>`, ignored by git). A failing input is
saved under `fuzz/artifacts/`: turn it into a unit test before fixing the bug.

## The directive database

`crates/nginx-conf-lang/data/nginx.json` is generated from the nginx.org documentation and the nginx
and njs C sources (design: `docs/design/directive-db.md`). Regenerate it after an nginx release:

```sh
cargo xtask gen-db            # clones or updates the sources in target/xtask/sources/
cargo xtask gen-db --offline  # uses the clones as they are
```

Review the diff of `nginx.json` (with `git diff --stat` and `jq`, it is large) and of
`data/nginx-cross-check.txt`, which lists every place where the docs and the C sources disagree.
Every `[settle]` entry needs an overlay in `data/overlays/` (a test fails until it has one). Fix
those with overlays, never by editing `nginx.json`. An overlay that names a directive the new
`nginx.json` no longer has fails to load, so stale overlays show up too.

Third-party modules live in `data/modules/*.toml`, hand-maintained after a first draft from a
checkout of the module:

```sh
git clone --depth 1 https://github.com/openresty/headers-more-nginx-module /tmp/hm
cargo xtask draft-module /tmp/hm https://github.com/openresty/headers-more-nginx-module > draft.toml
```

Merge the draft into the module file by hand, keeping earlier hand corrections, and add the
project's licence to `THIRD_PARTY_NOTICES.md` (a test checks there is an entry). A new TOML file
must also be listed in `OVERLAYS` or `MODULES` in `src/db.rs` (a test checks that too).

Loading the database costs a few milliseconds on first use:

```sh
cargo bench -p nginx-conf-lang --bench db_load
```

What the server does after an edit (include graph, `ConfigTree`, correctness checks) over a
synthetic 20k-line workspace; `docs/design/architecture.md` records the last result:

```sh
cargo bench -p nginx-conf-lang --bench workspace
```

## Releasing

The release is cut from `main` - there is no release branch.

`CHANGELOG.md` holds the notes of every release, written for the people who use `nginx-conf`: new
features, fixes they would notice, and anything that changes what an existing setup does (a
default, an output format, a setting). Add a line under `## unreleased` in the commit that makes
such a change. Refactorings, tests and internal fixes get none; `git log` has those.

1. Bump, commit and tag by hand. All crates share one version, inherited from
   `[workspace.package]` in the root `Cargo.toml`. For a release (not a release candidate), the
   `## unreleased` section of `CHANGELOG.md` becomes the version's, and an empty `## unreleased`
   opens above it.

   ```sh
   sed -i '0,/^version = ".*"$/s//version = "0.2.0"/' Cargo.toml  # the [workspace.package] one
   cargo update -w                                                   # Cargo.lock
   cargo update -p nginx-conf-lang --manifest-path fuzz/Cargo.toml   # fuzz/Cargo.lock
   sed -i "s/^## unreleased$/## unreleased\n\n## v0.2.0 ($(date +%F))/" CHANGELOG.md
   git commit -am "build: bumped version to v0.2.0"
   git tag v0.2.0                                                    # unannotated
   ```

   [`cargo-release`](https://github.com/crate-ci/cargo-release) can't do this here: its libgit2
   fails with "unknown object format 'sha256'" on this repository (checked with 1.1.7). Its
   settings stay in `[workspace.metadata.release]` (`publish = false`, `push = false`) for the day
   it can.

2. Push the commit and the tag:

   ```sh
   git push origin main
   git push origin v0.2.0
   ```

   **Not `--follow-tags`.** That pushes annotated tags only, and the tag is a _lightweight_ one -
   so `--follow-tags` silently pushes the commit and leaves the tag behind, and the GitHub
   release then has no tag to be created from. Check
   with `git ls-remote --tags origin`.

3. The tag starts `.github/workflows/release.yml`. It checks that the tag is `v` plus the Cargo
   version and that `CHANGELOG.md` has a section for it, builds every target, and publishes the
   GitHub release with the archives, a `.sha256` file for each, and the two settings
   schemas (`nginx-conf-lang.schema.json`, `nginx-conf-lang.toml.schema.json`).
   The release notes are the version's section of `CHANGELOG.md`. A tag with a `-`
   (`v0.2.0-rc.1`) makes a prerelease, whose notes are the `## unreleased` section. Follow it with `gh run watch`, then check what was published:

   ```sh
   gh release download v0.2.0 --dir /tmp/release && cd /tmp/release && sha256sum -c ./*.sha256
   ```

To try the build matrix without releasing anything, start the workflow by hand. It builds and
uploads the archives as workflow artifacts and publishes nothing:

```sh
gh workflow run release.yml --ref main
```

`THIRD_PARTY_CRATES.md`, the licences of the Rust crates in the binary, is committed at the
repository root and embedded in the binary for `nginx-conf --version --verbose`. It is written by
[`cargo-about`](https://github.com/EmbarkStudios/cargo-about) from the settings in
`crates/nginx-conf/about.toml` and the template `about.hbs`, and never edited by hand. CI runs the
same command and fails when the result differs from the committed file, or when a new dependency's
licence isn't listed in `accepted` (read the licence before adding it to the list). After changing
dependencies (`Cargo.lock`), regenerate it:

```sh
cargo binstall cargo-about@0.9.3  # once
cargo about generate --locked -m crates/nginx-conf/Cargo.toml crates/nginx-conf/about.hbs \
  -o THIRD_PARTY_CRATES.md
```

Its output depends on the cargo-about version, which CI pins (`.github/workflows/ci.yml`). Bump the
pin there and here together, and regenerate the file in the same commit.

Linux binaries are static musl builds, both cross-built on x86_64. `aarch64` links with `rust-lld`,
which works because nothing in the dependency tree compiles C. A dependency that does would need a
cross C toolchain (`cargo-zigbuild`) instead. Locally:

```sh
rustup target add aarch64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --release -p nginx-conf --target aarch64-unknown-linux-musl
```
