# Design

Plans for `nginx-conf`, a single executable with a language server (`nginx-conf lsp`), a formatter
(`nginx-conf fmt`) and command-line checks (`nginx-conf check`, `nginx-conf simulate`), built on
the shared library `nginx-conf-lang`. Implementation follows
[implementation-plan.md](implementation-plan.md), whose session table shows what exists. These
documents are the starting point for implementation, and they record why each choice was made so
that later changes can be argued against the original reasoning instead of guessed at.

| document                                         | covers                                                         |
| ------------------------------------------------ | -------------------------------------------------------------- |
| [architecture.md](architecture.md)               | crate and module layout, data flow, threading, testing         |
| [syntax.md](syntax.md)                           | nginx lexical rules, lossless CST, error recovery              |
| [directive-db.md](directive-db.md)               | directive/variable knowledge base, where its data comes from   |
| [workspace-model.md](workspace-model.md)         | roots, include graph, how a file learns its context            |
| [language-server.md](language-server.md)         | every LSP feature, diagnostics, custom requests                |
| [formatter.md](formatter.md)                     | exact formatting rules, comment reflow, CLI                    |
| [cli.md](cli.md)                                 | the `nginx-conf` executable and its subcommands                |
| [vscode-integration.md](vscode-integration.md)   | what the separate VS Code extension needs from this repo       |
| [roadmap.md](roadmap.md)                         | milestones in implementation order                             |
| [implementation-plan.md](implementation-plan.md) | sessions, order, verification, opening prompt for each session |
| [open-questions.md](open-questions.md)           | defaults picked without asking, still open to change           |
| [landscape.md](landscape.md)                     | existing nginx tooling compared, what was adopted from it      |

## Decision log

"Asked" rows were settled in the design interview on 2026-12-10 (A21 to A30 in a second round on
formatter details, A31 to A38 in a third round on the language server and the project, A39 to
A45 later as noted in the rows). "Default" rows were picked by the author of these docs because
they have a conventional answer. They are listed so they can be overruled; the reasoning is in
the linked document, and the ones most worth a second look are repeated in
[open-questions.md](open-questions.md).

### Asked

| #    | topic                                | decision                                                                                                                                                              |
| ---- | ------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A1   | file context                         | Auto-discover root `nginx.conf`, walk the include graph, `roots` setting overrides, inference for orphans                                                             |
| A2   | directive coverage                   | All nginx OSS modules plus popular third-party modules. NGINX Plus and forks are out of scope for now                                                                 |
| A3   | comment width                        | Guarded paragraph reflow to 100 columns. Commented-out code and preformatted blocks are left alone (lists: A58, which paragraphs: A57)                                |
| A4   | directive width                      | Directives wrap at 100 columns too                                                                                                                                    |
| A5   | indentation                          | 4 spaces by default (2 until 2026-12-13, A118). No configuration until 2026-12-12, when indentation and line width became options (A76)                               |
| A6   | alignment                            | Values of consecutive directives are aligned into a column                                                                                                            |
| A7   | quotes                               | Preserved byte for byte                                                                                                                                               |
| A8   | gixy-style pitfall lints             | Framework designed now, lints shipped in a later milestone                                                                                                            |
| A9   | formatting in the editor             | The language server embeds the formatter (`textDocument/formatting`)                                                                                                  |
| A10  | binary distribution                  | Platform-specific VSIX with the server binary bundled, `server.path` override                                                                                         |
| A11  | running `nginx -t`                   | No. Revisited 2026-12-12 (gmm-nginx-vscode runs it and follows logs): still not worth it. If it comes back, it belongs in the extension                               |
| A12  | alignment outliers                   | Pure alignment to the longest name in a run, no cap                                                                                                                   |
| A13  | LSP framework                        | `lsp-server` + `lsp-types` (synchronous, rust-analyzer's crate)                                                                                                       |
| A14  | directive data source                | `xtask` scrapes nginx.org XML docs, cross-checks nginx C sources, TOML overlays for the rest                                                                          |
| A15  | VS Code language id                  | `nginx` (lowercase)                                                                                                                                                   |
| A16  | extra features                       | Request router simulator, resolved-config view, effective-value hover, syntax tree view                                                                               |
| A17  | crate split                          | One library with modules, plus an `xtask` crate                                                                                                                       |
| A18  | nginx version awareness              | Per-directive since/deprecated data and a target-version setting                                                                                                      |
| A19  | wrap style                           | First argument stays on the directive line, then one argument per line, one level deeper                                                                              |
| A20  | embedded Lua blocks                  | Body kept verbatim. Since 2026-12-12 shifted as a unit with its block (A79)                                                                                           |
| A21  | wrapped continuation indent          | One level (4 spaces) deeper than the directive, not the value column (F1)                                                                                             |
| A22  | wrapped directive in a run           | Takes part in the run like any directive (F2). Since A123 not one that fits with one space but not at the run's column                                                |
| A23  | trailing comments in a run           | Not aligned, one space before `#` (F3)                                                                                                                                |
| A24  | overlong trailing comment            | Never moved or reflowed. The line may exceed 100 (F4)                                                                                                                 |
| A25  | blank lines                          | Author's 0 or 1 kept, none after `{` or before `}` (F5, confirms D9)                                                                                                  |
| A26  | `#text` marker                       | Becomes `# text` everywhere, commented-out code included (F6)                                                                                                         |
| A27  | escape hatch                         | `# nginx-conf: fmt off` / `fmt on` kept (F7)                                                                                                                          |
| A28  | empty blocks                         | `events {}` on one line (F8)                                                                                                                                          |
| A29  | line endings                         | Follow the file (F9, confirms D8)                                                                                                                                     |
| A30  | overlong block headers               | Never wrapped (F10)                                                                                                                                                   |
| A31  | executables                          | One binary, `nginx-conf`, with `lsp`, `fmt`, `check`, `simulate` subcommands. A bare run prints help. The library stays a separate crate (L5)                         |
| A32  | suppression comments                 | `# nginx-conf: allow(code, ...)` above a statement (and its block), or before the first directive for the whole file (L1)                                             |
| A33  | context pragma                       | `# nginx-conf: context=server` declares an orphan file's context. Include sites win over it (L2)                                                                      |
| A34  | missing-path warnings                | Off by default, `checkPaths` setting turns them on (L3)                                                                                                               |
| A35  | completion with several contexts     | Directives valid in every context first, the rest after, labelled (L4)                                                                                                |
| A36  | settings prefix                      | `nginx-conf-lang.*` (P2)                                                                                                                                              |
| A37  | nginx forks                          | Data model keeps a `source` field and the `flavor` setting name is reserved. No fork data shipped (P3)                                                                |
| A38  | project settings file                | Server and CLI read the project settings file (A132) from the workspace folder top. Editor settings override it where set (L6). Was `nginx-conf.json`. Since A133 all |
| A39  | byte order mark                      | The `bom` diagnostic is an error, as nginx rejects the file. The formatter still keeps the BOM (rule 25) (L8, 2026-12-11)                                             |
| A40  | byte order mark lexing               | A `BOM` token, then normal lexing even where nginx reads a word (`\uFEFF# x`). Documented, as the `bom` error covers it (2026-12-11)                                  |
| A41  | `since` with backports               | First release of the newest unbroken run of releases that had it. Older sightings are reported (directive-db.md, 2026-12-11)                                          |
| A42  | njs, nginx-acme, nginx-otel          | Their `<appeared-in>` is `package_since`, never `since`: no nginx version warnings for them (directive-db.md, 2026-12-11)                                             |
| A43  | blocks without C sources             | `acme_issuer`, `oidc_provider`, `mgmt` open contexts of the set; `match`, `num_map`, `otel_exporter` are tables (directive-db.md, 2026-12-11)                         |
| A44  | facts no source states               | `arity`, `repeatable`, `inherit` stay unknown; nothing is built on a guess (directive-db.md, 2026-12-11)                                                              |
| A45  | third-party module data              | contexts, arity, kinds from the module's C sources (`draft-module`), prose from its README; C wins (directive-db.md, 2026-12-11)                                      |
| A46  | unclosed-block hint                  | Of the candidate blocks, the one whose dedented line comes first, even when nested in another candidate (syntax.md, 2026-12-11)                                       |
| A47  | distribution default configs         | Debian's and Ubuntu's vendored into the corpus; not Alpine's (aports states no licence) or Fedora's (MIT unconfirmed for its `nginx.conf`) (tests/corpus, 2026-12-11) |
| A48  | `repeatable` for custom handlers     | stays unknown for the directives whose handler doesn't say, with no overlays; duplicate checks skip them (directive-db.md, 2026-12-11)                                |
| A49  | docs/C disagreements                 | listed in `nginx-cross-check.txt`, settled by overlays; a test fails on an unsettled one, `gen-db` itself doesn't (directive-db.md, 2026-12-11)                       |
| A50  | settling overlays checked            | each `[settle]` overlay value is confirmed by an oracle case, except NGINX Plus, nginx-otel and deprecations (directive-db.md, 2026-12-11)                            |
| A51  | args without space between           | stay without space (`if ($a = "0") {`), and wrap as one unit (formatter.md rule 6, 2026-12-11)                                                                        |
| A52  | multi-line token in a directive      | the directive is never wrapped: one-line layout whatever its width (formatter.md rule 18, 2026-12-11)                                                                 |
| A53  | comment inside a directive           | after the name: arguments on the next line; before `;` or `{`: that alone on a line (formatter.md rule 29, 2026-12-11)                                                |
| A54  | whitespace after a Lua `{`           | dropped when nothing follows on that line; the safety net compares raw bodies without it (formatter.md rule 38, 2026-12-11)                                           |
| A55  | empty file                           | formats to nothing, or the BOM alone if it has one (formatter.md rule 21, 2026-12-11)                                                                                 |
| A56  | `fmt` reporting                      | output on stdout, messages on stderr; `-q` drops the `formatted` lines and the `--check` list, not the diff or stdin's output (formatter.md, 2026-12-11)              |
| A57  | comment reflow scope                 | only a paragraph with a line over 100 columns is rewrapped; shorter hand-wrapped lines are never joined (formatter.md rule 33, 2026-12-11)                            |
| A58  | lists in comments                    | reflowed like prose under A57, with a hanging indent under the item's text (formatter.md rules 31 and 33, 2026-12-11)                                                 |
| A59  | pre-commit                           | no pre-commit hook, `.pre-commit-hooks.yaml` or documented snippet: the CLI (`fmt` with files, `--check`) is the contract and hooks are left to users (2026-12-12)    |
| A60  | editor integrations                  | none here: no editor plugins, configs or setup snippets; the VS Code extension has its own repository (2026-12-12)                                                    |
| A61  | unclosed `fmt off` region            | ends with its last statement or comment, so trailing whitespace on its last line is dropped (formatter.md rule 36, 2026-12-12)                                        |
| A62  | line ending of a file                | taken from the first line break between tokens, not inside a quoted string, so a second run can't pick another (formatter.md rule 24, 2026-12-12)                     |
| A63  | comment after a name                 | a directive whose first argument is on the next line, after a comment, is left out of the alignment width (formatter.md rule 12, 2026-12-12)                          |
| A64  | marker of inline comments            | trailing comments and comments between arguments get `#text` to `# text` like own-line ones (formatter.md rule 30, 2026-12-12)                                        |
| A65  | errors without a position            | a file that can't be read or written, or isn't UTF-8, is reported as `PATH: error: message` (formatter.md, 2026-12-12)                                                |
| A66  | carriage return ending a file        | a `\r` ending a comment at the end of a file is dropped, even in a `fmt off` region, so the `\n` added doesn't form a CRLF (formatter.md rule 23, 2026-12-12)         |
| A67  | Docker templates                     | `*.template` files: an unknown variable is an envsubst placeholder with no value checks; the suffix sets the context (workspace-model.md, 2026-12-12)                 |
| A68  | more pitfall lints                   | six gixy-ng checks adopted; `add-header-dropped` becomes `inherit-dropped` for all array-replace directives (language-server.md, 2026-12-12)                          |
| A69  | unreachable locations                | `unreachable-location` warning from the simulator's location selection, provable cases only (language-server.md, M8, 2026-12-12)                                      |
| A70  | include refactorings                 | extract to include, inline include, `include` paths rewritten on file renames (`willRenameFiles`) (language-server.md, M6, 2026-12-12)                                |
| A71  | not planned                          | `codeDescription` links (a website to maintain), `check --fix` (unattended edits too risky), ReDoS check, CVE advisor (upkeep) (2026-12-12)                           |
| A72  | settings schema                      | rejects unknown keys and leaves out the editor-only ones, which it then flags; the server ignores them (language-server.md, 2026-12-12)                               |
| A73  | crate licences                       | release archives carry `THIRD_PARTY_CRATES.md`, generated by `cargo about`; CI checks the licences. Since S20 committed, not generated at release (A96) (cli.md)      |
| A75  | other web servers                    | nginx only. Caddy would be a separate project that copies this one's plumbing; Traefik is not planned (landscape.md, 2026-12-12)                                      |
| A74  | repository visibility                | public before X1 starts, so release assets and the schema URL need no token (implementation-plan.md, 2026-12-12)                                                      |
| A76  | formatter options                    | `indentStyle`, `indentWidth`, `lineWidth` (4 spaces, 100), nothing else. Ours stays, not prettier-plugin-nginx (formatter.md, 2026-12-12)                             |
| A77  | formatter option sources             | defaults, editor settings, then the settings file, which wins for `format.*`; editor `FormattingOptions` ignored (formatter.md, 2026-12-12)                           |
| A78  | `fmt` option flags                   | `--indent-style`, `--indent-width`, `--line-width` override the settings file; `--config`, `--no-config` (formatter.md, 2026-12-12)                                   |
| A79  | Lua bodies and indentation           | shifted as a unit to the block's content indentation; the Lua itself is never reformatted (formatter.md rule 38, 2026-12-12)                                          |
| A80  | when formatter options land          | first in M4: S19 loads `nginx-conf.json`, then S18, then the workspace model (S10, S11). Was: after S10 (implementation-plan.md, 2026-12-12)                          |
| A81  | nginx facts in handlers              | in the library's `analysis`, not the binary: target version and modules, argument words, what a position points at (architecture.md, 2026-12-12)                      |
| A82  | optional release target              | a failed `win32-arm64` build is left out of the release and named in its notes; any other failure stops it (vscode-integration.md, 2026-12-12)                        |
| A83  | lone `\r` in positions               | not a line break, as for nginx; editors normalise line endings (language-server.md, was D47, 2026-12-12)                                                              |
| A84  | extension publishing                 | Marketplace and Open VSX from v0.2.0: by hand once, then by the release workflow with trusted publishing (nginx-conf-lang-vscode `docs/design.md`, 2026-12-14)        |
| A85  | which files the extension claims     | the filename patterns only, no content heuristics (nginx-conf-lang-vscode `docs/design.md`, 2026-12-12). Since A125 the server ignores foreign files                  |
| A86  | `fmt` lookup for a link              | from the directory of the file the link leads to, so a file formats the same under any name (formatter.md, was D65, 2026-12-12)                                       |
| A87  | invalid settings in `fmt`            | the file's errors once, at their positions, then each file it covers as not formatted; warnings not shown (formatter.md, was D66)                                     |
| A88  | blank lines in a Lua body            | only spaces, tabs and `\r`: blank for rule 38, not part of the common indentation, not moved (formatter.md, was D67, 2026-12-12)                                      |
| A89  | editor defaults and `format.*`       | static `[nginx]` editor defaults (4 spaces, ruler 100); who sets `format.*` sets those too (nginx-conf-lang-vscode `docs/design.md`)                                  |
| A90  | unmapped absolute includes           | one information-level `root-unmapped` hint per root; those includes get no `include-not-found`. Since A121 after a guessed mapping (workspace-model.md)               |
| A91  | `nginx/status` workspace part        | `roots` (a list, empty for an orphan) and `context`: `{ source, contexts, table }` (language-server.md, 2026-12-12)                                                   |
| A92  | `unknown-variable`                   | lands with M5's symbol tables, not with M4's checks, which would need every variable-defining construct first (language-server.md, 2026-12-12)                        |
| A93  | wrong block shape                    | its own code, `block-shape`, with nginx's wording (`directive "server" has no opening "{"`) (language-server.md, 2026-12-12)                                          |
| A94  | context pragma diagnostics           | `context-pragma` (error) for a pragma naming no context, `context-pragma-ignored` (hint) when include sites or being a root override it (language-server.md)          |
| A95  | reach of an `allow` comment          | own-line comments may sit between it and its statement, a blank line ends it; above an `include` it covers that line, not the included files (language-server.md)     |
| A96  | crate licences in the binary         | `THIRD_PARTY_CRATES.md` committed and embedded for `--version --verbose`; CI fails when a fresh `cargo about` run differs (cli.md, 2026-12-12)                        |
| A97  | `--version` nginx range              | a second line, `nginx 0.1.0 to 1.31.11`; the first line stays as it was for anything parsing it (cli.md, 2026-12-12)                                                  |
| A98  | library layering                     | no cycle between `analysis` and `workspace`: the dependencies run one way; how is D86 (architecture.md, 2026-12-12)                                                   |
| A99  | diagnostics in the library           | a file's diagnostics put together by `config::diagnostics`, the codes and severities one `Code` enum; the server maps to LSP (architecture.md, 2026-12-12)            |
| A100 | no related information               | the related places' text folded into the message (syntax hint, first duplicate); include sites are named already (language-server.md, 2026-12-12)                     |
| A101 | a site several includes deep         | named and told apart by its whole chain of `include`s, `nginx.conf:3 → a.conf:2`, each hop as related information (language-server.md, 2026-12-12)                    |
| A102 | a wrong key in the editor's settings | logged and dropped alone, the rest of the object kept; a value that isn't an object is still ignored whole (language-server.md, 2026-12-12)                           |
| A103 | `nginx/reloadWorkspace`              | reads every settings file again too, a full start over (language-server.md, 2026-12-12)                                                                               |
| A104 | a linked `nginx.conf` in the scan    | a root when it leads to a file, with the link's directory as the prefix; directory links not followed (workspace-model.md, 2026-12-12)                                |
| A105 | `fmt --version`                      | the same two lines as `nginx-conf --version`, nginx range included (cli.md, 2026-12-12)                                                                               |
| A106 | where names go unchecked             | no `unknown-variable` in a file no root reaches, nor in a root with an include naming no readable file or no mapping (language-server.md, 2026-12-13)                 |
| A107 | rename reach                         | every root reaching the file, duplicates dropped; references list the same (language-server.md, 2026-12-13)                                                           |
| A108 | S12 scope                            | workspace symbols, variable hover, `function`/`macro` tokens and `unknown-named-location` join S12; the include refactorings go to S13 (2026-12-13)                   |
| A109 | unknown definers                     | a whole `$name` argument of an unknown or disabled directive defines it: one error, not one per use (language-server.md, 2026-12-13)                                  |
| A110 | rest of M5                           | split three ways: S13 `check`, links, signature help, quick fixes; S21 argument completion; S22 include refactorings (implementation-plan.md, 2026-12-13)             |
| A111 | what `check` prints                  | errors and warnings; info and hints only when `--deny` is lowered to them, but for A121's two. The exit code follows `--deny` (cli.md, 2026-12-13)                    |
| A112 | files `check` covers                 | only what the roots reach, the rest named (A121); no root under the current directory is a usage error; a PATH is checked (A122) (cli.md, 2026-12-13)                 |
| A113 | `check` paths                        | a `PATH` is always a root, context `main`, even a snippet such as `conf.d/site.conf`. Since A122 only `--root` (cli.md, 2026-12-13)                                   |
| A114 | `Path` kinds                         | every argument naming a file or directory on disk gets an overlay (about 100); not URIs (`try_files`, `index`) or cookie paths (directive-db.md, 2026-12-13)          |
| A115 | fixed-word arguments                 | the scraper reads enum arrays of other files; custom handlers taking only fixed words get `Flag`/`Enum`, and so the value check (directive-db.md, 2026-12-13)         |
| A116 | `listen` and `server` parameters     | `Options` specs for completion only, Plus parameters left out; still no check of parameters (D28) (directive-db.md, 2026-12-13)                                       |
| A117 | path completion base                 | an absolute value through the root's path mappings; a relative one only for `include`, against the root's directory, as links do (language-server.md, 2026-12-13)     |
| A118 | default indentation width            | 4 spaces, not 2: the user changed their mind; `--indent-2` fixtures keep 2 covered (formatter.md, 2026-12-13)                                                         |
| A119 | S22 out of M5                        | include refactorings become M6 of their own, so M5 closes without them; Depth, simulator, lints and modules become M7 to M10 (roadmap.md, 2026-12-13)                 |
| A120 | findings of several roots            | one finding; its "did you mean" and fix only when all agree; sites relative to the roots' common folder (language-server.md, 2026-12-13)                              |
| A121 | a config `check` can't see whole     | a mapping guessed from the root's layout (`mapping-assumed`); `check` always prints it and `root-unmapped`, and names unreached files; JSON an object (2026-12-14)    |
| A122 | `check PATH` context                 | as the editor: a root reaching it gives its context; a root or a `main`-looking file has its reach checked; else alone, inferred (cli.md, 2026-12-14)                 |
| A123 | aligned past the width               | a directive that fits with one space but not at the run's column leaves the run, unwrapped; one too long anyway stays (formatter.md rule 10, 2026-12-14)              |
| A124 | hand-split quoted pieces             | a directive with two quoted arguments or more, split in the input, keeps rule 16's wrapped layout though it fits (formatter.md rule 15, 2026-12-14)                   |
| A125 | files that aren't nginx              | an orphan whose first directive name can't be nginx's (`<`, `[`, `/`, uppercase) gets no diagnostics, formatting or tokens (workspace-model.md, 2026-12-14)           |
| A126 | release notes                        | release notes in a hand-kept `CHANGELOG.md`, user-visible changes only; the release workflow publishes the tag's section (development_notes.md, 2026-12-14)           |
| A127 | settings file name                   | `nginx-conf-lang.toml` or `nginx-conf-lang.json`, after the project, not the executable; v0.2.0. Was: `nginx-conf.json` (2026-12-14). Since A132 one name             |
| A128 | hidden settings file                 | each name may start with a dot (`.nginx-conf-lang.toml`) (language-server.md, 2026-12-14). Since A132 the dot is part of the one name                                 |
| A129 | several settings files in one dir    | the first of `.nginx-conf-lang.toml`, `nginx-conf-lang.toml`, `.nginx-conf-lang.json`, `nginx-conf-lang.json` wins (2026-12-14). Since A132 one name, no others read  |
| A130 | TOML key spelling                    | kebab-case (`check-paths`, `format.indent-style`); keys of `path-mappings`, `diagnostics.severity` are data, unchanged (2026-12-14)                                   |
| A131 | JSON key spelling                    | camelCase, as before and as the editor's settings; two schemas, one per format (2026-12-14). Since A132 no JSON file: camelCase is the editor's only                  |
| A132 | settings file: one name, TOML        | `.nginx-conf-lang.toml` only: no plain name, no JSON; the old names are neither read nor warned about. Supersedes A127 to A129, A131 (S23, 2026-12-15)                |
| A133 | nested settings files                | each file read, its directory a scope owning its subtree; nearest file wins, unmerged; supersedes D64 in folders (S24, 2026-12-15)                                    |
| A134 | schema of the editor's settings      | none: `nginx-conf-lang.schema.json` is no longer generated or released; only the file's TOML schema is. The extension's test moves to that one (S23, X3, 2026-12-15)  |
| A135 | nearest settings file wins           | a file's settings come from the nearest `.nginx-conf-lang.toml` above it; files further up add nothing, no merging (`extend` later if needed) (S24, 2026-12-15)       |
| A136 | a scope owns its subtree             | no outer scan enters it; its `roots`, else its own scan with its `pathMappings`; walk up stops at its top; a root listed inside it warns, ignored (S24, 2026-12-15)   |
| A137 | settings of a root and a file        | `version`, `modules`, `pathMappings`, `extraDirectives` from the root's scope; `format`, `diagnostics` from the file's own (language-server.md, S24, 2026-12-15)      |
| A138 | editor `roots`, `pathMappings`       | apply to the workspace folder's scope only; the other editor settings to every scope, `format` keeping A77 (language-server.md, S24, 2026-12-15)                      |
| A139 | `check` scopes                       | the editor's: the current directory's (D56) and one per settings file below it; `--root`, `--path-mapping`, `--config`, `--no-config` turn that off (S24, 2026-12-15) |

### Default (overrule freely)

| #    | topic                        | decision                                                                                                   | where                                            |
| ---- | ---------------------------- | ---------------------------------------------------------------------------------------------------------- | ------------------------------------------------ |
| D1   | CST library                  | `rowan` (rust-analyzer's lossless tree)                                                                    | [syntax.md](syntax.md)                           |
| D2   | incremental computation      | none, full reparse per edit, no `salsa`                                                                    | [architecture.md](architecture.md)               |
| D3   | where LSP feature code lives | analysis in the library, LSP glue and feature handlers in the binary under `src/lsp/`                      | [architecture.md](architecture.md)               |
| D4   | data file format             | generated JSON for scraped data, TOML for overlays and user-supplied modules                               | [directive-db.md](directive-db.md)               |
| D5   | NGINX Plus directives        | recognised (so not "unknown"), reported as Plus-only, never completed                                      | [directive-db.md](directive-db.md)               |
| D6   | formatter on syntax errors   | refuses to format, reports the error                                                                       | [formatter.md](formatter.md)                     |
| D7   | formatter safety net         | token-stream equivalence check after every format, idempotence tests                                       | [formatter.md](formatter.md)                     |
| D8   | line endings                 | keep the file's existing style; the first line break between tokens decides (A62)                          | [formatter.md](formatter.md)                     |
| D9   | blank lines                  | keep at most one; none after `{` or before `}`                                                             | [formatter.md](formatter.md)                     |
| D10  | diagnostics delivery         | push (`publishDiagnostics`), for every file reachable from a root                                          | [language-server.md](language-server.md)         |
| D11  | server configuration         | one JSON object, accepted both as `initializationOptions` and via `workspace/configuration`                | [language-server.md](language-server.md)         |
| D12  | CI diagnostics               | `nginx-conf check`                                                                                         | [cli.md](cli.md)                                 |
| D13  | Linux binaries               | static musl builds, so they run on old server distros over Remote-SSH                                      | [vscode-integration.md](vscode-integration.md)   |
| D14  | nginx.org docs licence       | 2-clause BSD (checked 2026-12-11). The prose is embedded and the copyright notice ships with every release | [cli.md](cli.md)                                 |
| D15  | oracle recordings            | written into the case files (`[case.recorded]`), stale-checked by a fingerprint, nginx 1.30 images         | [implementation-plan.md](implementation-plan.md) |
| D16  | Lua raw-block scanning       | lua-nginx-module's scanner and 4096-byte long-bracket limit emulated, its buffer-offset effects are not    | [syntax.md](syntax.md)                           |
| D17  | quoted raw-block name        | `"content_by_lua_block" {` is lexed with nginx rules, though nginx would switch to Lua mode                | [syntax.md](syntax.md)                           |
| D18  | byte order mark              | a `BOM` token, not a lexer error, then normal lexing (A40). The server reports it, the formatter keeps it  | [syntax.md](syntax.md)                           |
| D20  | block nesting limit          | 100 levels, the rest of the file is one error node, since rowan recurses when hashing and dropping trees   | [syntax.md](syntax.md)                           |
| D21  | parser snapshot tests        | `expect-test` inline snapshots, not `insta`: the snapshot sits next to its input                           | [architecture.md](architecture.md)               |
| D22  | quoted directive names       | a quoted name is a name (`"worker_processes" 1;` is valid), since nginx doesn't record quoting             | [syntax.md](syntax.md)                           |
| D23  | raw Lua block detection      | by the directive name's `_by_lua_block` suffix after `{`, no directive database needed                     | [syntax.md](syntax.md)                           |
| D24  | syntax error wording         | nginx's own messages (`unexpected ";"`, `unexpected end of file, expecting "}"`)                           | [syntax.md](syntax.md)                           |
| D25  | stray `;` and `{`            | an `ERROR` node with the `;`; an `ERROR` node around a normal `BLOCK` for `{`, so its `}` still matches    | [syntax.md](syntax.md)                           |
| D26  | Lua corpus                   | the config sections of lua-nginx-module's tests are a fourth corpus source, for raw blocks                 | [architecture.md](architecture.md)               |
| D27  | njs directives               | scraped from the njs repository's `ngx_command_t` arrays as a third source, next to nginx and nginx.org    | [directive-db.md](directive-db.md)               |
| D28  | `listen` options             | `Options` specs for `listen` and `upstream`'s `server` since S21, for completion; parameters unchecked     | [directive-db.md](directive-db.md)               |
| D29  | adding module files          | `Database::add_module_file` exists ahead of S17, so `extraDirectives` reuses the loader                    | [directive-db.md](directive-db.md)               |
| D32  | U+FEFF word first in a file  | keeps a line break before it, since at the very start of the output it would read as a BOM                 | [formatter.md](formatter.md)                     |
| D34  | `fmt` directory search       | `ignore` crate defaults (hidden skipped, `.gitignore` in git repos); links followed, each file once        | [formatter.md](formatter.md)                     |
| D35  | control line spelling        | `#`, any spaces or tabs, `nginx-conf:`, so `#nginx-conf: fmt off` works; its marker isn't normalised       | [formatter.md](formatter.md)                     |
| D36  | `fmt off` without `fmt on`   | the region runs to the end of its block, or of the file                                                    | [formatter.md](formatter.md)                     |
| D37  | comment block                | own-line comments with no blank line between, whatever the input indented their `#` to                     | [formatter.md](formatter.md)                     |
| D38  | more preformatted comments   | `#` followed by punctuation or a tab, or any tab in the line, is kept verbatim, not reflowed               | [formatter.md](formatter.md)                     |
| D39  | idempotent comment breaks    | no break that a second run would classify differently; a line overflows when no other break is allowed     | [formatter.md](formatter.md)                     |
| D40  | link loop in `fmt` search    | reported as an error (exit code 2); the files around it are still formatted                                | [formatter.md](formatter.md)                     |
| D41  | template detection           | by file name only (the Docker image's default suffixes); the container's environment is unknown            | [workspace-model.md](workspace-model.md)         |
| D42  | extracted include name       | next to the current file, named after the block, numeric suffix on clashes; rename to choose               | [language-server.md](language-server.md)         |
| D43  | adopted lint codes           | gixy-ng names in kebab case, `try-files-without-cache` and `map-without-default` renamed for clarity       | [language-server.md](language-server.md)         |
| D44  | file context from the file   | contexts all top-level directives allow, any if none tells; since M4 orphan inference's last row           | [language-server.md](language-server.md)         |
| D45  | formatting with errors       | the server returns no edits and no error for syntax errors; a formatter bug is an error response           | [language-server.md](language-server.md)         |
| D46  | settings in the library      | `settings` module shared with the CLI; `null` is unset; an unreadable object is logged and ignored         | [language-server.md](language-server.md)         |
| D48  | token types before M5        | `number`, `enumMember` (`on`/`off`) and `regexp` from the token's shape and position, not the database     | [language-server.md](language-server.md)         |
| D49  | default target version       | the newest stable release known (even minor); a removed directive is offered while the target predates it  | [language-server.md](language-server.md)         |
| D50  | settings schema dialect      | JSON Schema draft 7; no `"default": null`, which completion would insert                                   | [language-server.md](language-server.md)         |
| D51  | `--version` commit           | 12 hex digits of `git rev-parse` from a build script, none outside git                                     | [vscode-integration.md](vscode-integration.md)   |
| D52  | release asset names          | `nginx-conf-<version>-<rust target>`, a directory inside; Linux arm64 cross-built with `rust-lld`          | [vscode-integration.md](vscode-integration.md)   |
| D53  | formatter option names       | Biome's: `indentStyle`, `indentWidth` (1 to 8), `lineWidth` (40 to 320)                                    | [formatter.md](formatter.md)                     |
| D54  | tabs and width               | a level counts `indentWidth` columns, tab or not; alignment padding is always spaces                       | [formatter.md](formatter.md)                     |
| D55  | Lua shift guard              | a body with `[[`, `[=`, `\z` or `\` before a line break keeps its indentation                              | [formatter.md](formatter.md)                     |
| D56  | `fmt` settings lookup        | per file, walking up to the git or filesystem root; stdin from `--stdin-filepath`                          | [formatter.md](formatter.md)                     |
| D57  | `--version` extras           | the nginx range and `--verbose` notices wait for M4 (done in S20: A96, A97)                                | [roadmap.md](roadmap.md)                         |
| D58  | `schemars` in the library    | a normal dependency, since `Settings` derives the schema; unused code is dropped from the binary           | [language-server.md](language-server.md)         |
| D59  | extension id                 | `tadams42.nginx-conf-lang`: the publisher of the author's other extension, the repository's name           | [vscode-integration.md](vscode-integration.md)   |
| D60  | schema in the extension      | the pinned release's JSON schema bundled in the VSIX; the TOML one by release URL (D104)                   | [vscode-integration.md](vscode-integration.md)   |
| D61  | VS Code version floor        | `^1.91.0`, the floor of `vscode-languageclient` 12                                                         | [vscode-integration.md](vscode-integration.md)   |
| D62  | settings file parsers        | TOML: `toml`'s spanned tree, keys renamed to camelCase in place; errors on token. Was: JSON too (A132)     | [language-server.md](language-server.md)         |
| D63  | `nginx/status` shape         | one notification per open document, sent on change, `{ uri, settings: { file, health, message } }`         | [language-server.md](language-server.md)         |
| D64  | which settings file, watched | innermost folder's, else walk up to `/`, stopping at the first. Since A133 only outside folders            | [language-server.md](language-server.md)         |
| D68  | `include` in a table block   | the included file holds that table's entries (`map`, `geo`, `types`), as nginx accepts                     | [workspace-model.md](workspace-model.md)         |
| D69  | links in the include graph   | files known by their resolved path; the prefix from the root's path as nginx is given it                   | [workspace-model.md](workspace-model.md)         |
| D70  | pragma context names         | the data files' names, and for http contexts the name without `http-` (`server`)                           | [workspace-model.md](workspace-model.md)         |
| D71  | scan for roots               | `.gitignore` counts outside git too; hidden directories but `.git` scanned; disk code in the binary        | [workspace-model.md](workspace-model.md)         |
| D72  | roots from the editor        | relative and `${workspaceFolder}` paths per folder; `[]` discovers; walk up stops at the scope (A136)      | [workspace-model.md](workspace-model.md)         |
| D73  | orphan inference             | rows in order; stream markers `proxy_pass` without scheme, `listen ... udp`; D44 last, http first          | [workspace-model.md](workspace-model.md)         |
| D74  | files that aren't open       | reached files get `syntax` and include diagnostics with their folder's settings, and are watched           | [workspace-model.md](workspace-model.md)         |
| D75  | glob order                   | byte order, as musl sorts; a wildcard doesn't match a leading `.`; wildcards in any component              | [workspace-model.md](workspace-model.md)         |
| D76  | order of the checks          | one correctness diagnostic per directive, in `ngx_conf_handler`'s order: name, context, shape, arity, slot | [language-server.md](language-server.md)         |
| D77  | lenient value checks         | sizes take `g`, times take every unit, `$` in a size passes: the database doesn't tell the slots apart     | [language-server.md](language-server.md)         |
| D78  | a finding in some places     | named by the include sites it comes from, in the message and as related information                        | [language-server.md](language-server.md)         |
| D79  | unknown, Plus, removed       | a disabled module's directive is unknown; Plus-only is a warning; a removed one waits for `version` (M7)   | [language-server.md](language-server.md)         |
| D80  | conditional "is duplicate"   | `repeatable.toml` overlays where the corpus showed it (`limit_req`, `proxy_redirect`, ...), oracle-checked | [directive-db.md](directive-db.md)               |
| D81  | checks of an orphan          | alone, includes not followed; allowed if allowed in any context the file may be in                         | [language-server.md](language-server.md)         |
| D82  | URIs of files not open       | under the path the editor gave the scope (a linked folder's), not the resolved one                         | [workspace-model.md](workspace-model.md)         |
| D83  | settings of closed orphans   | outside every folder, the nearest settings file an open document's walk up found                           | [language-server.md](language-server.md)         |
| D84  | "did you mean"               | in the `unknown-directive` message: at most two edits, preferring names allowed in the context             | [language-server.md](language-server.md)         |
| D85  | mail in orphan inference     | not inferred: rare in snippets; markers (`protocol`, `auth_http`) could come later, a pragma works now     | [workspace-model.md](workspace-model.md)         |
| D86  | breaking the A98 cycle       | `ConfigTree` and checks moved up into `config`, over `workspace`; the handlers keep `analysis::context`    | [architecture.md](architecture.md)               |
| D87  | `$` in code                  | the Lua of `*_by_lua` and the Perl of `perl_set` and `perl` told by name: no `Code` argument kind          | [language-server.md](language-server.md)         |
| D88  | named locations              | per `server`, as written; `unknown-named-location` skips `http`-level uses and what A106 skips             | [language-server.md](language-server.md)         |
| D89  | variables the docs miss      | `[[variable]]` entries in overlays only, each backed by the corpus or an oracle case                       | [directive-db.md](directive-db.md)               |
| D90  | what rename refuses          | embedded variables and placeholders, with why; a new name the kind can't take                              | [language-server.md](language-server.md)         |
| D91  | upstream in a URL            | only a host without a port uses an upstream: nginx rejects `upstream:port`                                 | [language-server.md](language-server.md)         |
| D92  | `check` output               | human lines, related folded in, a count on stderr; JSON from 1; GitHub notices, `GITHUB_WORKSPACE` paths   | [cli.md](cli.md)                                 |
| D93  | `check` settings             | one object for the run, flags over the file; a mapping's local side relative to the cwd. Since A139 D113   | [cli.md](cli.md)                                 |
| D94  | which quick fixes            | `;`/`}` only where the parser knows the spot; the nearest value within 2 edits; a duplicate's whole line   | [language-server.md](language-server.md)         |
| D95  | document links               | a non-glob `include`'s file; an absolute `Path` argument through the mappings, when the file exists        | [language-server.md](language-server.md)         |
| D96  | signature parameters         | words of the syntax line, alternatives and bracket groups joined; the first line that fits is active       | [language-server.md](language-server.md)         |
| D97  | numbered captures            | `$1` is not completed: nothing tracks which regex is in scope; named captures come from the symbol table   | [language-server.md](language-server.md)         |
| D98  | argument completion items    | each replaces its part only (after `$`, `@`, `=`, the host, the last path component); library's order      | [language-server.md](language-server.md)         |
| D99  | a disabled module            | its variables unknown to check, tokens and hover; its directives coloured unknown and read so (A109)       | [language-server.md](language-server.md)         |
| D100 | duplicate in a shared file   | one finding per first copy, each pointing at its root's; the note's path relative to the roots' folder     | [language-server.md](language-server.md)         |
| D101 | shadowed files in the CLI    | not reported, as no warning of a settings file is; the server marks them. Since A132 moot: one name        | [language-server.md](language-server.md)         |
| D102 | `--config` format            | by extension, `.toml` or `.json`; any other is an error (exit 2). Since A132 any path is TOML (D109)       | [language-server.md](language-server.md)         |
| D103 | keys in the other spelling   | the other format's spelling warns and is ignored; other unknown keys silently ignored. Since A132 D110     | [language-server.md](language-server.md)         |
| D104 | TOML schema in the editor    | extension's `tomlValidation` (Even Better TOML) names the release asset URL; or `#:schema` in the file     | [language-server.md](language-server.md)         |
| D105 | status bar text              | `nginx: <root> [+N] › <contexts>`, `no root` for an orphan; warning icon when that is inferred/unknown     | [vscode-integration.md](vscode-integration.md)   |
| D106 | status bar click             | foreign file: Change Language Mode; settings file not `ok`: opens it; else opens the first root            | [vscode-integration.md](vscode-integration.md)   |
| D107 | status of a foreign file     | its settings file's health isn't shown, since the server ignores the file                                  | [vscode-integration.md](vscode-integration.md)   |
| D108 | competing nginx extensions   | other extensions registering `nginx` in any case (`NGINX` too) are named in a warning, once per extension  | [vscode-integration.md](vscode-integration.md)   |
| D109 | `--config` path              | read as TOML whatever its name; a JSON file fails to parse like any broken file                            | [language-server.md](language-server.md)         |
| D110 | camelCase keys in the file   | D103 kept for TOML: a setting in camelCase warns, naming its kebab-case spelling, and is ignored           | [language-server.md](language-server.md)         |
| D111 | broken nested settings file  | still bounds its scope, which then has the editor's settings alone, as a folder whose file has an error    | [language-server.md](language-server.md)         |
| D112 | `checkPaths` of a file       | from the root's scope, as `version`: the checks run once per root; outside every root, the file's own      | [language-server.md](language-server.md)         |
| D113 | `check` settings             | per scope, `--nginx-version` over all; a file outside the scopes takes the current directory's. Was D93    | [cli.md](cli.md)                                 |
| D114 | `check`, broken nested file  | stops the run with exit 2, its errors printed, as a broken file of the current directory does              | [cli.md](cli.md)                                 |
| D115 | a root in a nested scope     | in the editor a warning on the `roots` entry; `check` silent (D101); an editor setting's root logged       | [language-server.md](language-server.md)         |
| D116 | watching nested files        | `**/.nginx-conf-lang.toml` per folder; looked for again when one appears or goes, or always if unwatched   | [language-server.md](language-server.md)         |
