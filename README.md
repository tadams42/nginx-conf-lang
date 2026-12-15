# nginx-conf-lang

A language server, a formatter and command-line checks for Nginx configuration files, all in one
executable, `nginx-conf`:

```text
nginx-conf lsp                 language server over stdio (what editors start)
nginx-conf fmt [PATH]...       format files, or stdin to stdout
nginx-conf check [PATH]...     report diagnostics, for CI
nginx-conf simulate URL        show which server and location handle a request (not built yet)
```

It reads a configuration the way nginx does. It starts from the root `nginx.conf`, follows
`include`s (globs included), and checks each directive in the context it really ends up in, with a
database of every nginx directive and variable generated from the nginx.org documentation and the
nginx source code.

## Status

This is work in progress, but much of it already works well enough for daily use. The formatter
is complete, the editor features below all work, and `check` runs the editor's diagnostics in CI.
The request simulator, pitfall lints, version diagnostics and include refactorings are still to
come. The [roadmap](https://github.com/tadams42/nginx-conf-lang/blob/main/docs/design/roadmap.md)
lists what is done and what comes next. Settings and command-line options may still change between
releases, and [CHANGELOG.md](https://github.com/tadams42/nginx-conf-lang/blob/main/CHANGELOG.md) says when they do.

## Features

**Formatter** (`nginx-conf fmt`, and Format Document in the editor)

- consistent indentation and spacing, and aligned arguments in runs of similar directives
- long directives wrapped, and comments reflowed, to a configurable line width
- commented-out code, quoted strings and the Lua inside `*_by_lua_block` kept as written, only
  re-indented with their block; `# nginx-conf: fmt off` and `fmt on` keep a region as it is
- safe: it refuses to write output whose tokens or comment words differ from the input

**Editor** (any editor that speaks LSP, through `nginx-conf lsp`)

- diagnostics as you type: syntax errors, unknown directives, directives in the wrong context,
  wrong argument counts and invalid values, duplicates, unknown variables and named locations,
  missing or cyclic includes
- each file checked in the context its root includes it in, so a `conf.d/site.conf` snippet is
  checked as the contents of the `server` or `http` block that includes it
- quick fixes for many of these
- completion of directive names and arguments: fixed values, parameters, variables, upstream and
  location names, file paths, status codes, headers and MIME types
- hover documentation for directives and variables, and signature help while typing arguments
- go to definition, find references and rename for variables, upstreams and named locations, and
  workspace symbols
- links on `include` and other file paths, outline, folding and semantic highlighting

**CI** (`nginx-conf check`)

- the same diagnostics as the editor, from the same code, with no editor running
- output as plain text, JSON, or GitHub Actions annotations on the changed lines
- a non-zero exit code when anything at or above a chosen severity is found

**Coverage**

- every directive and variable of nginx OSS up to 1.31.11, with the version each one appeared in
- the third-party modules `lua-nginx-module` (OpenResty) and `headers-more-nginx-module`
- Docker image templates (`*.template`, `*.stream-template`), whose `${VAR}` placeholders are not
  reported as errors

## Installing

### VS Code

The [nginx-conf-lang-vscode](https://github.com/tadams42/nginx-conf-lang-vscode) extension bundles
the `nginx-conf` binary, so there is nothing else to install. Its README describes how to install
it and which files it handles.

### The binary

Each [GitHub release](https://github.com/tadams42/nginx-conf-lang/releases) has an archive for each
platform. Each archive holds the binary along with its licences:

| platform            | archive                                         |
| ------------------- | ----------------------------------------------- |
| Linux x86-64        | `nginx-conf-VERSION-x86_64-unknown-linux-musl`  |
| Linux ARM64         | `nginx-conf-VERSION-aarch64-unknown-linux-musl` |
| macOS Intel         | `nginx-conf-VERSION-x86_64-apple-darwin`        |
| macOS Apple silicon | `nginx-conf-VERSION-aarch64-apple-darwin`       |
| Windows x86-64      | `nginx-conf-VERSION-x86_64-pc-windows-msvc`     |
| Windows ARM64       | `nginx-conf-VERSION-aarch64-pc-windows-msvc`    |

The Linux binaries are static, so they run on any distribution, Alpine included. Unpack the
archive and put `nginx-conf` somewhere on your `PATH`. Each archive has a `.sha256` file beside it:

```sh
sha256sum -c nginx-conf-0.1.0-x86_64-unknown-linux-musl.tar.gz.sha256
tar xzf nginx-conf-0.1.0-x86_64-unknown-linux-musl.tar.gz
install nginx-conf-0.1.0-x86_64-unknown-linux-musl/nginx-conf ~/.local/bin/
```

To build from source instead, with a Rust toolchain installed (the repository uses SHA-256 object
IDs, which `cargo install --git` can't fetch, so clone it with `git`):

```sh
git clone https://github.com/tadams42/nginx-conf-lang
cargo install --locked --path nginx-conf-lang/crates/nginx-conf
```

### Other editors

Configure your editor to start `nginx-conf lsp` for nginx files. The server talks over stdio and
needs no arguments. `--log-file PATH` writes its log to a file, and the `NGINX_CONF_LOG`
environment variable sets the log level (`NGINX_CONF_LOG=debug`).

## Usage

### Formatting

```sh
nginx-conf fmt nginx.conf conf.d       # format in place; directories are searched
nginx-conf fmt --check deploy/nginx    # list the files that would change, exit 1 if any
nginx-conf fmt --diff deploy/nginx     # show what would change, exit 1 if anything would
nginx-conf fmt < site.conf             # stdin to stdout, as editors and pipelines use it
```

Directories are searched for `nginx.conf`, `*.conf`, `*.nginx`, `*.conf.template` and the files
of the usual layouts (`sites-available`, `sites-enabled`, `conf.d`, `snippets`), and `.gitignore`
is respected. Anything else has to be named explicitly. The default style is 4 spaces of
indentation and a line width of 100. `--indent-style`, `--indent-width` and `--line-width` change
it, as do the `format` settings in the project settings file (below).

### Checking

```sh
nginx-conf check                         # every file the roots under this directory reach
nginx-conf check conf.d/site.conf        # one file, in the context its root gives it
nginx-conf check --root deploy/nginx.conf
nginx-conf check --format github --deny warning
```

Roots are found as the editor finds them: `nginx.conf` files under the current directory, or the
`roots` setting. `--root` names them on the command line instead. A file that no root reaches is
not checked, and `check` lists such files, so they don't look clean when they were never checked.
Exit codes: `0` nothing at or above the `--deny` severity (`error` by default), `1` diagnostics
found, `2` a usage or I/O error.

In GitHub Actions, `--format github` turns the diagnostics into annotations on the pull request:

```yaml
- run: nginx-conf check --format github
```

### Silencing a diagnostic

A comment on the line above a directive turns off diagnostics, by code, for that directive and,
if it is a block, for everything inside it. Placed before the first directive of a file, it
applies to the whole file:

```nginx
# set by a module the database doesn't know
# nginx-conf: allow(unknown-variable)
proxy_set_header X-Country $geoip2_country_code;
```

An `allow` that no longer suppresses anything is reported, so stale ones don't pile up.

The project settings file can turn diagnostics off for the whole project, or change their
severity.

## Project settings: `.nginx-conf-lang.toml`

Facts about a configuration belong in its repository, where the editor, `fmt` and `check` all read
them. Put a `.nginx-conf-lang.toml` at the top of the project:

```toml
#:schema https://raw.githubusercontent.com/tadams42/nginx-conf-lang/main/nginx-conf-lang.toml.schema.json

# the files nginx is started with; found automatically when not set
roots = ["deploy/nginx/nginx.conf"]
# the nginx version it targets: decides which directives exist
version = "1.26"
# third-party modules in use; all bundled ones when not set
modules = ["lua"]

# where the configuration is deployed, so absolute include paths resolve locally
[path-mappings]
"/etc/nginx" = "deploy/nginx"

[diagnostics]
disabled = ["unknown-variable"]

[format]
indent-style = "space"
indent-width = 4
line-width = 100
```

A repository holding several configurations side by side, such as backups of several servers,
gives each directory its own `.nginx-conf-lang.toml`. Every one is read: each covers the files
below it, its `roots` or its own scan for `nginx.conf` with its `path-mappings` deciding where the
roots there are, and a file takes its settings from the nearest one above it. `nginx-conf check`
run at the top reads them all, as the editor does.

That name is the only one read, and TOML the only format. The names v0.2.0 also read,
`nginx-conf-lang.toml`, `.nginx-conf-lang.json` and `nginx-conf-lang.json`, are not read any
more: rename the file, and convert a JSON one to TOML, with the keys in kebab-case
(`pathMappings` becomes `path-mappings`, `format.indentStyle` becomes `format.indent-style`).

The `#:schema` line gives completion and validation in editors that support schemas. Editor settings with the same names override the
file, except `format`, where the file wins so that the editor formats exactly as
`nginx-conf fmt` does in CI. Some keys in the schema (`lints`, `extra-directives`) belong to
features that are not built yet.

## Documentation

- [docs/design](https://github.com/tadams42/nginx-conf-lang/blob/main/docs/design/README.md): how
  everything works and why, with the decision log
- [CHANGELOG.md](https://github.com/tadams42/nginx-conf-lang/blob/main/CHANGELOG.md): what changed in each release
- [docs/development_notes.md](https://github.com/tadams42/nginx-conf-lang/blob/main/docs/development_notes.md): building, testing and releasing

## License

[MIT](LICENSE). The directive documentation embedded in the binary comes from nginx.org, under its
own licence. `nginx-conf --version --verbose` prints the notices of everything the binary embeds.
