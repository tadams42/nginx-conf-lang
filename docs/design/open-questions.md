# Open questions

I picked these defaults without asking, because each one has a reasonable answer. Each would be
cheap to change now and annoying to change after a release, especially the formatter ones: every
formatter change rewrites users' files. They are ordered with the most consequential first.

## Formatter

**F1. Continuation indent of wrapped directives.** Rule 16 puts continuation lines one level (2
spaces) deeper than the directive. With alignment, the first argument sits at the run's value
column, so continuations start left of it:

```nginx
    listen      80;
    server_name example.com
      www.example.com;
```

The alternative is to indent continuations to the value column (`server_name` arguments stacked in
one column). That looks tidier, but a long name pushes continuations far right and makes re-alignment
churn bigger. Current choice: one level.

**F2. Does a wrapped directive take part in its run?** Current choice: yes, its name counts like any
other. The alternative is to treat a wrapped directive as a run boundary, like a block.

**F3. Trailing comments in a run.** Should trailing comments of a run also line up in a column?
Current choice: no, one space. This follows from "values are aligned" only loosely, and aligned
trailing comments cause large diffs.

**F4. Overlong trailing comments.** Rule 28 moves a trailing comment above its directive when the
unaligned line would exceed 100. The width test ignores alignment so that formatting stays
idempotent, which means a line can still exceed 100 because of alignment padding. The alternatives
are to never move trailing comments (simpler, breaks the 100-column promise more often), or to
keep a moved comment attached to its directive so it doesn't end the run (keeps alignment intact,
but "a comment line ends a run" then gets an exception).

**F5. Blank lines around blocks.** Current choice: keep the author's zero or one blank line. A more
opinionated rule would force one blank line between sibling blocks (`server`, `location`) and
between a run of simple directives and a block.

**F6. `#text` → `# text`.** Rule 30 inserts the space for letters and digits. That also turns
`#listen 80;` into `# listen 80;`, which some people use to tell "disabled code" from prose. Keep?

**F7. `# nginx-conf-fmt: off/on` escape hatch.** Most opinionated formatters have one (rustfmt's
`#[rustfmt::skip]`, Black's `# fmt: off`). Without it, a hand-aligned table in a comment that the
classifier misreads as prose has no way out. Current choice: keep it.

**F8. Empty blocks.** `events {}` on one line (current choice), or always `{` and `}` on separate
lines.

**F9. Line endings.** Current choice: follow the file. The opinionated alternative is always LF.

**F10. Overlong block headers.** Wrapping rules 15 and 16 cover directives that end in `;`. A long
`location ~* "...long regex..." {` or `if ($http_user_agent ~* "...") {` has no sensible break
point. One argument per line would split an `if` condition into `($a`, `~*` and `"..."` on separate
lines, which nginx accepts but no one wants to read. Current choice: block headers never wrap and
may exceed 100.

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
