//! The types of the directive database.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use super::Version;

/// A block a directive can appear in, after nginx's own flags (`NGX_HTTP_MAIN_CONF`,
/// `NGX_HTTP_SIF_CONF`, ...). The names are those of `nginx.json` and the TOML files.
///
/// A table body (`map`, `types`, ...) and a file of unknown context are not in this list: they are
/// places in a file, which the analysis layer tracks. No directive is declared for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Context {
    Main,
    Events,
    Http,
    HttpServer,
    HttpLocation,
    HttpIfInServer,
    HttpIfInLocation,
    HttpLimitExcept,
    HttpUpstream,
    /// `acme_issuer` of nginx-acme.
    HttpAcmeIssuer,
    /// `oidc_provider`, NGINX Plus.
    HttpOidcProvider,
    Stream,
    StreamServer,
    StreamUpstream,
    Mail,
    MailServer,
    /// `mgmt`, NGINX Plus.
    Mgmt,
}

impl Context {
    pub const ALL: [Self; 17] = [
        Self::Main,
        Self::Events,
        Self::Http,
        Self::HttpServer,
        Self::HttpLocation,
        Self::HttpIfInServer,
        Self::HttpIfInLocation,
        Self::HttpLimitExcept,
        Self::HttpUpstream,
        Self::HttpAcmeIssuer,
        Self::HttpOidcProvider,
        Self::Stream,
        Self::StreamServer,
        Self::StreamUpstream,
        Self::Mail,
        Self::MailServer,
        Self::Mgmt,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Events => "events",
            Self::Http => "http",
            Self::HttpServer => "http-server",
            Self::HttpLocation => "http-location",
            Self::HttpIfInServer => "http-if-in-server",
            Self::HttpIfInLocation => "http-if-in-location",
            Self::HttpLimitExcept => "http-limit-except",
            Self::HttpUpstream => "http-upstream",
            Self::HttpAcmeIssuer => "http-acme-issuer",
            Self::HttpOidcProvider => "http-oidc-provider",
            Self::Stream => "stream",
            Self::StreamServer => "stream-server",
            Self::StreamUpstream => "stream-upstream",
            Self::Mail => "mail",
            Self::MailServer => "mail-server",
            Self::Mgmt => "mgmt",
        }
    }

    #[expect(
        clippy::as_conversions,
        reason = "a fieldless enum's discriminant, at most 16"
    )]
    const fn bit(self) -> u32 {
        // `ALL` lists the variants in declaration order, so this is the variant's index.
        1 << (self as u32)
    }
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.name()) }
}

impl FromStr for Context {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|c| c.name() == s)
            .ok_or_else(|| format!("unknown context {s:?}"))
    }
}

/// A set of [`Context`]s. [`ContextSet::ANY`] (`any` in the data, for `include`) holds them all.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ContextSet(u32);

impl ContextSet {
    pub const EMPTY: Self = Self(0);
    pub const ANY: Self = {
        let mut bits = 0;
        let mut i = 0;
        while i < Context::ALL.len() {
            bits |= Context::ALL[i].bit();
            i += 1;
        }
        Self(bits)
    };

    #[must_use]
    pub const fn contains(self, context: Context) -> bool { self.0 & context.bit() != 0 }

    #[must_use]
    pub const fn is_empty(self) -> bool { self.0 == 0 }

    #[must_use]
    pub const fn is_any(self) -> bool { self.0 == Self::ANY.0 }

    #[must_use]
    pub const fn with(self, context: Context) -> Self { Self(self.0 | context.bit()) }

    #[must_use]
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }

    #[must_use]
    pub const fn intersection(self, other: Self) -> Self { Self(self.0 & other.0) }

    pub fn iter(self) -> impl Iterator<Item = Context> {
        Context::ALL.into_iter().filter(move |c| self.contains(*c))
    }

    /// Parses the names of the data files, `any` included.
    ///
    /// # Errors
    ///
    /// The first name that is no context.
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Result<Self, String> {
        let mut set = Self::EMPTY;
        for name in names {
            match name.as_ref() {
                "any" => set = Self::ANY,
                name => set = set.with(name.parse()?),
            }
        }
        Ok(set)
    }
}

impl FromIterator<Context> for ContextSet {
    fn from_iter<T: IntoIterator<Item = Context>>(iter: T) -> Self {
        iter.into_iter().fold(Self::EMPTY, Self::with)
    }
}

impl fmt::Debug for ContextSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_any() {
            return f.write_str("{any}");
        }
        f.debug_set()
            .entries(self.iter().map(Context::name))
            .finish()
    }
}

/// Who makes a module.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    NginxOss,
    /// NGINX Plus (commercial). Recognised, so diagnostics can say so, but never completed.
    NginxPlus,
    /// A third-party module, named by its project (`lua-nginx-module`).
    ThirdParty(String),
}

/// What a module page or definition file describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    /// `ngx_http_proxy_module`, `ngx_http_lua_module`, ...
    pub name:    String,
    pub source:  Source,
    /// The separately distributed package the module ships in (`njs`, `nginx-acme`,
    /// `nginx-otel`). Its versions are not nginx versions.
    pub package: Option<String>,
    /// Documentation page.
    pub url:     String,
}

/// What follows a directive's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// `;`, not a block.
    None,
    /// A block of directives. `if` opens either `if` context, depending on where it is.
    Directives(ContextSet),
    /// A block of entries that are not directives, read by the module itself.
    Table(TableKind),
    /// A block nginx doesn't parse at all (`content_by_lua_block`), see `syntax.md`.
    Raw,
    /// A block whose contents no source tells. The tests require an overlay for each.
    Unknown,
}

/// The kinds of table blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableKind {
    CharsetMap,
    Geo,
    Map,
    SplitClients,
    Types,
    /// NGINX Plus `num_map`.
    NumMap,
    /// NGINX Plus `match` (health check conditions).
    Match,
    /// nginx-otel `otel_exporter`.
    OtelExporter,
}

impl TableKind {
    /// The name in the data files: `map`, `charset_map`, ...
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CharsetMap => "charset_map",
            Self::Geo => "geo",
            Self::Map => "map",
            Self::SplitClients => "split_clients",
            Self::Types => "types",
            Self::NumMap => "num_map",
            Self::Match => "match",
            Self::OtelExporter => "otel_exporter",
        }
    }
}

/// How many arguments a directive takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arity {
    pub min:    u8,
    /// `None`: no upper limit.
    pub max:    Option<u8>,
    /// The only allowed counts, when they have a gap (`NGX_CONF_TAKE13`).
    pub counts: Option<Vec<u8>>,
}

impl Arity {
    #[must_use]
    pub fn allows(&self, count: usize) -> bool {
        if let Some(counts) = &self.counts {
            return counts.iter().any(|c| usize::from(*c) == count);
        }
        count >= usize::from(self.min) && self.max.is_none_or(|max| count <= usize::from(max))
    }
}

/// What one argument is, for completion, validation, hover and references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgKind {
    /// `on` or `off`.
    Flag,
    /// One of a fixed set of words.
    Enum(Vec<String>),
    /// `10m`, `512k`.
    Size,
    /// `30s`, `1h30m`.
    Time,
    Number,
    /// A file or directory.
    Path,
    /// `proxy_pass http://backend/`: may name an upstream.
    Url,
    /// Defines a variable (`set $x`).
    VariableDef,
    /// A PCRE.
    Regex,
    /// Refers to something a [`ArgKind::Define`] of the same kind names.
    Ref(RefKind),
    /// Names something [`ArgKind::Ref`]s refer to. For a zone, the value is `name:size` and
    /// `name` is the definition.
    Define(RefKind),
    /// Words and `key=value` parameters, in any order.
    Options(Vec<OptionSpec>),
    /// Any string, which may contain variables.
    Complex,
}

/// A parameter of [`ArgKind::Options`]: a bare word (`ssl`) when `value` is `None`, otherwise
/// `name=value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionSpec {
    pub name:  String,
    pub value: Option<ArgKind>,
}

/// The kinds of named things directives define and refer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefKind {
    /// `upstream` blocks, separately for `http` and `stream`.
    Upstream,
    LogFormat,
    ProxyCacheZone,
    FastcgiCacheZone,
    UwsgiCacheZone,
    ScgiCacheZone,
    LimitReqZone,
    LimitConnZone,
}

/// How a directive's setting reaches nested blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Inherit {
    /// A single value: an inner setting wins, otherwise the outer one applies.
    Merge,
    /// A list built by repeating the directive: any occurrence at the inner level replaces the
    /// whole outer list (the `add_header` surprise).
    ArrayReplace,
    /// Each level sees only its own (rewrite module code, handlers).
    NotInherited,
}

/// A directive that still works but is on its way out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Deprecation {
    /// The nginx release that deprecated it, when known.
    pub since:       Option<Version>,
    /// What to use instead. A directive name when the quick fix can rename the directive,
    /// otherwise text for the message (`listen ... ssl`).
    pub replacement: Option<String>,
}

/// One directive of one module. Names are not unique: `server` in `http` and in `upstream` are
/// different directives, so lookups go by name and context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub name:            String,
    /// The documentation page (`ngx_http_proxy_module`), or the C module when undocumented.
    pub module:          String,
    /// The C module that declares it, when C sources were read.
    pub c_module:        Option<String>,
    pub source:          Source,
    /// See [`Module::package`].
    pub package:         Option<String>,
    pub documented:      bool,
    pub contexts:        ContextSet,
    pub body:            Body,
    /// `None` when no source states it (NGINX Plus, packages without C sources).
    pub arity:           Option<Arity>,
    /// Positional arguments, see [`Directive::arg`].
    pub args:            Vec<ArgKind>,
    /// What every argument after `args` is.
    pub rest:            Option<ArgKind>,
    /// Display lines, as on nginx.org.
    pub syntax:          Vec<String>,
    pub default:         Option<String>,
    /// `Some(false)`: a second occurrence in one block is "is duplicate". `None`: not known.
    pub repeatable:      Option<bool>,
    /// `None`: not recorded.
    pub inherit:         Option<Inherit>,
    /// First nginx release of the newest unbroken run that had it. Never set for packages.
    pub since:           Option<Version>,
    /// For a package's directive, its `<appeared-in>`, in package versions.
    pub package_since:   Option<Version>,
    pub deprecated:      Option<Deprecation>,
    /// First nginx release without it.
    pub removed:         Option<Version>,
    /// For a package's directive, the package release that removed it.
    pub package_removed: Option<Version>,
    /// Markdown.
    pub doc:             Option<String>,
    pub doc_url:         Option<String>,
}

impl Directive {
    /// The kind of argument `index` (from 0), when known.
    #[must_use]
    pub fn arg(&self, index: usize) -> Option<&ArgKind> {
        self.args.get(index).or(self.rest.as_ref())
    }

    #[must_use]
    pub const fn is_block(&self) -> bool { !matches!(self.body, Body::None) }

    /// Gone from current nginx, or from the current release of its package.
    #[must_use]
    pub const fn is_removed(&self) -> bool {
        self.removed.is_some() || self.package_removed.is_some()
    }
}

/// An embedded variable, or a family of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    /// Without `$`. For a prefix family, the prefix (`http_`).
    pub name:    String,
    pub module:  String,
    pub source:  Source,
    pub package: Option<String>,
    /// A family: `$http_<name>` matches any `$http_...`.
    pub prefix:  bool,
    /// Markdown.
    pub doc:     Option<String>,
    pub doc_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(clippy::as_conversions, reason = "the discriminant is what `bit` uses")]
    fn all_lists_every_context_at_its_index() {
        for (index, context) in Context::ALL.into_iter().enumerate() {
            assert_eq!(context as usize, index, "{context}");
            assert_eq!(context.name().parse(), Ok(context));
        }
        assert_eq!(ContextSet::ANY.iter().count(), Context::ALL.len());
        assert_eq!(ContextSet::from_names(&["any"]), Ok(ContextSet::ANY));
    }
}
