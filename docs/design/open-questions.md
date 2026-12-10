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

**L6. A settings file in the workspace.** `nginx-conf check --config <FILE>` reads settings from a
JSON file with the editor settings' schema, so CI and the editor can share them. Should the language
server also pick up such a file by itself (for example `nginx-conf.json` next to the root
`nginx.conf`, or in the workspace root), with editor settings overriding it? That would put
`roots`, `pathMappings` and `version` in the repository instead of in each developer's editor
settings, at the cost of a second place to look for configuration. Current choice: no file, the
CLI flag only.

## Data and project

P1 to P3 were settled on 2026-12-10: the nginx.org docs are 2-clause BSD (D14), settings use the
`nginx-conf-lang.*` prefix (A36), and forks get only the data-model hook (A37).
