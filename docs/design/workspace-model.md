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

Roots are found per **scope**: a workspace folder, and the directory of every project settings
file inside one, each with its own settings (A133). Outside every folder, the directory of the
settings file a walk up from an open file found is one too (D64). A scope owns its subtree (A136):
discovery in a folder doesn't enter the directory of a settings file nested in it, which decides
there with its own `roots` and `pathMappings`. That is what a repository backing up several
servers' configurations side by side needs:

```text
hosted-configs/
  forgejo.example.com/
    .nginx-conf-lang.toml          roots = ["etc/nginx/nginx.conf"], /etc/nginx → etc/nginx
    etc/nginx/nginx.conf           the server's root: include /etc/nginx/sites-enabled/*
    etc/nginx/sites-enabled/...    → home/forgejo/nginx.conf
    home/forgejo/nginx.conf        a snippet: top-level upstream and server
  npm.example.com/
    ...                            another server, its own /etc/nginx
```

One file at the top couldn't describe it: `pathMappings` belong to the settings, not to a root,
and `/etc/nginx` means a different directory for each server. Without the nested files, the scan
makes each snippet a root because of its name.

Discovery in each scope, in order:

1. **`roots` setting**, from the scope's settings file or, in a workspace folder's own scope, the
   editor (A38, A138). A list of files. If set (and not empty), nothing is discovered for the files
   it covers, the walk up included. A listed file that doesn't exist is logged and skipped. One
   inside a nested scope is ignored, with a warning on the entry, so a root never has two sets of
   mappings (A136, D115). Relative paths in the editor's settings resolve against each workspace
   folder, as does a leading `${workspaceFolder}` (D72).
2. **Scan.** Without `roots`, every file named `nginx.conf` in the scope, outside the scopes nested
   in it, is a root, with the scope's `pathMappings`. `.gitignore` files are respected whether or
   not the folder is a git repository, and `node_modules`, `target` and `.git` are skipped; other
   hidden directories (`.devcontainer`) are scanned (D71). A link named `nginx.conf` that leads to
   a file is a root, its directory the prefix; links to directories are not followed, so the scan
   can't loop (A104). The scopes outside every folder are not scanned.
3. **Walk-up.** For an open file no root found so far reaches, walk up its ancestor directories
   looking for `nginx.conf`. This covers opening `/etc/nginx/sites-enabled/foo` directly, without a
   workspace, for example over Remote-SSH. Inside a workspace folder the walk stops at the top of
   the file's scope, the folder's or a nested one's, so an unrelated `nginx.conf` above it isn't
   picked up; outside every folder it runs to the file system root (D72).
4. Files still without a root are **orphans** (see below).

A root's include graph may leave its scope, to snippets shared at the top of the repository: the
root's scope's settings describe the nginx it is started with, the file's own scope its format and
diagnostics ([language-server.md](language-server.md#project-settings-file-a38), A137).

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

Mappings apply to `include` and to other path arguments used for document links. The longest
deployed prefix covering a path wins, matched on whole path components (`/etc/nginx` doesn't
cover `/etc/nginxx`).

Without a set mapping, the server guesses one from the root's layout (A121). A repository copy of a
config usually keeps the deployed directory's layout, `/etc/nginx/conf.d/*.conf` becoming
`conf.d/*.conf` beside the copied `nginx.conf`, and without a mapping such a root would see none
of its included files, and so check nothing in them, silently. For an absolute include no set
mapping covers, the server drops leading components of the path until what is left exists under
the root's directory, the longest end first: for a plain path the file or directory, for a glob
the directories before its first wildcard, of which there must be one (`/etc/nginx/*.conf` guesses
nothing, since it would take in every file beside the root, the root itself too). The dropped part
is then the deployed directory and the root's directory its local side, for that include and for
every later one it covers, as if `pathMappings` said it. One mapping is guessed per root, from the
first include that allows one, and an information-level `mapping-assumed` diagnostic on that
include names both sides, so a wrong guess shows and can be overruled by setting `pathMappings`.

An absolute include that still resolves to nothing (a missing path, or a glob matching nothing)
gives an information-level `root-unmapped` diagnostic suggesting the setting, once per root, not
once per include, and none of those includes gets `include-not-found`: the configuration is meant
for another machine, and one hint says so (A90). Its message says which checks the root goes
without, since the missing files may define what they would report (A106).

## Include graph

Built from the parsed files of each root:

- Nodes are files. Edges are `include` directives, labelled with the include site (file, range) and
  the context at that site.
- Globs are expanded the way nginx does it: `glob(3)` sorted order, and a glob matching no files is
  not an error. The order is byte order, as musl's `glob` (the Alpine images) sorts. glibc sorts
  by the collation of nginx's locale, which byte order matches in the `C` locale. A wildcard doesn't match a leading `.`. A plain path that doesn't exist is a warning on the
  `include` line.
- Cycles are reported on the `include` that closes the cycle, and the edge is not followed. A file
  already being included further up is a cycle; the same file included twice side by side is not.
  nginx itself has no cycle check: it recurses until it runs out of file descriptors.
- Files are known by their path with links resolved, so `sites-enabled/site`, a link into
  `sites-available/`, is one file whichever name the editor opens. The prefix is the directory of
  the root's path as nginx is started with it, not of the file a link leads to (D69).
- An `include` in a table block (`map`, `geo`, `types`) includes table entries: the file's top level
  is that table, not a context (D68).
- Includes are followed regardless of the file extension (`fastcgi_params`, `mime.types`,
  `snippets/ssl`). Followed files are parsed even when the editor doesn't treat them as nginx
  files.
- Files that are not open in the editor are read from disk and refreshed through
  `workspace/didChangeWatchedFiles`. The server watches the children of every directory holding a
  reached file, a missing include target or a directory a glob lists, and every `nginx.conf` in
  every workspace folder for the scan, folders added later too; an editor without relative patterns
  gets one `**/*` watcher instead. Each reached file gets its diagnostics whether or not it is open
  (D10), with the settings of the nearest settings file above it in the innermost workspace folder
  holding it, or outside the folders of the nearest one an open document's walk up found (D83),
  unless `diagnostics.workspace` is off (D74). Its URI is built from the path the editor knows its
  scope by: a file reached through a linked workspace folder, or macOS's `/var`, keeps the folder's
  path, not the resolved one (D82).

## Context of a file

A file's context is the set of contexts at its include sites. Each include site gives one, so a file
included from two `server` blocks has one context (`HttpServer`) reached twice, and a file included
from both `http` and `server` has two contexts. A root's top level is `main`. A file no root
includes takes its pragma, then its template suffix, then the inference below, unless it isn't
nginx configuration at all (see "Files that aren't nginx" below). `nginx/status`
reports which of these it was (A91).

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
with dashes (`main`, `http`, `http-server`, `stream-server`, ...), and for the http contexts also
the name without `http-` (`server`, `location`, `if-in-location`, `upstream`, ...). Several can be
listed, comma-separated, with spaces around the commas and the `=` allowed (D70). The pragma beats
inference. When a root does include the file, the include sites win, and a mismatch with the pragma
gets a hint, since the pragma has gone stale.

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

Stream contexts are inferred the same way, from the stream markers `proxy_pass` with an address but
no scheme and `listen ... udp`: with a marker and no `location`, `server` blocks make `Stream`,
`listen` or `server_name` make `StreamServer`, and `upstream`, `map` or `log_format` make `Stream`.
Mail is not inferred (D85). When a file could be either http or stream, `Http` wins: the last row
keeps only the http contexts when both remain, unless there is a marker (D73). The rows are checked
in order, so a file with `events` and `server` is `Main`.

## Files that aren't nginx (A125)

The VS Code extension claims files by name (`**/conf.d/*.conf`, `**/sites-available/*`, ...), and
Apache, supervisor, fontconfig and `ld.so` keep files under the same names. VS Code's patterns
can't exclude anything, and claiming only under an `nginx/` directory would lose the `conf.d/` and
`sites-enabled/` snippets of Docker and Ansible repositories. So the server tells such a file by
its contents instead: a file no root reaches whose first directive's name can't be an nginx
directive's, all of which are lowercase words, is **foreign**. A name with `<`, `[` or `/` in it, or
an uppercase letter, gives it away: `<VirtualHost`, `<?xml`, `[program:app]`, `/usr/lib`,
`Listen`. No file of the corpus is foreign (a test checks it).

A foreign file gets no diagnostics, no formatting and no semantic tokens, and `nginx/status`
reports its source as `foreign`, so the editor can say "doesn't look like nginx configuration" and
offer to change the language mode. `nginx-conf check` doesn't name it among the files it didn't
check, unless it was given as `PATH`. A file a root includes is nginx configuration whatever it
looks like, and a `# nginx-conf: context=...` pragma declares a file nginx as well: the pragma comes
before this test. The price is that an orphan whose first directive is a typo such as `Listen 80;`
goes quiet too; its status says why.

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
  value is only known at start-up (`listen ${NGINX_PORT};`). Arity is still checked. "Defined in
  the `ConfigTree`" means anything the root's symbol table counts as a definition (`set`, `map`,
  `geo`, named captures, ...), and "known to the database" an embedded variable of the protocol.
- **Context.** A template no root includes gets `Http` (`*.template`) or `Stream`
  (`*.stream-template`) as its default context instead of an inferred one. A
  `# nginx-conf: context=...` pragma still wins, and so does a real include site.

## The resolved configuration

For each root the analysis layer builds a `ConfigTree`: the root's directives with every `include`
replaced by the included file's directives, each node keeping its source file and range.

- An `include` stays a node, whose children are the top-level directives of the files it names
  in the graph's order. A level of the tree looks through it, so the directives of a block and of
  the files included into it are one level, as nginx sees them (`duplicate` needs that).
- A file included in two places appears twice, each time in the place of its include site, and
  each `include` is expanded where it is: the tree follows the include graph's edges, but not its
  "walked once per place" shortcut.
- A file no root reaches gets a tree of its own, its top level in its own context. Its includes
  are not followed: without a root there is no prefix to resolve them against.

All cross-file features read from it:

- the correctness diagnostics ([language-server.md](language-server.md), "Diagnostics catalogue")
- symbol tables (upstreams, named locations, variables, zones, `log_format` names)
- effective-value lookups (walk up the tree from a directive's position)
- the request simulator
- the "show resolved config" view, which prints it back as text with
  `# --- from conf.d/site.conf:1 ---` markers

Variables follow nginx's rule that a variable declared anywhere (by `set`, `map`, ...) exists
everywhere in that protocol's configuration (http or stream), even if it is only assigned in one
location. "Unknown variable" therefore means unknown in the whole `ConfigTree`, which matches the
error `nginx -t` gives.
