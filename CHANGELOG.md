## unreleased

## v0.3.0 (2026-12-15)

- breaking: the project settings file is `.nginx-conf-lang.toml` only. `nginx-conf-lang.toml`,
  `.nginx-conf-lang.json` and `nginx-conf-lang.json` are no longer read: rename the file, and
  convert a JSON one to TOML, with the keys in kebab-case. `--config` reads any path as TOML.
  `nginx-conf-lang.schema.json` is no longer released; `nginx-conf-lang.toml.schema.json` is the
  settings file's schema
- feat: every `.nginx-conf-lang.toml` in a workspace folder is read, and each one's directory is
  a scope of its own: its `roots`, or its own scan for `nginx.conf` with its `path-mappings`,
  decide where the roots below it are, and a file takes `format` and `diagnostics` from the
  nearest settings file above it. A repository holding several servers' configurations side by
  side gives each its own file and `/etc/nginx` mapping. `nginx-conf check` reads the settings
  files below the current directory the same way, unless `--root`, `--path-mapping`, `--config`
  or `--no-config` is given
- fix: `nginx-conf check` without `--root` ignored the `roots` setting of the project settings
  file and discovered roots by scanning instead, so a snippet named `nginx.conf` was checked as a
  root
- fix: the language server reports the commit it was built from in `serverInfo`, as
  `--version` does, so the extension's log shows it

## v0.2.0 (2026-12-14)

- breaking: the project settings file is now `nginx-conf-lang.toml` or `nginx-conf-lang.json`
  (either may start with a dot); `nginx-conf.json` is no longer read, rename it to
  `nginx-conf-lang.json`. The released schema is `nginx-conf-lang.schema.json` now
- feat: project settings in TOML, keys in kebab-case (`check-paths`, `format.indent-style`), with
  `nginx-conf-lang.toml.schema.json` for completion and validation in TOML editors
- feat: when one directory holds several settings files, TOML wins over JSON and the hidden name
  over the plain one; the editor marks each other one as ignored
- feat: a key spelled as the other format spells it (`indentStyle` in TOML) is reported instead
  of silently ignored

## v0.1.0 (2026-12-14)

The first release: a formatter, a language server and command-line checks for nginx
configuration files, in one executable. It is still work in progress: the request simulator
(`nginx-conf simulate`), pitfall lints, version diagnostics and include refactorings are not built
yet.

- feat: `nginx-conf fmt` formats files in place, from stdin, or checks them in CI with `--check`
  and `--diff`; indentation and line width are set by flags or by `nginx-conf.json`
- feat: `nginx-conf lsp`, a language server with formatting, diagnostics, quick fixes, completion
  of directive names and arguments, hover documentation, signature help, go to definition, find
  references, rename, workspace symbols, document links, outline, folding and semantic highlighting
- feat: the include graph is followed from the root `nginx.conf` (or the `roots` setting), so each
  file is checked in the context it is included in; `pathMappings` maps a deployed directory such
  as `/etc/nginx` to the one in the repository
- feat: diagnostics for syntax errors, unknown directives, wrong context, argument count, invalid
  values, duplicates, unknown variables and named locations, and missing or cyclic includes;
  `# nginx-conf: allow(code)` comments silence them in place
- feat: `nginx-conf check` reports the same diagnostics without an editor, as text, as JSON
  (`--format json`, one object with `diagnostics` and `skipped`) or as GitHub Actions annotations
  (`--format github`)
- feat: `check PATH` checks a file in the context its root gives it, as the editor does; only
  `--root` makes a file a root regardless of what it holds
- feat: a directive database covering nginx OSS up to 1.31.11, `lua-nginx-module` and
  `headers-more-nginx-module`
- feat: `nginx-conf.json` project settings, shared by the editor, `fmt` and `check`, with a JSON
  schema for editors

Changes for anyone who used a 0.1.0 release candidate:

- feat!: the default indentation is 4 spaces, not 2, so `fmt --check` flags files formatted with
  the old default; set `format.indentWidth` to 2 to keep it
- fix: a directive that fits on its own line but not at the column of the run it is aligned with
  now leaves the run, so `fmt --check` may flag files formatted earlier
- fix: quoted arguments the author put on separate lines stay one per line
- feat: a file the editor claims by name but that isn't nginx configuration (an Apache vhost in
  `sites-available`) gets no diagnostics, formatting or highlighting
