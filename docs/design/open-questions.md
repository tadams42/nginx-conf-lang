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

L6 was settled the same day: the server and the CLI read `nginx-conf.json` (A38), renamed
`nginx-conf-lang.toml` or `nginx-conf-lang.json` on 2026-12-14 (A127).

**L7. Per-root overrides in the project settings file.** A monorepo holding configs for nginx 1.24 servers
and 1.27 servers can't set `version` per root yet. A possible shape is
`"overrides": [{ "roots": ["legacy/nginx.conf"], "version": "1.24" }]`. Left out until someone
needs it. Mostly answered since A133: configurations for different nginx versions in separate
directories get a settings file, and so a `version`, each. Still open for roots sharing a
directory.

L8 was settled on 2026-12-11: a byte order mark is an error, since nginx rejects the file (A39).

L9 was settled on 2026-12-15: every settings file is read, each one's directory a scope of its own
(A133), and the file is `.nginx-conf-lang.toml` only (A132). The proposal, with the reasoning for
each part, is the prompt of S24 in [implementation-plan.md](implementation-plan.md).

## Data and project

P1 to P3 were settled on 2026-12-10: the nginx.org docs are 2-clause BSD (D14), settings use the
`nginx-conf-lang.*` prefix (A36), and forks get only the data-model hook (A37).
