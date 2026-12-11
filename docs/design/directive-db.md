# Directive database

Completion, hover, signature help, context validation, version warnings and effective values all
need the same facts about each directive and variable. They come from one embedded database.

## Scope (A2)

| source                            | included | how it is treated                                                                                                |
| --------------------------------- | -------- | ---------------------------------------------------------------------------------------------------------------- |
| nginx OSS, every module           | yes      | full support, including modules not built by default (`ngx_http_perl_module`, `ngx_mail_*`, ...)                 |
| njs (`ngx_http_js_module`, ...)   | yes      | documented on nginx.org, so it comes with the scrape                                                             |
| popular third-party modules       | yes      | hand-maintained or semi-scraped overlays, see below                                                              |
| NGINX Plus (commercial)           | no (D5)  | recognised, so the diagnostic says "NGINX Plus only" instead of "unknown directive". Never offered in completion |
| forks (Angie, freenginx, Tengine) | no       | the model keeps a `source` field so forks can be added without a schema change                                   |

First third-party set, in order of how often they show up in real configs:

1. `lua-nginx-module` and `stream-lua-nginx-module` (OpenResty)
2. `headers-more-nginx-module`
3. `ngx_brotli`
4. `set-misc-nginx-module`, `echo-nginx-module`
5. `ngx_http_geoip2_module`
6. ModSecurity-nginx

Users can load their own module definitions (TOML, same schema as the overlays) through the
`extraDirectives` setting. That covers in-house modules without waiting for a release.

## Data model

Directive names are not unique. `listen` and `server` mean different things in `http`, `stream` and
`mail`, and `server` inside `upstream` is a different directive from the `server` block. Entries
are keyed by `(module, name)` and looked up by `(name, context)`.

```rust
pub struct Directive {
    pub name: &'static str,
    pub module: ModuleId,              // ngx_http_proxy_module, lua-nginx-module, ...
    pub source: Source,                // NginxOss | NginxPlus | ThirdParty(name)
    pub contexts: ContextSet,          // bitset, see below
    pub body: Body,                    // None | Directives(Context) | Table(TableKind) | Raw
    pub arity: Arity,                  // min, max (None = unbounded)
    pub args: Vec<ArgSpec>,            // typed positional args and `key=value` options
    pub syntax: Vec<&'static str>,     // display lines, as on nginx.org
    pub default: Option<&'static str>,
    pub repeatable: bool,              // false: a second occurrence is "is duplicate"
    pub inherit: Inherit,              // Merge | ArrayReplace | None
    pub since: Option<Version>,
    pub deprecated: Option<Deprecation>, // since, replacement directive
    pub removed: Option<Version>,
    pub doc: &'static str,             // Markdown, converted from the XML prose
    pub doc_url: &'static str,         // nginx.org anchor or module README anchor
}
```

Contexts follow nginx's own flags (`NGX_HTTP_MAIN_CONF`, `NGX_HTTP_SIF_CONF`, ...):

```text
Main  Events
Http  HttpServer  HttpLocation  HttpIfInServer  HttpIfInLocation  HttpLimitExcept  HttpUpstream
Stream  StreamServer  StreamUpstream
Mail  MailServer
Table(kind)   // inside map/geo/types/split_clients/charset_map
Unknown       // file of unknown context, see workspace-model.md
```

`ArgSpec` types drive completion, validation and hover on arguments:

| arg type         | example                                                          | used for                                 |
| ---------------- | ---------------------------------------------------------------- | ---------------------------------------- |
| `Flag`           | `on` / `off`                                                     | completion, validation                   |
| `Enum(values)`   | `gzip_proxied expired no-cache`, `ssl_protocols TLSv1.2 TLSv1.3` | completion, validation                   |
| `Size`           | `10m`, `512k`                                                    | validation, hover shows bytes            |
| `Time`           | `30s`, `1h30m`                                                   | validation, hover shows seconds          |
| `Number`         | `worker_connections 1024`                                        | validation                               |
| `Path`           | `root`, `include`, `ssl_certificate`                             | completion, document links               |
| `Url`            | `proxy_pass http://backend/`                                     | upstream reference completion and goto   |
| `VariableDef`    | `set $x ...`, `map ... $x`                                       | definition site of a variable            |
| `Regex`          | `location ~ ...`, `rewrite`                                      | PCRE validation, named-capture variables |
| `Ref(kind)`      | zone name, `log_format` name, named location                     | goto, references, rename, completion     |
| `Options(specs)` | `listen 443 ssl reuseport backlog=511`                           | completion of parameters, validation     |
| `Complex`        | any string that may contain variables                            | variable completion only                 |

## Where the data comes from (A14)

```text
nginx/nginx.org  (xml/en/docs/**/*.xml) ───┐                      ┌─▶ data/nginx.json   (committed)
nginx/nginx  (src/**/*.c, all release tags)├─▶ cargo xtask gen-db ─┤
nginx/njs  (nginx/*.c, newest tag) ────────┘                      └─▶ data/nginx-cross-check.txt
data/overlays/*.toml (hand-written) ───────────────────────────────▶ merged when loading
data/modules/*.toml (third-party, hand-written / semi-scraped) ─────▶ merged when loading
```

`data/` is `crates/nginx-conf-lang/data/`. `gen-db` keeps bare clones of the three repositories in
`target/xtask/sources/` and reads them from git objects, so every release tag is read without a
checkout. `--offline` skips fetching. A full run takes a few seconds.

### nginx.org XML docs

Every module page (`xml/en/docs/**/*.xml` with a `<module>` root, 104 of them) has one
`<directive>` element per directive, carrying `<syntax>`, `<default>`, `<context>` and
`<appeared-in>` children followed by prose paragraphs. This gives names, contexts as written for
humans, defaults and all the prose for hover. The prose is converted to Markdown, and links are
resolved the way the site's XSLT does it into absolute nginx.org URLs. Details that matter:

- The module name is the file stem. `ngx_http_api_module_head.xml` is a fragment, not a page.
- `<syntax block="yes">` marks a block directive. Several `<syntax>` elements are alternative forms.
- Commercial-only (NGINX Plus) is marked **only in prose**: a note "This module / directive /
  functionality / variable is available as part of our commercial subscription". "This module was
  available ..." marks superseded Plus modules. "This directive was available ... only" before a
  version means it is open source now. Parameters are marked the same way, which the scraper doesn't
  read.
- Context texts map to the names below. A bare `if` (rewrite module) is both `if` contexts,
  `server` on the core page (`error_log`) is every kind of server, and the empty `<context/>` of
  `include` is `any`. `oidc_provider`, `acme_issuer` and `mgmt` are blocks of NGINX Plus or of
  nginx-acme that the context set doesn't have. They are kept under made-up names
  (`http-oidc-provider`, ...) and listed in the cross-check report.
- One page can cover several C modules (the core page, upstream, http core), and one documented
  directive can be declared by several (`error_log` by four). Documentation and C are joined by
  directive name and overlapping contexts, never by page and module name.
- `<appeared-in>` on the njs, nginx-acme and nginx-otel pages holds _those packages'_ versions.
- `&mdash;` and `&nbsp;` come from the DTD and are substituted before parsing.

**Licence.** The `LICENSE` file of the nginx/nginx.org repository is the 2-clause BSD licence
(© 2002-2021 Igor Sysoev, © 2011-2026 Nginx, Inc., checked on 2026-12-11). Embedding the prose is
allowed. The copyright notice has to ship with the binary; [cli.md](cli.md#licence-notice) says how.
Re-check the file whenever the scraper is updated.

### nginx C sources

Each module declares an `ngx_command_t` array (njs declares its directives the same way, in the
`nginx/` directory of the njs repository):

```c
{ ngx_string("client_max_body_size"),
  NGX_HTTP_MAIN_CONF|NGX_HTTP_SRV_CONF|NGX_HTTP_LOC_CONF|NGX_CONF_TAKE1,
  ngx_conf_set_off_slot, ... },
```

The scraper extracts these entries without compiling anything (a tolerant regex-level parser is
enough). Comments, preprocessor lines and `#if 0` arms are dropped; both arms of every other `#if`
are kept. The entries give what the prose doesn't give reliably:

- **Exact contexts and arity** (`NGX_CONF_TAKE12`, `NGX_CONF_1MORE`, `NGX_CONF_FLAG`, `NGX_CONF_BLOCK`).
  Cross-checked against the XML. Where C is known it wins in `nginx.json`. Every disagreement is
  listed in the cross-check report (below), and an overlay entry settles it.
- **Argument type and repeatability**, inferred from the handler: `ngx_conf_set_flag_slot` is a
  flag, `_size_slot`/`_off_slot` a size, `_msec_slot`/`_sec_slot` a time, `_enum_slot` and
  `_bitmask_slot` an enum whose values come from the referenced `ngx_conf_enum_t` or
  `ngx_conf_bitmask_t` array. A handler that returns "is duplicate", itself or through a slot
  handler it calls, rejects a second occurrence. `_str_array_slot`, `_keyval_slot`,
  `_bitmask_slot` (it ORs the values together), `ngx_http_set_predicate_slot` and
  `ngx_http_types_slot` accept repeats. Other custom handlers leave `repeatable` unknown and get
  overlay entries. `tests/oracle/directive-db.toml` checks one directive per kind against nginx.
- **What a block contains**, from the block handler's `cf->cmd_type = NGX_..._CONF` assignment
  (`server` opens `http-server`, `if` opens either `if` context). A handler that sets `cf->handler`
  instead parses its own table (`map`, `geo`, `types`, `split_clients`, `charset_map`).
- **Deprecation**, from an `ngx_conf_deprecated_t` post (which names the replacement) or a handler
  that logs that its own directive is deprecated or obsolete.
- **Version history.** Running the extraction over every release tag of `nginx/nginx` (about 600)
  gives, for each directive, the releases that had it. That is more reliable than `<appeared-in>`
  and is the only source for `removed`. Releases are ordered by version number, so a stable branch
  sorts before the mainline it forked from. `since` is the first release of the newest unbroken run
  of releases that had the directive, and `removed` is the first release after the last one that
  had it. Sightings before a gap (a feature backported to an old stable branch, an unrelated early
  directive of the same name) are listed in the report and don't move `since`. A directive is
  followed across modules by name and overlapping contexts, since directives move (`imap` became
  `mail`, `spdy_*` moved into the HTTP/2 module).

### Generated output

`nginx.json` holds the sources (repository, tag, commit of nginx.org, nginx and njs), every nginx
release version, the module pages (with `source` `nginx-oss` or `nginx-plus`, and `package` for
njs, nginx-acme and nginx-otel), the directives and the variables. A directive entry has the fields
of `Directive` above, in their raw form: `contexts` as names, `arity` as `{min, max, counts}`
(`counts` only for gaps, as in `NGX_CONF_TAKE13`), `arg` as the handler's kind (`flag`, `size`,
`time`, `enum`, ...) with `values`, `handler`, `body` as `{kind: directives, contexts}` or
`{kind: table, table}`, `deprecated` as `{since, replacement}`. It also has `module` (the
documentation page, or the C module when undocumented), `c_module`, and `documented`. Entries
cover every documented directive, every undocumented one of the newest release (`documented:
false`), and every removed one. For directives of separately distributed modules, `since` stays
empty and `package_since` holds `<appeared-in>`, since `since` is compared with nginx versions.

`nginx-cross-check.txt` lists, by category, every place where the documentation and C disagree
or a fact needs a decision: contexts or arity that differ, documented directives missing from C,
undocumented ones, block bodies that couldn't be read, contexts outside the set, history gaps,
`<appeared-in>` that differs from history. It is committed next to `nginx.json` so its diff shows
up in review. Each category is marked `[settle]` (every entry needs a decision: an overlay, or a
scraper fix that makes it go away) or `[info]` (the generator already decided, the list is for
review: history gaps, undocumented directives, counts C allows beyond the documented syntax). The
loader's tests in the library require an overlay for each `[settle]` entry, so an unsettled
disagreement fails the tests once overlays exist, instead of failing the generation run.

### Overlays

TOML files in `crates/nginx-conf-lang/data/overlays/` patch or extend generated entries. They hold
facts no source states in machine-readable form:

- `inherit` semantics (which directives use array replacement, the `add_header` behaviour)
- `Ref` argument kinds (`proxy_cache` refers to a `keys_zone` from `proxy_cache_path`)
- deprecation replacements (`ssl on` → `listen ... ssl`)
- `Options` specs for `listen`, `server` in `upstream`, `proxy_cache_path` and similar

```toml
[[directive]]
module = "ngx_http_headers_module"
name = "add_header"
inherit = "array-replace"

[[directive]]
module = "ngx_http_proxy_module"
name = "proxy_cache"
args = [{ type = "ref", kind = "proxy-cache-zone" }]
```

Third-party modules (`data/modules/*.toml`) are whole entries in the same schema. The agentzh-style
READMEs of OpenResty modules have a regular `syntax:` / `default:` / `context:` / `phase:` layout,
so `xtask` can produce a first draft that is then corrected by hand.

### Formats (D4)

The scraped output is pretty-printed JSON with stable key order, so an nginx release shows up as a
readable diff. Overlays and third-party modules are TOML because people write them. At startup the
library deserialises the embedded JSON (`include_str!`) and merges the TOML, once, behind a
`LazyLock`. Measured cost should be a few milliseconds. If it isn't, switch to generating Rust
source from the same JSON.

User-supplied `extraDirectives` files use the same TOML schema and the same loader.

### Keeping it current

`cargo xtask gen-db` is run by hand after each nginx release, and the diff of both files is
reviewed and committed.
A scheduled GitHub workflow can run it weekly and open a pull request when the output changes.

## Variables

Embedded variables come from the same XML: every `<tag-name>` holding a `<var>`, which is mostly in
`<section id="variables">` but also inside directive descriptions (geoip, `log_format`). One
`<tag-name>` can hold several variables (`$tcpinfo_rtt`, ...). Three kinds:

- plain (`$host`, `$request_uri`)
- prefix families (`$http_<name>`, `$arg_<name>`, `$cookie_<name>`, `$sent_http_<name>`,
  `$upstream_http_<name>`, `$upstream_cookie_<name>`, `$sent_trailer_<name>`,
  `$upstream_trailer_<name>`). A family matches any suffix, and hover explains the family.
- regex captures (`$1`-`$9`) and named captures (`(?<name>...)`), which are defined by the analysis
  layer from the regexes in scope, not by the database

User-defined variables (`set`, `map`, `geo`, `split_clients`, `perl_set`, `js_set`,
`auth_request_set`, ...) are found by the analysis layer through `ArgSpec::VariableDef`.

## Versions (A18)

The `version` setting (`"1.26"`, `"1.27.3"`, default: the newest stable version in the database)
changes what the server reports:

- completion hides directives that appeared after the target or were removed before it
- a directive newer than the target is a warning: "`<name>` requires nginx 1.25.0, target is 1.24"
- a deprecated directive is a warning with a quick fix to its replacement when one exists
- hover always shows "since 1.x.y" regardless of the target

Third-party modules don't follow nginx versions. Their entries carry no version data in the first
iteration. The same holds for njs, nginx-acme and nginx-otel, which nginx documents but ships
separately: their `<appeared-in>` is kept as `package_since`, never as `since`.
