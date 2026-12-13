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

The model is in `crates/nginx-conf-lang/src/db/model.rs`. In short:

```rust
pub struct Directive {
    pub name: String,
    pub module: String,                // doc page (ngx_http_proxy_module), or C module if undocumented
    pub c_module: Option<String>,
    pub source: Source,                // NginxOss | NginxPlus | ThirdParty(project)
    pub package: Option<String>,       // njs, nginx-acme, nginx-otel
    pub documented: bool,
    pub contexts: ContextSet,          // bitset, see below
    pub body: Body,                    // None | Directives(ContextSet) | Table(TableKind) | Raw | Unknown
    pub arity: Option<Arity>,          // min, max (None = unbounded), counts with gaps
    pub args: Vec<ArgKind>,            // positional argument kinds ...
    pub rest: Option<ArgKind>,         // ... and the kind of every argument after them
    pub syntax: Vec<String>,           // display lines, as on nginx.org
    pub default: Option<String>,
    pub repeatable: Option<bool>,      // Some(false): a second occurrence is "is duplicate"
    pub inherit: Option<Inherit>,      // Merge | ArrayReplace | NotInherited
    pub since: Option<Version>,
    pub package_since: Option<Version>,
    pub deprecated: Option<Deprecation>, // since, replacement
    pub removed: Option<Version>,
    pub package_removed: Option<Version>,
    pub doc: Option<String>,           // Markdown, converted from the XML prose
    pub doc_url: Option<String>,       // nginx.org anchor or module README anchor
}
```

Strings are owned: the doc prose has escapes, so serde can't borrow it from the embedded JSON.
`None` means no source states the fact. That is common for `arity` (NGINX Plus and modules without
C sources), `repeatable` (custom handlers) and `inherit` (recorded for the important directives
only), and the analysis then stays silent instead of guessing. `deprecated.replacement` is a
directive name when a quick fix can rename the directive, otherwise text for the message.

Contexts follow nginx's own flags (`NGX_HTTP_MAIN_CONF`, `NGX_HTTP_SIF_CONF`, ...), plus the blocks
of nginx-acme and NGINX Plus that have no C sources:

```text
Main  Events
Http  HttpServer  HttpLocation  HttpIfInServer  HttpIfInLocation  HttpLimitExcept  HttpUpstream
HttpAcmeIssuer  HttpOidcProvider
Stream  StreamServer  StreamUpstream
Mail  MailServer
Mgmt
```

`any` in the data (`include`) is the set of all of them. A table body (`map`, `geo`, `types`,
`split_clients`, `charset_map`, and Plus `num_map`, `match`, nginx-otel `otel_exporter`) and a file
of unknown context (see workspace-model.md) are places the analysis layer tracks; no directive is
declared for them, so they are not in `ContextSet`.

Argument kinds drive completion, validation and hover on arguments. A directive's `args` list the
kinds by position and `rest` the kind of every further argument, so `ssl_protocols` is `rest:
Enum` and `access_log` is `args: [Path, Ref(log-format)]` with `rest: Options`.

| arg kind         | example                                                          | used for                                 |
| ---------------- | ---------------------------------------------------------------- | ---------------------------------------- |
| `Flag`           | `on` / `off`                                                     | completion, validation                   |
| `Enum(values)`   | `gzip_proxied expired no-cache`, `ssl_protocols TLSv1.2 TLSv1.3` | completion, validation                   |
| `Size`           | `10m`, `512k`                                                    | validation, hover shows bytes            |
| `Time`           | `30s`, `1h30m`                                                   | validation, hover shows seconds          |
| `Number`         | `worker_connections 1024`                                        | validation                               |
| `Path`           | `root`, `include`, `ssl_certificate`                             | completion, document links               |
| `Url`            | `proxy_pass http://backend/`                                     | upstream reference completion and goto   |
| `VariableDef`    | `set $x ...`, `map ... $x`                                       | definition site of a variable            |
| `Regex`          | `rewrite`, `fastcgi_split_path_info`                             | PCRE validation, named-capture variables |
| `Ref(kind)`      | `proxy_cache` zone, `access_log` format, `limit_req zone=`       | goto, references, rename, completion     |
| `Define(kind)`   | `keys_zone=name:size`, `log_format name`, `upstream name`        | the definition `Ref`s of its kind go to  |
| `Options(specs)` | `listen 443 ssl reuseport backlog=511`                           | completion of parameters, validation     |
| `Complex`        | any string that may contain variables                            | variable completion only                 |

Kinds of `Ref`/`Define`: `upstream`, `log-format`, the four cache zones, `limit-req-zone`,
`limit-conn-zone`. A zone's value is `name:size`, and `name` is what is defined. Named locations
(`@name`) aren't argument kinds: an argument starting with `@` in `try_files`, `error_page` and
the like is recognised by the analysis layer.

The loader derives kinds from the handler kind `gen-db` reads (`arg` in `nginx.json`): `flag`,
`enum`, `size`, `time`, `number`, `path` and `complex` give one argument of that kind, `bitmask`
and `predicate` a `rest`, `bufs` `[Number, Size]`, `keyval` two `Complex`. `string`, `access` and
`mime-types` stay unknown. Overlays replace `args` and `rest` where that is wrong or missing. The
table is `data/handler-args.toml` (hand-written), which `cargo xtask draft-module` reads as well,
so a module draft gets the kinds the loader would derive.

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
  `include` is `any`. `acme_issuer`, `oidc_provider` and `mgmt` (blocks of nginx-acme and NGINX
  Plus) are `http-acme-issuer`, `http-oidc-provider` and `mgmt`. Any other context text gets a
  made-up name and a `[settle]` entry in the cross-check report.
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
  `ngx_conf_bitmask_t` array, which may be in another file of the release
  (`ngx_http_upstream_cache_method_mask` in `ngx_http_upstream.c`). A handler that returns "is duplicate", itself or through a slot
  handler it calls, rejects a second occurrence. `_str_array_slot`, `_keyval_slot`,
  `_bitmask_slot` (it ORs the values together), `ngx_http_set_predicate_slot` and
  `ngx_http_types_slot` accept repeats. Other custom handlers leave `repeatable` unknown, with no
  overlay entries (A48): a duplicate-directive check skips those directives.
  `tests/oracle/directive-db.toml` checks one directive per kind against nginx.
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

### Overlays and module files

TOML files in `crates/nginx-conf-lang/data/overlays/` patch generated entries. They hold facts no
source states in machine-readable form, and the decisions on the cross-check report:

- `cross-check.toml`: one entry per `[settle]` entry of the report, setting the field its category
  is about (`arity`, `body`, `contexts`, `deprecated`, `removed`/`package_removed`). A test
  requires it, and another requires an oracle case in `tests/oracle/directive-db.toml` that
  confirms its value (A50). The exceptions are listed in that test: NGINX Plus modules and
  nginx-otel, which the oracle's image lacks, and deprecations, which `nginx -t` doesn't report.
- `inherit.toml`: `inherit`, read from the merge functions of the nginx sources (the entries give
  file and line), for the directives where it surprises people: `add_header` and the other lists
  that an inner occurrence replaces, rewrite-module directives that are never inherited.
- `args.toml`: `Ref`/`Define` pairs (`proxy_cache` refers to `keys_zone` of `proxy_cache_path`),
  `Url` for the `*_pass` directives, `VariableDef` for the directives that define a variable at a
  fixed position (`set`, `map`, `split_clients`, `perl_set`, `js_set`, `js_var`,
  `auth_request_set`, `json_set`, and the Plus ones), `Regex` for `rewrite` and
  `fastcgi_split_path_info`, and the `Options` around them. `geo [$address] $variable`, `num_map`
  and `location ~ regex` don't fit a kind per position: the variable is the last argument, the
  regex follows a modifier. The analysis layer (`analysis::symbols`) reads those itself.
  lua-nginx-module's `set_by_lua*` get their `VariableDef` in its module file. Since S21 also
  `Path` for every argument that names a file or directory on disk and that a `string` or custom
  handler reads (`root`, `alias`, the `ssl_*` files, `error_log`, `load_module`, about 80, and the
  `*_by_lua_file` ones in the module file), but not the URIs of `try_files` and `index` or the
  cookie paths of `proxy_cookie_path` and `userid_path`; `Flag` or `Enum` for the custom handlers
  that take only fixed words (`starttls`, `protocol`, `js_engine`, `least_time`, ...), each value
  check confirmed by an oracle case except nginx-otel's, which the oracle has no image for. Not
  for an obsolete directive nginx ignores whatever its value (`http2_push_preload`,
  `lua_load_resty_core`, oracle cases too); and the
  `Options` of `listen` (http, stream, mail) and of `server` in `upstream`, NGINX Plus parameters
  left out. Those `Options` drive completion only: the value check doesn't read `Options`, so an
  unknown parameter is still not reported (D28).
- `variables.toml`: embedded variables the documentation leaves out (`[[variable]]` entries, only
  allowed in overlays), each backed by the corpus or an oracle case: stream's `$server_name` (D89).
- `repeatable.toml`: directives the scraper calls not repeatable because their handler returns
  "is duplicate", though only on a conflict between two occurrences (`limit_req` with the same
  zone twice, `proxy_redirect off` next to a rule). Each is confirmed by a "repeat ..." oracle
  case. The S11 corpus run found them; the other custom handlers with "is duplicate" (about 90)
  are unverified, and a corpus file or an oracle case that repeats one shows which are wrong.

Not done yet: checking `Options` parameters (D28), and deprecation replacements that are not a
directive (`ssl on` → `listen ... ssl`, removed in 1.25.1 anyway).

Overlays only patch: an entry for a `(module, name)` that doesn't exist fails to load, so typos and
entries a regeneration made stale are caught. Every key is checked (unknown keys, contexts, kinds
are errors), and `note` holds the reason, which the loader ignores. `since`/`removed` are refused on
a package's directive and `package_since`/`package_removed` on any other (A42).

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

Third-party modules (`data/modules/*.toml`) are whole entries in the same schema, with a
`[module]` table (`name`, `project`, `url`) that makes their source `ThirdParty(project)`. A module
file only adds: redefining an existing directive or module fails, and nginx versions are refused.
`extraDirectives` files will load the same way (`Database::add_module_file`).

`cargo xtask draft-module <checkout> <url>` writes a first draft that is then corrected by hand.
Contexts, arity, block-ness, argument kind and repeatability come from the module's
`ngx_command_t` arrays, read by the `gen-db` scraper, so C wins as it does for nginx. Syntax lines,
defaults and prose come from the agentzh-style README (`syntax:` / `default:` / `context:` /
`phase:`). Where the README's contexts differ, the draft says so in a comment; the OpenResty
oracle cases in `tests/oracle/directive-db.toml` confirmed C in each case checked
(`lua_check_client_abort` in `if`, `ssl_certificate_by_lua_block` in `http`). Shipped so far:
lua-nginx-module (with the README's deprecations of the non-`_block` forms added by hand) and
headers-more-nginx-module. Each has its licence in `THIRD_PARTY_NOTICES.md`, which a test checks.

### Formats (D4)

The scraped output is pretty-printed JSON with stable key order, so an nginx release shows up as a
readable diff. Overlays and third-party modules are TOML because people write them. At startup the
library deserialises the embedded JSON (`include_str!`) and merges the TOML, once, behind a
`LazyLock`. Measured on 2026-12-11 (`cargo bench -p nginx-conf-lang --bench db_load`, release
build): 3.3 ms median for 1.4 MB of JSON, three overlays and two modules. If that grows past what a
server start tolerates, switch to generating Rust source from the same JSON.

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

User-defined variables (`set`, `map`, `split_clients`, `perl_set`, `js_set`, `js_var`,
`auth_request_set`, ...) are found by the analysis layer through `ArgKind::VariableDef`, and those
of `geo` from its last argument.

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
