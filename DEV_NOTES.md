# Dev notes

Every command below is run from the repository root.

Formatting the code of this crate requires `nightly`:

```sh
cargo +nightly fmt
```

It can be useful to build docs with warnings:

```sh
RUSTDOCFLAGS="-D warnings" cargo doc nginx-conf-lang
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
cargo clean --package nginx-conf-lang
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
   cargo release version 0.2.0 --execute  # bumps both manifests
   cargo release replace --execute        # rewrites the version in the docs
   cargo release commit --execute         # "build: bumped version to v0.2.0"
   cargo release tag --execute            # unannotated tag `v0.2.0`
   ```

   `replace` is a separate step and takes no version argument - it reads the version already in
   the manifest, so it has to run *after* `version`. Skipping it leaves the `[dependencies]`
   snippet in `src/lib.rs.md` advertising the previous release.

   `[workspace.metadata.release]` in the root `Cargo.toml` sets `publish = false` and `push =
   false`, so `cargo release` never uploads anything and never pushes. Both remain deliberate
   manual steps.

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
