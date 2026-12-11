# VS Code integration

The extension lives in its own repository. This document records what it needs from this
repository, and the decisions on this side that the extension depends on.

## Prior art and what to borrow

rust-analyzer's extension is the model for the parts that matter: platform-specific VSIX with a
bundled server, a `server.path` override, settings sent to the server, custom requests announced
through `experimental` capabilities, and a status bar item. Most of the rest (its many commands,
its debugger integration, its `cargo` integration) has no counterpart here.

`cargo fmt` is a weaker model. rustfmt runs as a separate process through rust-analyzer, which
here is the language server calling the formatter library directly (A9). So the extension starts
one binary, `nginx-conf lsp`. The same binary's `fmt` subcommand covers terminals, CI and
pre-commit ([cli.md](cli.md), and [formatter.md](formatter.md) for the pre-commit hook).

Existing nginx extensions (shanoor's `vscode-nginx`, `vscode-nginx-conf-hint`, the
`nginx-language-server` Python project) are worth reading for their file associations and
grammars, and as a list of what users already expect.

## What the extension contributes

### Language

```jsonc
"languages": [{
  "id": "nginx",                                   // A15: lowercase
  "aliases": ["Nginx", "nginx"],
  "filenames": ["nginx.conf", "mime.types", "fastcgi_params", "fastcgi.conf",
                "scgi_params", "uwsgi_params", "proxy_params"],
  "filenamePatterns": ["**/nginx/**/*.conf", "**/sites-available/*", "**/sites-enabled/*",
                       "**/conf.d/*.conf", "**/snippets/*.conf", "*.nginx", "*.nginxconf",
                       "**/nginx/**/*.template"],
  "configuration": "./language-configuration.json"
}]
```

Plain `*.conf` is not claimed: too many other formats use it. Users add their own
`files.associations`, and the README shows how.

The `NGINX` (uppercase) id used by older grammar extensions is a different language to VS Code. If
one of them is installed, both may try to own the same files. The extension README tells users to
uninstall the others. Detecting them and showing a one-time notice is cheap and worth doing.

### Grammar

A TextMate grammar (`source.nginx`) for colouring before the server is running and in places the
server doesn't cover (diff views, hovers, Markdown code blocks).

- Keep it generic: any word at statement start is a directive name. Don't list directives in the
  grammar. The server's semantic tokens tell known from unknown names, and one list is easier to
  keep current than two.
- Embed Lua in `*_by_lua_block` bodies through `embeddedLanguages` (`"meta.embedded.block.lua":
"lua"`). VS Code ships a Lua grammar, so Lua bodies get highlighting with no extra work.
- Also register the grammar for `nginx` fenced code blocks in Markdown (injection grammar), since
  hover text from the server uses it.

### `language-configuration.json`

- line comment `#`
- brackets `{}` and auto-closing pairs `{}`, `""`, `''`
- `indentationRules`: increase after a line ending in `{`, decrease on a line starting with `}`
- `wordPattern` that includes `$` and `@` prefixes and `_`, so double-click, hover and completion
  see `$request_uri` and `@fallback` as one word

### Editor defaults

Through `configurationDefaults`, so typing matches what the formatter will produce:

```jsonc
"[nginx]": {
  "editor.tabSize": 2,
  "editor.insertSpaces": true,
  "editor.detectIndentation": false,
  "editor.rulers": [100],
  "editor.defaultFormatter": "<publisher>.<extension-name>"
}
```

### Commands

| command                      | calls                   | shows                                                                                                                                                         |
| ---------------------------- | ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Restart server               | -                       | -                                                                                                                                                             |
| Show syntax tree             | `nginx/syntaxTree`      | read-only virtual document, refreshed on edit                                                                                                                 |
| Show resolved configuration  | `nginx/resolvedConfig`  | virtual document (`nginx-resolved:` scheme). Ctrl+click on a `# --- from` marker opens the source                                                             |
| Simulate request…            | `nginx/simulateRequest` | input box for a URL (`https://host/path`), then jumps to the chosen `location` and prints the trace in an output channel. Later a webview with the full trace |
| Show roots and include graph | `nginx/roots`           | tree view in the explorer side bar                                                                                                                            |
| Reload workspace             | `nginx/reloadWorkspace` | -                                                                                                                                                             |

The extension checks `experimental` capabilities before enabling a command, so an older server
greys out commands it doesn't support instead of failing.

### Status bar

Fed by the `nginx/status` notification: the root and context of the active file
(`nginx: nginx.conf › server`), a warning icon for orphans and roots with unresolved includes, and a
spinner while the workspace is loading.

### Settings

The extension exposes the server settings from [language-server.md](language-server.md) under
`nginx-conf-lang.*` and passes them through unchanged. Every project key that can also be set in
`nginx-conf.json` is declared with a `null` default, so the server can tell "not set" from
"set to the default" and let the project file win (A38). The extension also contributes
`jsonValidation` for `nginx-conf.json` with the schema from this repository. Its own settings:

| key                               | meaning                                    |
| --------------------------------- | ------------------------------------------ |
| `nginx-conf-lang.server.path`     | use this binary instead of the bundled one |
| `nginx-conf-lang.server.extraEnv` | environment for the server (log level)     |
| `nginx-conf-lang.trace.server`    | standard LSP trace setting                 |

## Shipping the binary (A10)

### This repository's side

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

Static musl builds matter more here than for most language servers. A main use case is editing
`/etc/nginx` on a server over Remote-SSH, where the extension and the server binary run on the
server, often an older distribution with an old glibc.

Each archive has a SHA-256 checksum next to it. The binary prints its version and commit with
`--version`.

The extension starts the server as `nginx-conf lsp`. `server.path` points at an `nginx-conf`
binary, and the extension adds the `lsp` argument itself.

### The extension's side

Its CI downloads the release assets of a pinned server version, packages one VSIX per target
(`vsce package --target <target>`), and publishes to both the VS Code Marketplace and Open VSX
(VSCodium, Cursor, Gitpod). A VSIX without a binary for other platforms requires `server.path`.

The extension's `extensionKind` is `["workspace"]`, so on Remote-SSH, WSL and dev containers it runs
on the remote side, next to the files.

## Versioning between the two repositories

- The extension pins an exact server version and bundles it. Users never mix versions unless they
  set `server.path`.
- The server reports its version in `InitializeResult.serverInfo`. With a custom `server.path`, the
  extension logs it and relies on `experimental` capabilities, not on version numbers.
- Custom request params and results are versioned by adding optional fields only. A breaking change
  gets a new method name (`nginx/simulateRequest2`), and the old one stays for a release.

## Other editors

Nothing above is VS Code-only on the server side. The server README should carry copy-paste setups
for Neovim (`nvim-lspconfig`), Helix (`languages.toml`, with `nginx-conf fmt -` as the external
formatter or the LSP formatter), Zed and Emacs (`eglot`). Custom requests are optional extras there.
