# Open questions

I picked these defaults without asking, because each one has a reasonable answer. Each would be
cheap to change now and annoying to change after a release. They are ordered with the most
consequential first within each section.

## Formatter

All formatter questions (F1 to F10) were settled in a second interview round on 2026-12-10. The
answers are rows A21 to A30 in the [decision log](README.md#decision-log) and are written into
[formatter.md](formatter.md).

## Language server

L1 to L5 were settled on 2026-12-10, see A31 to A35 in the [decision log](README.md#decision-log).

L6 was settled the same day: the server and the CLI read `nginx-conf.json` (A38).

**L7. Per-root overrides in `nginx-conf.json`.** A monorepo holding configs for nginx 1.24 servers
and 1.27 servers can't set `version` per root yet. A possible shape is
`"overrides": [{ "roots": ["legacy/nginx.conf"], "version": "1.24" }]`. Left out until someone
needs it.

**L8. Severity of the `bom` diagnostic.** [language-server.md](language-server.md) makes a byte
order mark a warning, but nginx rejects such a file: the BOM becomes part of the first directive
name, which is then unknown (an oracle case in `tests/oracle/lexical.toml` confirms it). An error
matches what `nginx -t` would say. The lexer leaves the choice to the server (D18).

## Data and project

P1 to P3 were settled on 2026-12-10: the nginx.org docs are 2-clause BSD (D14), settings use the
`nginx-conf-lang.*` prefix (A36), and forks get only the data-model hook (A37).
