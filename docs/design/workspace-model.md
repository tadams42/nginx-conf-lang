# Workspace model

This is the part of the design that decides how useful the server is on real configurations. Most
files people edit are snippets: `conf.d/site.conf`, `sites-enabled/example`, `snippets/ssl.conf`.
Their meaning depends on where they are included. Is `listen` valid here? Is `$backend_host`
defined? Does `proxy_pass http://app` refer to an upstream? None of these can be answered from the
file alone.

Decision (A1): find the root configuration automatically, walk its include graph, and give every
included file the context of its include site. A setting overrides discovery. Files no root reaches
fall back to inference from their own contents.

## Roots

A root is a main configuration file, the one nginx is started with (`nginx -c`). Its directory is
the **prefix** that relative `include` paths resolve against. nginx resolves a relative include
against the directory of the main config file, not the directory of the file containing the
`include`. That surprises people and the server must copy it. The oracle cases in
`tests/oracle/include.toml` confirm it with nginx 1.30, along with the glob order and what a
missing file or a cycle does.

Discovery, in order:

1. **`roots` setting**, from `nginx-conf.json` or the editor (A38). A list of files. If set,
   nothing is discovered.
2. **Workspace scan.** Every file named `nginx.conf` in a workspace folder (respecting
   `.gitignore`, skipping `node_modules`, `target`, `.git`) is a root.
3. **Walk-up.** For a file outside every root found so far, walk up its ancestor directories
   looking for `nginx.conf`. This covers opening `/etc/nginx/sites-enabled/foo` directly, without a
   workspace, for example over Remote-SSH.
4. Files still without a root are **orphans** (see below).

A file can be reached from several roots. That is normal in repositories holding configs for
several environments.

## Path mappings

Repositories often keep config under a different path from where it is deployed:

```nginx
# deploy/nginx/nginx.conf in the repo, /etc/nginx/nginx.conf on the server
include /etc/nginx/conf.d/*.conf;
```

The absolute include points at nothing on the developer's machine. The `pathMappings` setting maps
deployed prefixes to workspace paths:

```json
{ "pathMappings": { "/etc/nginx": "${workspaceFolder}/deploy/nginx" } }
```

Mappings apply to `include` and to other path arguments used for document links. Without a
mapping, an absolute include that resolves to nothing gives an information-level diagnostic
suggesting the setting, once per root, not once per include.

## Include graph

Built from the parsed files of each root:

- Nodes are files. Edges are `include` directives, labelled with the include site (file, range) and
  the context at that site.
- Globs are expanded the way nginx does it: `glob(3)` sorted order, and a glob matching no files is
  not an error. The order is byte order, as musl's `glob` (the Alpine images) sorts. glibc sorts
  by the collation of nginx's locale, which byte order matches in the `C` locale. A wildcard doesn't match a leading `.`. A plain path that doesn't exist is a warning on the
  `include` line.
- Cycles are reported on the `include` that closes the cycle, and the edge is not followed.
- Includes are followed regardless of the file extension (`fastcgi_params`, `mime.types`,
  `snippets/ssl`). Followed files are parsed even when the editor doesn't treat them as nginx
  files.
- Files that are not open in the editor are read from disk and refreshed through
  `workspace/didChangeWatchedFiles`.

## Context of a file

A file's context is the set of contexts at its include sites. Each include site gives one, so a file
included from two `server` blocks has one context (`HttpServer`) reached twice, and a file included
from both `http` and `server` has two contexts.

What each feature does with more than one context:

| feature                | behaviour                                                                                                                                     |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| diagnostics            | checked once per context. A failure names the include site: "`listen` is not allowed here (when included from `nginx.conf:14`, http context)" |
| completion             | directives valid in all contexts first. Directives valid in only some come after them, with the contexts named in the detail text             |
| variables, upstreams   | the union of what is visible from every include site                                                                                          |
| effective values, goto | per include site. Hover lists each site when the results differ                                                                               |

## Orphans

A file no root reaches can declare its context with a pragma comment before its first directive
(A33):

```nginx
# nginx-conf: context=server
location / { ... }
```

Accepted values are the context names in [directive-db.md](directive-db.md), written in lowercase
with dashes (`main`, `http`, `server`, `location`, `stream-server`, ...), and several can be listed,
comma-separated. The pragma beats inference. When a root does include the file, the include sites
win, and a mismatch with the pragma gets a hint, since the pragma has gone stale.

Without a pragma, the server makes its best guess:

| file contains at top level                     | inferred context                                                                                  |
| ---------------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `events`, `http`, `stream`, `worker_processes` | `Main` (the file is probably a root itself; offer to add it to `roots`)                           |
| `server` blocks with `location` inside         | `Http`                                                                                            |
| `location`, `listen`, `server_name`            | `HttpServer`                                                                                      |
| `upstream`, `map`, `log_format`                | `Http`                                                                                            |
| only `proxy_*`, `add_header`, ...              | the set of contexts allowed by every directive present (often `Http + HttpServer + HttpLocation`) |
| nothing that discriminates                     | `Unknown`                                                                                         |

In `Unknown` context the server turns off context diagnostics and completion offers every
directive. An orphan file shows a status bar note ("no root, context inferred: server") through the
`nginx/status` notification, so the user knows why diagnostics are weaker.

Stream and mail contexts are inferred the same way, from `proxy_pass` without a scheme, `listen ...
udp`, and similar markers. When a file could be either http or stream, `Http` wins.

## Docker templates (A67)

The official nginx Docker image runs `envsubst` over the files in `/etc/nginx/templates` before
nginx starts (`entrypoint/20-envsubst-on-templates.sh` in `nginx/docker-nginx`):

- `*.template` files are written to `/etc/nginx/conf.d` with the suffix stripped. The image's
  `nginx.conf` includes `conf.d/*.conf` inside `http`.
- `*.stream-template` files are written to `/etc/nginx/stream-conf.d`, which the entrypoint
  includes inside a `stream` block it appends to `nginx.conf`.
- Only variables defined in the container's environment are substituted (optionally narrowed by
  `NGINX_ENVSUBST_FILTER`), so nginx's own `$host` or `$uri` pass through untouched.

The server can't know the container's environment, so it treats a file as a template by its name
alone (the suffixes above, the image's defaults), and changes three things for it:

- **Placeholders.** A variable that is neither known to the directive database nor defined in the
  `ConfigTree` is an envsubst placeholder, not an `unknown-variable` error. It is coloured as a
  placeholder, and hover says it is replaced from the environment when the container starts.
- **Values.** An argument containing a placeholder gets no `invalid-value` check, since its real
  value is only known at start-up (`listen ${NGINX_PORT};`). Arity is still checked.
- **Context.** A template no root includes gets `Http` (`*.template`) or `Stream`
  (`*.stream-template`) as its default context instead of an inferred one. A
  `# nginx-conf: context=...` pragma still wins, and so does a real include site.

## The resolved configuration

For each root the analysis layer builds a `ConfigTree`: the root's directives with every `include`
replaced by the included file's directives, each node keeping its source file and range. All
cross-file features read from it:

- symbol tables (upstreams, named locations, variables, zones, `log_format` names)
- effective-value lookups (walk up the tree from a directive's position)
- the request simulator
- the "show resolved config" view, which prints it back as text with
  `# --- from conf.d/site.conf:1 ---` markers

Variables follow nginx's rule that a variable declared anywhere (by `set`, `map`, ...) exists
everywhere in that protocol's configuration (http or stream), even if it is only assigned in one
location. "Unknown variable" therefore means unknown in the whole `ConfigTree`, which matches the
error `nginx -t` gives.
