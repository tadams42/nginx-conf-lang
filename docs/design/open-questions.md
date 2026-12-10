# Open questions

I picked these defaults without asking, because each one has a reasonable answer. Each would be
cheap to change now and annoying to change after a release. They are ordered with the most
consequential first within each section.

## Formatter

All formatter questions (F1 to F10) were settled in a second interview round on 2026-12-10. The
answers are rows A21 to A30 in the [decision log](README.md#decision-log) and are written into
[formatter.md](formatter.md).

## Language server

**L1. Suppression comments.** Should diagnostics be suppressible inline, for example
`# nginx-conf-ls: allow(unknown-directive)` on the line above? Needed once pitfall lints exist
(a deliberate `if` in a location), less so for correctness diagnostics.

**L2. Context pragma for orphans.** A first-line comment such as `# nginx-conf-ls: context=server`
would settle the context of a snippet that no root reaches, without a `roots` setting. Cheap to
add, but it's one more thing to learn.

**L3. Missing files referenced by path arguments.** Should `ssl_certificate /etc/ssl/x.pem` warn
when the file doesn't exist (after path mappings)? Useful on a server over Remote-SSH, noise in a
repository that doesn't hold certificates. Current choice: off by default, setting to turn on.

**L4. Completion with several contexts.** [workspace-model.md](workspace-model.md) offers
directives valid in all contexts first, then the rest. An alternative is to offer only the
intersection.

**L5. `nginx-conf-ls simulate` on the command line.** Cheap once the logic exists, but it puts a
second CLI tool inside the language server binary. The alternative is a third binary
(`nginx-conf-check`?), which is more to ship.

## Data and project

**P1. Licence of the nginx.org docs content.** Must be verified before the scraper is written. If
the terms don't allow redistribution in a binary, hover falls back to the syntax/default/context
lines plus a link to nginx.org, with no prose.

**P2. Settings namespace.** `nginx-conf-lang.*` follows the repository name. The extension's
marketplace name might suggest something shorter (`nginx.*` is likely to collide with other
extensions).

**P3. Forks.** Angie and freenginx were left out of scope (A2). The `source` field keeps the door
open. Angie in particular adds many directives, and its users would otherwise see
`unknown-directive` on valid configs. A per-workspace `flavor` setting would be the switch.
