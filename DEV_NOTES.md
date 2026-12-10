# Dev notes

Every command below is run from the repository root.

## Layout

This is a `cargo` workspace with three crates, none of them published to crates.io:

- `crates/nginx-conf-lang` - library with everything shared between the two executables
- `crates/nginx-conf-ls` - language server executable
- `crates/nginx-conf-fmt` - formatter executable

There are two executables, so `cargo run` needs to be told which one to run:

```sh
cargo run --bin nginx-conf-ls
cargo run --bin nginx-conf-fmt
```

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
cargo clean --package nginx-conf-lang --package nginx-conf-ls --package nginx-conf-fmt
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

## Releasing

The release is cut from `main` - there is no release branch.

1. Bump, commit and tag, with [`cargo-release`](https://github.com/crate-ci/cargo-release):

   ```sh
   cargo release version 0.2.0            # dry run, shows what would change
   cargo release version 0.2.0 --execute  # bumps `[workspace.package].version`
   cargo release commit --execute         # "build: bumped version to v0.2.0"
   cargo release tag --execute            # unannotated tag `v0.2.0`
   ```

   All crates share one version, inherited from `[workspace.package]` in the root `Cargo.toml`.

   `[workspace.metadata.release]` in the root `Cargo.toml` sets `publish = false` and `push =
   false`, so `cargo release` never uploads anything and never pushes. Pushing remains a
   deliberate manual step.

2. Push the commit and the tag:

   ```sh
   git push origin main
   git push origin v0.2.0
   ```

   **Not `--follow-tags`.** That pushes annotated tags only, and `tag-message = ""` makes
   `cargo release` produce a *lightweight* tag - so `--follow-tags` silently pushes the commit
   and leaves the tag behind, and the GitHub release then has no tag to be created from. Check
   with `git ls-remote --tags origin`.

3. TODO
   - probably want GitHub workflow that triggers on new tag
     - builds executable(s)
     - creates GitHub release and attaches built binaries
