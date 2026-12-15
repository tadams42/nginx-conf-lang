# Command line

Everything ships as one executable, `nginx-conf`, with subcommands (A31). The same pattern is used
by `ruff` (`check`, `format`, `server`), `taplo` (`fmt`, `lsp`) and `deno` (`fmt`, `lsp`).

```text
nginx-conf lsp                 language server over stdio (what editors start)
nginx-conf fmt [PATH]...       format files, or stdin to stdout
nginx-conf check [PATH]...     report diagnostics, for CI
nginx-conf simulate URL        show which server and location handle a request
nginx-conf help [COMMAND]
nginx-conf --version
```

Running `nginx-conf` with no subcommand prints help and exits with code 2. It never starts the
language server implicitly, so a bare run in a terminal doesn't sit waiting for LSP messages on
stdin.

Why one binary:

- one build and one release asset per target, and the VSIX bundles one file
- the formatter in the editor and on the command line are the same version by construction
- one tool to install and put on `PATH`
- `check` and `simulate` reuse the analysis the language server already runs

The cost is that people who only want the formatter also download the language server code, a few
megabytes at most.

## `nginx-conf lsp`

Speaks LSP over stdio. It takes no options apart from `--log-file <PATH>`. Settings come from the
editor ([language-server.md](language-server.md)). Logging goes to stderr unless redirected, with
the level set by `NGINX_CONF_LOG`.

## `nginx-conf fmt`

The formatter. Options, exit codes and file discovery are in [formatter.md](formatter.md#command-line).
Only `--indent-style`, `--indent-width` and `--line-width` change the output. They override the
`format` keys of the project settings file (A78).

## `nginx-conf check`

Runs the language server's diagnostics without an editor:

```text
nginx-conf check [OPTIONS] [PATH]...

  PATH                 files to check, in the context a root reaching them gives (A122).
                       Without PATH, every file the roots reach is checked
  --root <FILE>        a main config file, whatever it holds; repeatable. Without --root,
                       roots are discovered from the current directory exactly as in the
                       editor (workspace-model.md), settings files below it included
  --nginx-version <V>  target nginx version (the `version` setting)
  --path-mapping <DEPLOYED=LOCAL>
                       repeatable, the `pathMappings` setting; no settings files below the
                       current directory are looked for then
  --config <FILE>      use this settings file (TOML, any name) for everything instead of
                       discovering any
  --no-config          ignore every settings file
  --format <human|json|github>
                       `github` prints GitHub Actions annotations
  --deny <SEVERITY>    lowest severity that fails the run (default: error)
```

Exit codes: `0` nothing at or above the `--deny` severity, `1` diagnostics found, `2` usage or I/O
error. In-file `# nginx-conf: allow(...)` comments apply as in the editor.

Which roots: a `--root` is always one, its context `main`, even when it is a snippet such as
`conf.d/site.conf` (A113), and nothing is discovered then. Without `--root` the roots come from
the same scopes the editor builds (A139, [workspace-model.md](workspace-model.md#roots)): the
current directory's, whose settings file is found walking up from it (D56), and that of each
settings file below it, which the walk that scans for `nginx.conf` finds (respecting
`.gitignore`). In each, the `roots` setting decides, else the scan of the scope for `nginx.conf`
files, which doesn't enter a nested scope; and the walk up from each `PATH`, which stops at the top
of its scope. So `check` run at the top of a repository holding several servers' configurations,
each with its own settings file, checks each as it is checked from inside its directory.
`--root` and `--path-mapping` describe one configuration, so they turn the settings files below
off and the current directory's scope is the only one; `--config` uses one file for everything, as
in `fmt`, and `--no-config` none. When there is neither `PATH` nor a root, or a
`PATH` or root is no file, can't be read or isn't UTF-8, `check` exits with `2` (A65's
`PATH: error: message`).

What is checked: without `PATH`, every file the roots reach, and nothing else (A112). A `PATH` is
checked as the editor checks the file once it is opened (A122), so a git hook can pass the files a
commit changes:

- a root reaching it gives its context, and only its own diagnostics are printed, with what the
  root's include graph found (`include-not-found`, `root-unmapped`, `mapping-assumed`), which says
  which checks the root goes without: a snippet `conf.d/site.conf` is checked inside the `server`
  its root includes it in;
- a `PATH` that is a root, or that no root reaches but whose own top level is `main` (by its pragma
  or its contents, `events` or `http`), is a root, and every file it reaches is checked;
- one no root reaches is checked alone, in the context of its pragma, its template suffix or its
  contents ([workspace-model.md](workspace-model.md#orphans)), its includes not followed.

A file
no root reaches is not checked: the editor checks such a file alone, in its inferred context,
once it is opened, but in CI a wrong inference would only be noise. When the roots are discovered,
though, the files under the current directory that the editor would take for nginx configuration
(the VS Code extension's file name patterns) and that no root reaches are named, in one line, so
that a config `check` doesn't see isn't mistaken for a clean one (A121). A file that doesn't look
like nginx configuration ([workspace-model.md](workspace-model.md#files-that-arent-nginx-a125)) is
left out of that line; given as `PATH`, it is named there instead of being checked (A125).

What is printed: errors and warnings, and information and hints only when `--deny` is lowered to
them (A111). `root-unmapped` and `mapping-assumed` are printed whatever `--deny` is, since they
say which files and checks a root goes without and how its includes were found (A121); they fail
the run only when `--deny` reaches their severity, as before. The diagnostics are the editor's, from the same library code, sorted by file and
position, files shown relative to the current directory (D92):

- `human`: one line each, `PATH:LINE:COLUMN: severity[code]: message`, with what the related
  places add folded into the message, as for an editor without related information. Line and
  column count from 1, the column in characters, as `fmt`'s messages do. A count of what was
  printed (`2 errors, 1 warning`) goes to stderr, so stdout stays one diagnostic per line. The
  files not checked go to stderr before it, each with why:
  `2 files were not checked: a (no root reaches it), b (doesn't look like nginx configuration)`.
- `json`: one object: `diagnostics`, an array of objects with `file`, `line`, `column`,
  `endLine`, `endColumn`, `severity` (`error`, `warning`, `info`, `hint`), `code`, `message`, and
  `related`, a list of objects with the same position keys and a `message`; and `skipped`, the
  files not checked, objects with `file`, as shown, and `reason`, `unreached` or `foreign`.
  Nothing on stderr.
- `github`: one workflow command each, `::error`, `::warning`, or `::notice` for information and
  hints, with `file`, `line`, `col`, `endLine`, `endColumn` and the title `nginx-conf <code>`,
  and the files not checked as one `::notice` without a file. The
  files are relative to `$GITHUB_WORKSPACE` when it is set, as GitHub resolves them there, so a
  step with another `working-directory` keeps its annotations.

Each scope has its settings (D113, which replaced D93's one object for the run): its settings
file's, with `--nginx-version` over them. `--root`, `--path-mapping`, `--config` and `--no-config`
leave the current directory's scope the only one, its settings file's with the flags over it. A root
is checked under its scope's settings, and each file's diagnostics are filtered and graded under its
own scope's (A137); a file outside every scope, included from above the current directory, takes the
current directory's. The local side of `--path-mapping` is relative to the current directory; the
deployed side must be absolute, or `check` exits with `2`. A settings file with errors, the current
directory's or a nested one, stops the run: its errors are printed at their positions, as `fmt`
prints them, and `check` exits with `2` (D114). A `roots` entry inside a nested scope is ignored
without a word, as other warnings of a settings file are (D101, D115).

`check` and `simulate` read the same settings file the editor uses (`.nginx-conf-lang.toml`, A38,
A132, [language-server.md](language-server.md#project-settings-file-a38)), so CI and the editor
agree without extra flags. Without `--config`, they look in the current directory and then walk up
to the filesystem root or the enclosing git repository root, whichever comes first, and `check`
also reads every settings file below the current directory. `--config`
reads any path as TOML (D109). Command-line flags override the file.

## `nginx-conf simulate`

```text
nginx-conf simulate [OPTIONS] URL

  URL                  https://api.example.com/v1/users/42?x=1. Scheme gives the default port
  --root <FILE>        root config (discovered if omitted; ambiguity is an error)
  --address <IP>       local address the request arrived on (default: matches any)
  --port <N>           overrides the port from the URL
  --method <METHOD>    default GET
  --format <human|json>
```

Prints the chosen `server` and `location` with file and line, the captures, and the decision trace.
The JSON output is the `nginx/simulateRequest` result ([language-server.md](language-server.md)).

## Licence notice

The binary embeds documentation text from nginx.org, which is under the 2-clause BSD licence
(checked on 2026-12-11, © 2002-2021 Igor Sysoev, © 2011-2026 Nginx, Inc.). Redistribution in binary
form must reproduce the copyright notice. Release archives and the VSIX therefore include a
`THIRD_PARTY_NOTICES.md`, and `nginx-conf --version --verbose` prints the notices as well. Embedded
third-party module docs (lua-nginx-module, headers-more, ...) get entries there when they are added.

The binary also links Rust crates under MIT, Apache-2.0 and Unicode-3.0, whose licences ask for the
same. They are listed in `THIRD_PARTY_CRATES.md`, which `cargo about` generates from
`crates/nginx-conf/about.toml` (A73). The file is committed at the repository root and embedded in
the binary, so `cargo build` needs neither `cargo about` nor the network (A96). Release archives
and the VSIX include it next to `THIRD_PARTY_NOTICES.md`. CI regenerates it and fails when the
committed file differs, or when a dependency's licence isn't one `about.toml` accepts.

```text
$ nginx-conf --version
nginx-conf 0.1.0 (1e14a266164e)
nginx 0.1.0 to 1.31.11
```

The second line is the range of nginx releases the embedded directive database covers (A97).
`--version --verbose` prints the same two lines, then `THIRD_PARTY_NOTICES.md`, then
`THIRD_PARTY_CRATES.md`. `--verbose` without `--version` is a usage error. `nginx-conf fmt -V`
(`--version`) prints the same two lines (A105).
