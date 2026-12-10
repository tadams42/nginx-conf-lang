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
nginx/nginx.org  (xml/en/docs/**/*.xml) ──┐
                                          ├─▶ cargo xtask gen-db ─▶ data/nginx.json   (committed)
nginx/nginx  (src/**/*.c, all release tags)┘
data/overlays/*.toml (hand-written) ───────────────────────────────▶ merged when loading
data/modules/*.toml (third-party, hand-written / semi-scraped) ─────▶ merged when loading
```

### nginx.org XML docs

Every module page is an XML file with one `<directive>` element per directive, carrying `<syntax>`,
`<default>`, `<context>` and `<appeared-in>` children followed by prose paragraphs. A
`<section id="variables">` lists the embedded variables. The XML also marks commercial-only
directives. This gives names, contexts as written for humans, defaults, `since` versions and all the
prose for hover. The prose is converted to Markdown, and internal links are turned into absolute
nginx.org URLs.

**To verify before scraping:** the licence of the nginx.org site content. The site's source is
described as originally written by Igor Sysoev under the 2-clause BSD licence, but the repository's
own `LICENSE` file has to be read and its terms followed (attribution in a `THIRD_PARTY.md` and in
the binaries' `--version --verbose` output, or whatever it asks).

### nginx C sources

Each module declares an `ngx_command_t` array:

```c
{ ngx_string("client_max_body_size"),
  NGX_HTTP_MAIN_CONF|NGX_HTTP_SRV_CONF|NGX_HTTP_LOC_CONF|NGX_CONF_TAKE1,
  ngx_conf_set_off_slot, ... },
```

The scraper extracts these entries without compiling anything (a tolerant regex-level parser is
enough). They give three things the prose doesn't give reliably:

- **Exact contexts and arity** (`NGX_CONF_TAKE12`, `NGX_CONF_1MORE`, `NGX_CONF_FLAG`, `NGX_CONF_BLOCK`).
  Cross-checked against the XML. A disagreement fails the generation run, and an overlay entry
  settles it.
- **Argument type and repeatability**, inferred from the handler: `ngx_conf_set_flag_slot` is a
  flag, `_size_slot` a size, `_msec_slot`/`_sec_slot` a time, `_enum_slot` an enum whose values come
  from the referenced `ngx_conf_enum_t` array. The scalar slot handlers reject a second occurrence
  ("is duplicate"), while `_str_array_slot` and `_keyval_slot` accept repeats. Custom handlers get
  overlay entries.
- **Version history.** Running the extraction over every release tag of `nginx/nginx` gives, for
  each directive, the first and last version that had it. That is more reliable than
  `<appeared-in>` and is the only source for `removed`.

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

`cargo xtask gen-db` is run by hand after each nginx release, and the diff is reviewed and committed.
A scheduled GitHub workflow can run it weekly and open a pull request when the output changes.

## Variables

Embedded variables come from the same XML sections. Three kinds:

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
iteration.
