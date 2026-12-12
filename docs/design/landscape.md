# Existing nginx tooling

How `nginx-conf` compares with the language servers, editor extensions, formatters and linters that
already exist for nginx, as surveyed on 2026-12-12. What came out of it is in the decision log
([README.md](README.md)): four additions (A67 to A70) and four features left out (A71).

## Summary

`nginx-conf` is already ahead of the three projects the extension's design doc names: none of them
reports diagnostics, follows includes or renames anything. The serious competition is the paid
JetBrains plugin, the gixy-ng linter, walf443/nginx-lint and two formatters
(prettier-plugin-nginx, soulteary/nginx-formatter).

## The three projects named in the extension's design doc

| project                                                                             | kind                                 | language features                                                                                                                                                                                            | formatter                                             | state                                                                                            |
| ----------------------------------------------------------------------------------- | ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| [shanoor/vscode-nginx](https://github.com/shanoor/vscode-nginx)                     | TextMate grammar only                | none                                                                                                                                                                                                         | none                                                  | last commit Nov 2018; associates `.conf` only                                                    |
| [vscode-nginx-conf-hint](https://github.com/hangxingliu/vscode-nginx-conf-hint)     | in-process VS Code providers, no LSP | completion filtered by block context (directives, variables, named locations, MIME types, paths, HTTP headers); hover docs; go-to-definition for `location` only; snippets; embedded Lua; runs on vscode.dev | vendored nginxbeautifier, one option (`format.align`) | v0.3.1, data from Dec 2023; settings `enableStrictCompletion`, `format.align`, `externalModules` |
| [pappasam/nginx-language-server](https://github.com/pappasam/nginx-language-server) | Python LSP (pygls, crossplane)       | completion (directives and variables of the nearest block, trigger `$` only) and hover                                                                                                                       | none                                                  | 0.9.0, pre-alpha; data copied from conf-hint; doesn't follow includes                            |

What their users ask for:

- conf-hint's open issues are almost all about highlighting: embedded Lua, regexes, punctuation
  captured by arguments, `${var}` braces.
- pappasam's most-discussed issue is
  [#11 "Support fragmented Nginx configuration"](https://github.com/pappasam/nginx-language-server/issues/11),
  snippets included from elsewhere. That is what the workspace model (M4) solves.
- Helix and Zed start pappasam's server by default.

## The real competitors

The JetBrains Pro plugin is the richest single tool, and gixy-ng sets the bar for checks. No mature
standalone nginx language server exists in Rust or Go.

| tool                                                                                 | kind                              | what stands out                                                                                                                                                                                                                                                    | state                                                                                                     |
| ------------------------------------------------------------------------------------ | --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------- |
| [Nginx Configuration Pro](https://plugins.jetbrains.com/plugin/18280) (paid, closed) | JetBrains plugin                  | inspections, many named after gixy checks; cross-file rename and Safe Delete for upstreams, variables, named locations; target nginx version; CVE advisor; ReDoS analysis; extract/inline include; runs `nginx -t` locally or in Docker; `*.conf.template` support | ~275k downloads, active                                                                                   |
| [Nginx Configuration](https://plugins.jetbrains.com/plugin/15461) (free)             | JetBrains plugin                  | context-filtered completion, Ctrl+Click on `include`, structure view, formatter, Lua injection; rewrites `include` paths when the target moves; rename only advertises Pro                                                                                         | ~2.9M downloads                                                                                           |
| [gixy-ng](https://github.com/dvershinin/gixy)                                        | linter (Python)                   | ~37 checks: the original gixy's 8 plus SSL, regex, inheritance and performance checks                                                                                                                                                                              | active; yandex/gixy is dormant since 2024                                                                 |
| [walf443/nginx-lint](https://github.com/walf443/nginx-lint)                          | linter (Rust)                     | 30+ rules, among them `unreachable_location`, `map_missing_default`, `directive_inheritance`; `--fix`; `nginx-lint why <rule>`; a context pragma for snippets; WASM plugin rules                                                                                   | active, no LSP                                                                                            |
| [gmm-nginx-vscode](https://github.com/JuanTorchia/gmm-nginx-vscode)                  | VS Code extension, TypeScript LSP | nearly everything: nginx.org hover, TLS and certificate checks, security lints, rename, include refactorings, `nginx -t` (local or Docker) and log following, a `server` → Caddyfile/Traefik converter, ingress-nginx annotations, Gateway API                     | 0 stars, on the Marketplace and Open VSX since 2026-12; Caddy and Traefik are separate sibling extensions |
| [nemowang2003/nginx-conf-ls](https://github.com/nemowang2003/nginx-conf-ls)          | LSP (Rust)                        | lossless tokenizer, include graph, definition and rename across includes                                                                                                                                                                                           | 0 stars, self-described "extremely slow"                                                                  |

Also seen: [jhinch/nginx-linter](https://github.com/jhinch/nginx-linter) (archived 2024), the NGINX
Amplify analyzer (support ended 2026-01-31), and
[chr4/nginx.vim](https://github.com/chr4/nginx.vim), whose syntax file highlights SSLv2/SSLv3 and insecure cipher names. Tree-sitter grammars:
[opa-oz/tree-sitter-nginx](https://github.com/opa-oz/tree-sitter-nginx) (nvim-treesitter) and
gitlab.com/joncoole/tree-sitter-nginx (Helix, Zed). No formatter is built on either.

## What only nginx-conf has

None of the tools above offers any of these:

- **Effective-value hover**: the value in effect, where it was set, and which outer
  `add_header`/`proxy_set_header` entries an inner block drops.
- **Request simulator**: which `server` and `location` nginx picks for a request, and why.
- **Resolved-config view**: the whole configuration with includes expanded and source markers.
- **Context per include site**: a snippet gets its context from where it is included.
- **Rules confirmed against real nginx**: lexer rules and "allowed here" facts are backed by
  recorded `nginx -t` results.
- **A formatter with a safety net and only three options** (indentation and line width):
  argument text never changes, comments are never lost, raw Lua blocks, CRLF and wrapping are
  handled.
- **One static binary** for the server, formatter and CI checks, which suits Remote-SSH on old
  distributions.

## Formatters

Every other formatter has at least an indentation option. Ours had none (A5) until 2026-12-12, when
indent style, indent width and line width became options (A76): the three that rustfmt, ruff,
Prettier and Biome expose, and nothing more.

Pointing users to prettier-plugin-nginx instead of keeping our formatter was weighed the same day
and rejected. Our formatter is built, the language server embeds it (A9), and it needs no Node or
per-project `npm install`, which editing `/etc/nginx` over Remote-SSH doesn't have. It also shares
the parser with the diagnostics. People who already run Prettier across a repository can make it
the default formatter for nginx files instead. From the plugin we took the options and the shifting
of Lua bodies with their block (A79). Not taken: switching alignment off, aligning a whole file,
switching wrapping off, a separate continuation indent, `# prettier-ignore` for one statement (our
`fmt off`/`fmt on` covers it), pragmas, a forced blank line around blocks, and leaving long names
out of alignment (A12 stands).

| formatter                                                                                 | options                                                                                                                        | notes                                                                                          |
| ----------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------- |
| [prettier-plugin-nginx](https://github.com/jxddk/prettier-plugin-nginx)                   | `printWidth`, `tabWidth` (default 4), `useTabs`, `alignDirectives`, `alignUniversally`, `wrapParameters`, `continuationIndent` | ~43k npm downloads a month; words printed as written; `# prettier-ignore`; no range formatting |
| [soulteary/nginx-formatter](https://github.com/soulteary/nginx-formatter)                 | indentation                                                                                                                    | Go AST since v2; `--check`, `--diff`, stdin, atomic writes; Lua long brackets opaque           |
| [slomkowski/nginx-config-formatter](https://github.com/slomkowski/nginx-config-formatter) | `--indent`, `--max-empty-lines`, `--line-endings`                                                                              | regex and line based; open bugs with template placeholders and `;` placement                   |
| [vasilevich/nginxbeautifier](https://github.com/vasilevich/nginxbeautifier)               | spaces or tabs, `--dont-join`, `--align`, `--blank-lines`                                                                      | last published 2022; crashes on multi-line strings and quoted JSON                             |
| [nginxfmt](https://github.com/nginxfmt/nginxfmt) (Rust)                                   | indent style and width, brace style, blank lines, can strip inline comments                                                    | 2 stars                                                                                        |
| [crossplane](https://github.com/nginxinc/crossplane) `format`                             | `-i`, `-t`                                                                                                                     | parse, then build; self-described "quick and dirty"                                            |

The bugs those formatters fixed or still have were run through `nginx-conf fmt` on 2026-12-12, and
all came out right: `return 'ok'` kept single-quoted, quotes inside a bare word (`a"b"c`), braces
and `;` inside quoted strings, quoted JSON, quotes and `{` inside comments, a comment after a closing
`}`, a multi-line quoted string, `if ($a = "0") {`.

## Outcome

Adopted (2026-12-12):

| #   | addition                                                                                   | milestone | where                                                   |
| --- | ------------------------------------------------------------------------------------------ | --------- | ------------------------------------------------------- |
| A67 | Docker templates: envsubst placeholders are not unknown variables, context from the suffix | M4        | [workspace-model.md](workspace-model.md)                |
| A68 | `inherit-dropped` for every array-replace directive, six lints adopted from gixy-ng        | M8        | [language-server.md](language-server.md), pitfall lints |
| A69 | `unreachable-location`, provable cases only                                                | M7        | [language-server.md](language-server.md), diagnostics   |
| A70 | include refactorings: extract, inline, `include` paths rewritten on file renames           | M5        | [language-server.md](language-server.md), refactorings  |
| A76 | formatter options: indent style, indent width, line width (prettier-plugin-nginx)          | M4        | [formatter.md](formatter.md)                            |
| A79 | Lua bodies shifted with their block (prettier-plugin-nginx)                                | M4        | [formatter.md](formatter.md), rule 38                   |

Not planned (A71), though any may come back later:

| feature                                         | seen in                   | why not now                                              |
| ----------------------------------------------- | ------------------------- | -------------------------------------------------------- |
| `codeDescription` link per diagnostic code      | nginx-lint (`why <rule>`) | needs a website of rule descriptions to maintain         |
| `nginx-conf check --fix`                        | nginx-lint, ruff          | unattended edits to nginx configs are too risky to trust |
| ReDoS analysis of regexes                       | JetBrains Pro, gixy-ng    | too much to build and maintain                           |
| CVE advisor (target version and config pattern) | JetBrains Pro, gixy-ng    | needs an advisory feed kept current                      |
| `server` → Caddyfile / Traefik converter        | gmm-nginx-vscode          | needs deep knowledge of the target servers (A75)         |

Deliberate differences that stay: no formatter options beyond indentation and line width (A76),
and no `nginx -t` from the editor
(A11, revisited 2026-12-12), which JetBrains Pro and gmm-nginx-vscode run.

## Other web servers

Supporting Caddy and Traefik as well was weighed on 2026-12-12 and rejected (A75). Little of this
project would carry over:

- **Traefik** has no syntax of its own: YAML or TOML files, Docker labels and Kubernetes CRDs.
  SchemaStore's Traefik schemas already give validation and completion through yaml-language-server
  and Taplo. What's left (router, service and middleware references, the rule expression language,
  router priority) shares no code with nginx.
- **Caddy** has a similar shape (directives, arguments, blocks, globbed imports), but every layer
  differs. Directives end at the newline, `{` must end the line, and there are backtick strings,
  heredocs, `{placeholders}` and `@matchers`. `caddy fmt` is the official style and ships in every
  Caddy binary. The data comes from caddyserver.com and Go sources. The semantics are a fixed directive
  order and matcher sets, with nothing like nginx inheritance.

What would carry over is the generic part: the LSP loop, `text.rs`, the release workflow, CI and
the extension shell, a rough 15 to 20% of the code. The rest is nginx knowledge, and it is what
the list above under "What only nginx-conf has" consists of. If Caddy support ever comes, it is a
separate repository that copies this one's plumbing, not a shared crate. gmm split the same way.

## Notes for later

- The server limits the editor extension, with two exceptions. Highlighting is the extension's own
  job: conf-hint's issues show the TextMate grammar must handle embedded Lua, regexes and `${var}`
  well. And conf-hint runs on vscode.dev, which a native binary can't; that would take a WASM build
  of the library, so the library should stay free of direct filesystem access.
- Helix and Zed start pappasam's server by default. After the first release, a pull request to
  their language configurations is cheap reach. That work happens outside this repository (A60).
- `fmt`'s directory search picks up `*.conf.template`, while the Docker image takes any `*.template`
  and `*.stream-template` name. Worth aligning when A67 is implemented.

## Caveats on the sources

- JetBrains Pro's inspection list isn't published, and its count differs between pages (14, 30,
  38).
- conf-hint's features come from its README, manifest and changelog; its provider source wasn't
  read.
- gmm-nginx-vscode and nemowang2003/nginx-conf-ls have hardly any users; their feature lists are
  claims, not tested behaviour.
- gixy-ng's checks were read from [its docs](https://gixy.getpagespeed.com/) and
  [plugin sources](https://github.com/dvershinin/gixy/tree/master/gixy/plugins), the Docker
  template behaviour from
  [20-envsubst-on-templates.sh](https://github.com/nginx/docker-nginx/blob/master/entrypoint/20-envsubst-on-templates.sh).
