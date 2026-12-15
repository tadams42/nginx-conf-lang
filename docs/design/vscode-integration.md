# VS Code integration

The extension lives in its own repository,
[nginx-conf-lang-vscode](https://github.com/tadams42/nginx-conf-lang-vscode), together with the
design of everything on its side: the language contribution, grammar, editor defaults, commands,
status bar and settings (its `docs/design.md`). This document records what it needs from this
repository, and the decisions on this side that the extension depends on.

## What the extension relies on

- The language id `nginx`, lowercase (A15).
- One binary, `nginx-conf`, started as `nginx-conf lsp`. Formatting comes from the server, which
  calls the formatter library directly (A9).
- The custom requests and the `nginx/status` notification from
  [language-server.md](language-server.md), each announced through `experimental` capabilities so
  the extension can grey out what an older server lacks.
- The server settings from [language-server.md](language-server.md). The extension passes them
  through unchanged and declares every project key with a `null` default (A38).
- `nginx-conf-lang.toml.schema.json`, the settings file's schema, committed at the repository
  root and attached to releases, which the extension contributes through `tomlValidation`
  (D104). Even Better TOML takes only an absolute URL, so it names the pinned release's asset. The
  extension also bundles the pinned release's copy in the VSIX (D60), and a test there fails when
  one of its keys, converted to camelCase, isn't declared. No schema of the editor's settings is
  released any more (A134); until X3 the extension still fetches and uses the old
  `nginx-conf-lang.schema.json`.

The extension's id is `tadams42.nginx-conf-lang` (D59) and it needs VS Code 1.91 or newer (D61).
It is published to the VS Code Marketplace and Open VSX from v0.2.0, and its GitHub releases carry
the same VSIX files (A84).

## Shipping the binary (A10)

A release workflow (GitHub Actions, on a `v*` tag) builds the `nginx-conf` binary for each target and
attaches it to the GitHub release, together with `THIRD_PARTY_NOTICES.md`:

| VS Code target | Rust target                  | note                             |
| -------------- | ---------------------------- | -------------------------------- |
| `linux-x64`    | `x86_64-unknown-linux-musl`  | static, runs on any distro (D13) |
| `linux-arm64`  | `aarch64-unknown-linux-musl` | static                           |
| `alpine-x64`   | `x86_64-unknown-linux-musl`  | same binary                      |
| `alpine-arm64` | `aarch64-unknown-linux-musl` | same binary                      |
| `darwin-x64`   | `x86_64-apple-darwin`        |                                  |
| `darwin-arm64` | `aarch64-apple-darwin`       |                                  |
| `win32-x64`    | `x86_64-pc-windows-msvc`     |                                  |
| `win32-arm64`  | `aarch64-pc-windows-msvc`    | optional                         |

An optional target that fails to build is left out of the release, and the release notes say so;
every other target failing stops the release. The same targets are listed in the build matrix of
`.github/workflows/release.yml`, in `targets` of `crates/nginx-conf/about.toml`, and in the
extension's `scripts/targets.mjs`. Nothing checks that the four agree, so a change to one changes
all four.

Static musl builds matter more here than for most language servers. A main use case is editing
`/etc/nginx` on a server over Remote-SSH, where the extension and the server binary run on the
server, often an older distribution with an old glibc.

Each release asset is named after the version (without the `v`) and the Rust target, so the two
Linux rows and their Alpine twins share one archive (D52):

```text
nginx-conf-0.1.0-x86_64-unknown-linux-musl.tar.gz         .tar.gz on Linux and macOS
nginx-conf-0.1.0-x86_64-unknown-linux-musl.tar.gz.sha256  sha256sum output
nginx-conf-0.1.0-x86_64-pc-windows-msvc.zip               .zip on Windows
nginx-conf-lang.toml.schema.json
```

An archive holds one directory of the same name, with `nginx-conf` (`nginx-conf.exe`), `LICENSE`,
`README.md`, `THIRD_PARTY_NOTICES.md` (embedded documentation text) and `THIRD_PARTY_CRATES.md`
(the licences of the Rust crates linked in, from `cargo about`, committed, A73, A96). The VSIX carries both notice
files next to the binary. A tag with a `-` (`v0.1.0-rc.1`) is published as a
prerelease. The workflow refuses a tag that isn't `v` plus the Cargo version.

Each archive has a SHA-256 checksum next to it. The binary prints its version and commit with
`--version` on its first line: `nginx-conf 0.1.0 (1e14a266164e)`, the commit as 12 hex digits of `git rev-parse`
(D51). A build outside a git checkout prints the version alone.

The extension starts the server as `nginx-conf lsp`. `server.path` points at an `nginx-conf`
binary, and the extension adds the `lsp` argument itself.

## Versioning between the two repositories

- The extension pins an exact server version and bundles it. Users never mix versions unless they
  set `server.path`.
- The server reports its version in `InitializeResult.serverInfo`, in the same form as
  `--version` prints it: `0.2.0 (af4ba154f74f)`. With a custom `server.path`, the
  extension logs it and relies on `experimental` capabilities, not on version numbers.
- Custom request params and results are versioned by adding optional fields only. A breaking change
  gets a new method name (`nginx/simulateRequest2`), and the old one stays for a release.
