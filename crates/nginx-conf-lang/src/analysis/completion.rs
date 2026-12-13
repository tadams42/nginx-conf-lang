//! Argument completion (`language-server.md`, "Completion"): what the cursor is at among a
//! directive's arguments, and the fixed words that fit there. What the configuration and the disk
//! hold (variables, upstreams, named locations, zones, files) is asked for in a [`Want`], for a
//! front end to look up in `config::symbols` and `workspace`.

use std::ops::Range;
use std::sync::LazyLock;

use super::args::LOCATION_MODIFIERS;
use super::context::{Place, name, place_at, resolve};
use super::cursor::{argument_at, name_slot};
use super::symbols::{Kind, Protocol, takes_variables};
use crate::db::{ArgKind, Database, OptionSpec, RefKind, TableKind};
use crate::syntax::ast::{self, AstNode};
use crate::syntax::{SyntaxKind, parse};

/// What to offer at a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The bytes a candidate replaces: the word under the cursor (inside its quotes), the name
    /// after `$` or `@`, the value after `=`, a URL's host, or the last component of a path.
    pub range: Range<usize>,
    /// What was typed of it, up to the cursor.
    pub typed: String,
    pub wants: Vec<Want>,
}

/// One kind of candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// Fixed words, in this order.
    Words(Vec<Word>),
    /// The variables of `protocol`: embedded ones and those the configuration defines.
    Variables(Protocol),
    /// The names of `kind` the configuration defines for `protocol`.
    Names(Kind, Protocol),
    /// Files and directories in the directory `dir` names: the value typed up to its last `/`,
    /// or empty. An absolute `dir` is a deployed path, to go through the path mappings. A relative
    /// one is listed only when `relative` is set (`include`, which resolves against the root's
    /// directory, A117).
    Paths { dir: String, relative: bool },
}

/// A fixed word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    /// The text inserted.
    pub label:  String,
    /// One line about it: a status's reason phrase, a MIME type's extensions, ...
    pub detail: Option<String>,
    pub kind:   WordKind,
}

/// What a [`Word`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    /// A value of a `Flag` or `Enum` argument.
    Value,
    /// A parameter of an `Options` argument: `ssl`, or `backlog=` with its `=`.
    Parameter,
    /// A `location` modifier.
    Modifier,
    /// An HTTP status code.
    Status,
    /// A header name.
    Header,
    /// A MIME type in `types { }`.
    MimeType,
    /// A URL scheme, `http://`.
    Scheme,
}

impl Word {
    fn new(label: impl Into<String>, kind: WordKind) -> Self {
        Self {
            label: label.into(),
            detail: None,
            kind,
        }
    }

    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// What to offer at byte `offset` of `file`, whose top level is `top`, when it is among a
/// directive's arguments or at the start of a `types { }` entry. `None` where a directive name
/// goes in a block of directives (the front end lists those), in comments, raw bodies, and where
/// nothing is known.
#[must_use]
pub fn request(
    db: &Database, file: &ast::SourceFile, offset: usize, top: Place,
) -> Option<Request> {
    let root = file.syntax();
    let text = root.to_string();
    if let Some(range) = name_slot(root, offset) {
        return match place_at(db, file, offset, top) {
            Place::Table(TableKind::Types) => {
                Some(Request {
                    typed: text.get(range.start..offset).unwrap_or_default().to_owned(),
                    range,
                    wants: vec![Want::Words(mime_types())],
                })
            }
            _ => None,
        };
    }
    let (directive, index) = argument_at(root, offset)?;
    let start = usize::from(directive.syntax().text_range().start());
    let place = place_at(db, file, start, top);
    let args: Vec<ast::Arg> = directive.args().collect();
    let word = Slot::at(&text, args.get(index), offset)?;
    let typed = word.typed(&text, offset);

    if let Some(name_start) = variable_start(typed) {
        let protocol = protocol_of(db, file, &directive, place, top)?;
        if !takes_variables(db, &directive, place, index) {
            return None;
        }
        let start = word.start + name_start;
        return Some(Request {
            range: start..name_end(&text, start, word.end),
            typed: typed.get(name_start..).unwrap_or_default().to_owned(),
            wants: vec![Want::Variables(protocol)],
        });
    }

    let Place::Directives(contexts) = place else {
        return None;
    };
    let at = Arg {
        text: &text,
        name: name(&directive).unwrap_or_default(),
        args,
        index,
        word,
        typed,
        protocol: Protocol::of(contexts),
    };
    if let Some(request) = at.by_name() {
        return Some(request);
    }
    let entries = resolve(db, &directive, contexts);
    at.by_kind(entries.iter().find_map(|e| e.arg(index))?)
}

/// The argument at the cursor, in a block of directives.
struct Arg<'t> {
    text:     &'t str,
    /// The directive's name.
    name:     String,
    args:     Vec<ast::Arg>,
    index:    usize,
    word:     Slot,
    typed:    &'t str,
    protocol: Option<Protocol>,
}

impl Arg<'_> {
    /// A request replacing the whole word.
    fn whole(&self, wants: Vec<Want>) -> Request {
        Request {
            range: self.word.start..self.word.end,
            typed: self.typed.to_owned(),
            wants,
        }
    }

    /// The other arguments, unquoted and lowercased.
    fn others(&self) -> Vec<String> {
        self.args
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.index)
            .map(|(_, a)| super::args::unquote(a).to_ascii_lowercase())
            .collect()
    }

    /// What the directive's name alone tells: `location` modifiers, named locations, status
    /// codes, header names.
    fn by_name(&self) -> Option<Request> {
        let (name, index, typed) = (self.name.as_str(), self.index, self.typed);
        match name {
            "location" if index == 0 => {
                let words = LOCATION_MODIFIERS
                    .iter()
                    .chain(&["@"])
                    .map(|m| Word::new(*m, WordKind::Modifier))
                    .collect();
                Some(self.whole(vec![Want::Words(words)]))
            }
            "try_files" | "error_page" | "post_action" if typed.starts_with('@') => {
                let start = self.word.start + 1;
                Some(Request {
                    range: start..self.word.end,
                    typed: typed.get(1..).unwrap_or_default().to_owned(),
                    wants: vec![Want::Names(Kind::NamedLocation, self.protocol?)],
                })
            }
            "return" if index == 0 && self.protocol == Some(Protocol::Http) => {
                Some(self.whole(vec![Want::Words(statuses(0))]))
            }
            // nginx takes 300 to 599 here.
            "error_page" if typed.chars().all(|c| c.is_ascii_digit()) => {
                Some(self.whole(vec![Want::Words(statuses(300))]))
            }
            "add_header" if index == 0 => headers(&RESPONSE_HEADERS, name, &self.word, typed),
            "more_set_headers" => headers(&RESPONSE_HEADERS, name, &self.word, typed),
            "proxy_set_header" | "grpc_set_header" if index == 0 => {
                headers(&REQUEST_HEADERS, name, &self.word, typed)
            }
            "more_set_input_headers" => headers(&REQUEST_HEADERS, name, &self.word, typed),
            _ => None,
        }
    }

    /// What the argument's kind tells.
    fn by_kind(&self, kind: &ArgKind) -> Option<Request> {
        let (word, typed) = (&self.word, self.typed);
        match kind {
            ArgKind::Flag => Some(self.whole(vec![Want::Words(values(&["on", "off"], &[]))])),
            ArgKind::Enum(list) if !list.is_empty() => {
                Some(self.whole(vec![Want::Words(values(list, &self.others()))]))
            }
            ArgKind::Options(specs) => {
                let Some(eq) = typed.find('=') else {
                    return Some(self.whole(vec![Want::Words(parameters(specs, &self.others()))]));
                };
                let key = typed.get(..eq).unwrap_or_default();
                let value = specs.iter().find(|s| s.name == key)?.value.as_ref()?;
                let start = word.start + eq + 1;
                Some(Request {
                    range: start..word.end,
                    typed: typed.get(eq + 1..).unwrap_or_default().to_owned(),
                    wants: value_wants(value, self.protocol)?,
                })
            }
            ArgKind::Ref(_) => Some(self.whole(value_wants(kind, self.protocol)?)),
            ArgKind::Url => url(self.text, &self.name, word, typed, self.protocol?),
            ArgKind::Path => {
                let slash = typed.rfind('/').map_or(0, |i| i + 1);
                let start = word.start + slash;
                let end = self
                    .text
                    .get(start..word.end)
                    .and_then(|rest| rest.find('/'))
                    .map_or(word.end, |i| start + i);
                Some(Request {
                    range: start..end,
                    typed: typed.get(slash..).unwrap_or_default().to_owned(),
                    wants: vec![Want::Paths {
                        dir:      typed.get(..slash).unwrap_or_default().to_owned(),
                        relative: self.name == "include",
                    }],
                })
            }
            _ => None,
        }
    }
}

/// The bytes of the argument at the cursor, inside its quotes: a new, empty one when the cursor
/// isn't in or at the end of one.
struct Slot {
    start: usize,
    end:   usize,
}

impl Slot {
    /// The slot of `arg` at `offset`, or `None` when the cursor is outside its quotes: before
    /// the opening one or after the closing one, where nothing can be inserted into it.
    fn at(text: &str, arg: Option<&ast::Arg>, offset: usize) -> Option<Self> {
        let empty = Self {
            start: offset,
            end:   offset,
        };
        let Some(arg) = arg else {
            return Some(empty);
        };
        let token = arg.token();
        let range = token.text_range();
        let (mut start, mut end) = (usize::from(range.start()), usize::from(range.end()));
        if offset < start || end < offset {
            return Some(empty);
        }
        if token.kind() == SyntaxKind::QuotedString {
            let quote = text.get(start..=start).unwrap_or_default();
            start += 1;
            if end > start && text.get(end - 1..end) == Some(quote) {
                end -= 1;
            }
            if offset < start || end < offset {
                return None;
            }
        }
        Some(Self { start, end })
    }

    fn typed<'t>(&self, text: &'t str, offset: usize) -> &'t str {
        text.get(self.start..offset).unwrap_or_default()
    }
}

/// Where the variable name being typed starts in `typed`: after its last `$` or `${`, when only
/// name characters follow.
fn variable_start(typed: &str) -> Option<usize> {
    let dollar = typed.rfind('$')?;
    let after = dollar + 1;
    let after = if typed.get(after..=after) == Some("{") {
        after + 1
    } else {
        after
    };
    typed
        .get(after..)?
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        .then_some(after)
}

/// Where the name that starts at `start` ends, at most at `end`.
fn name_end(text: &str, start: usize, end: usize) -> usize {
    let len = text
        .get(start..end)
        .unwrap_or_default()
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    start + len
}

/// The protocol of `directive` in `place`: for a table entry, that of the table's directive.
fn protocol_of(
    db: &Database, file: &ast::SourceFile, directive: &ast::Directive, place: Place, top: Place,
) -> Option<Protocol> {
    match place {
        Place::Directives(contexts) => Protocol::of(contexts),
        Place::Table(_) => {
            let table = directive
                .syntax()
                .ancestors()
                .skip(1)
                .find_map(ast::Directive::cast)?;
            let start = usize::from(table.syntax().text_range().start());
            match place_at(db, file, start, top) {
                Place::Directives(contexts) => Protocol::of(contexts),
                _ => None,
            }
        }
        Place::Raw => None,
    }
}

/// What a value of `kind` wants: words for a flag or enum, names for a reference (with `off`
/// for a cache, and the predefined `combined` log format in http).
fn value_wants(kind: &ArgKind, protocol: Option<Protocol>) -> Option<Vec<Want>> {
    Some(match kind {
        ArgKind::Flag => vec![Want::Words(values(&["on", "off"], &[]))],
        ArgKind::Enum(list) if !list.is_empty() => vec![Want::Words(values(list, &[]))],
        ArgKind::Ref(ref_kind) => {
            let protocol = protocol?;
            let kind = match ref_kind {
                RefKind::Upstream => Kind::Upstream,
                other => Kind::Ref(*other),
            };
            let mut wants = vec![Want::Names(kind, protocol)];
            let extra = match ref_kind {
                RefKind::LogFormat if protocol == Protocol::Http => Some("combined"),
                RefKind::ProxyCacheZone
                | RefKind::FastcgiCacheZone
                | RefKind::UwsgiCacheZone
                | RefKind::ScgiCacheZone => Some("off"),
                _ => None,
            };
            wants.extend(extra.map(|w| Want::Words(vec![Word::new(w, WordKind::Value)])));
            wants
        }
        _ => return None,
    })
}

/// The words of `list` not among `used` (lowercased), for a list that takes each once.
fn values<S: AsRef<str>>(list: &[S], used: &[String]) -> Vec<Word> {
    list.iter()
        .map(AsRef::as_ref)
        .filter(|v| !used.contains(&v.to_ascii_lowercase()))
        .map(|v| Word::new(v, WordKind::Value))
        .collect()
}

/// The parameters of `specs` no other argument (lowercased) sets yet: `name`, or `name=` for one
/// with a value.
fn parameters(specs: &[OptionSpec], used: &[String]) -> Vec<Word> {
    specs
        .iter()
        .filter(|spec| {
            !used
                .iter()
                .any(|u| u.split('=').next() == Some(spec.name.as_str()))
        })
        .map(|spec| {
            let label = if spec.value.is_some() {
                format!("{}=", spec.name)
            } else {
                spec.name.clone()
            };
            Word::new(label, WordKind::Parameter)
        })
        .collect()
}

/// A URL argument: an upstream's name after the scheme. `proxy_pass` in http needs a scheme,
/// which is offered until one is typed; `grpc_pass` and `uwsgi_pass` may have one.
fn url(text: &str, name: &str, word: &Slot, typed: &str, protocol: Protocol) -> Option<Request> {
    let schemes: &[&str] = match (name, protocol) {
        ("proxy_pass", Protocol::Http) => &["http://", "https://"],
        ("grpc_pass", _) => &["grpc://", "grpcs://"],
        ("uwsgi_pass", _) => &["uwsgi://", "suwsgi://"],
        _ => &[],
    };
    let required = name == "proxy_pass" && protocol == Protocol::Http;
    if let Some(at) = typed.find("://") {
        let host = typed.get(at + 3..).unwrap_or_default();
        if host.contains(['/', ':']) {
            return None;
        }
        let start = word.start + at + 3;
        let end = text
            .get(start..word.end)
            .and_then(|rest| rest.find(['/', ':']))
            .map_or(word.end, |i| start + i);
        return Some(Request {
            range: start..end,
            typed: host.to_owned(),
            wants: vec![Want::Names(Kind::Upstream, protocol)],
        });
    }
    if typed.contains(['/', ':']) && schemes.iter().all(|s| !s.starts_with(typed)) {
        return None;
    }
    let mut wants = Vec::new();
    if !required {
        wants.push(Want::Names(Kind::Upstream, protocol));
    }
    if !schemes.is_empty() {
        wants.push(Want::Words(
            schemes
                .iter()
                .map(|s| Word::new(*s, WordKind::Scheme))
                .collect(),
        ));
    }
    Some(Request {
        range: word.start..word.end,
        typed: typed.to_owned(),
        wants,
    })
}

/// Header names, for the name of a header directive. `more_set_headers` and
/// `more_set_input_headers` take `Name: value` in any argument, so only before a `:`, and not for
/// their `-s` and `-t` options.
fn headers(list: &[&str], name: &str, word: &Slot, typed: &str) -> Option<Request> {
    let more = name.starts_with("more_");
    if more && (typed.starts_with('-') || typed.contains(':')) {
        return None;
    }
    Some(Request {
        range: word.start..word.end,
        typed: typed.to_owned(),
        wants: vec![Want::Words(
            list.iter()
                .map(|h| Word::new(*h, WordKind::Header))
                .collect(),
        )],
    })
}

/// The HTTP status codes from `min` with their reason phrases, and nginx's own.
fn statuses(min: u16) -> Vec<Word> {
    STATUSES
        .iter()
        .filter(|(code, _)| *code >= min)
        .map(|(code, reason)| Word::new(code.to_string(), WordKind::Status).with_detail(*reason))
        .collect()
}

/// Status codes worth offering: the common ones of RFC 9110 and the codes nginx gives a meaning.
const STATUSES: [(u16, &str); 44] = [
    (200, "OK"),
    (201, "Created"),
    (202, "Accepted"),
    (204, "No Content"),
    (206, "Partial Content"),
    (301, "Moved Permanently"),
    (302, "Found"),
    (303, "See Other"),
    (304, "Not Modified"),
    (307, "Temporary Redirect"),
    (308, "Permanent Redirect"),
    (400, "Bad Request"),
    (401, "Unauthorized"),
    (402, "Payment Required"),
    (403, "Forbidden"),
    (404, "Not Found"),
    (405, "Method Not Allowed"),
    (406, "Not Acceptable"),
    (408, "Request Timeout"),
    (409, "Conflict"),
    (410, "Gone"),
    (411, "Length Required"),
    (412, "Precondition Failed"),
    (413, "Content Too Large"),
    (414, "URI Too Long"),
    (415, "Unsupported Media Type"),
    (416, "Range Not Satisfiable"),
    (421, "Misdirected Request"),
    (422, "Unprocessable Content"),
    (425, "Too Early"),
    (429, "Too Many Requests"),
    (444, "nginx: close the connection without a response"),
    (494, "nginx: request header too large"),
    (495, "nginx: SSL certificate error"),
    (496, "nginx: SSL certificate required"),
    (497, "nginx: HTTP request sent to HTTPS port"),
    (499, "nginx: client closed the request"),
    (500, "Internal Server Error"),
    (501, "Not Implemented"),
    (502, "Bad Gateway"),
    (503, "Service Unavailable"),
    (504, "Gateway Timeout"),
    (505, "HTTP Version Not Supported"),
    (507, "Insufficient Storage"),
];

/// Request headers worth offering to `proxy_set_header` and the like.
const REQUEST_HEADERS: [&str; 26] = [
    "Accept",
    "Accept-Encoding",
    "Accept-Language",
    "Authorization",
    "Cache-Control",
    "Connection",
    "Content-Length",
    "Content-Type",
    "Cookie",
    "Early-Data",
    "Forwarded",
    "Host",
    "If-Modified-Since",
    "If-None-Match",
    "Origin",
    "Proxy-Authorization",
    "Range",
    "Referer",
    "TE",
    "Upgrade",
    "User-Agent",
    "X-Forwarded-For",
    "X-Forwarded-Host",
    "X-Forwarded-Port",
    "X-Forwarded-Proto",
    "X-Real-IP",
];

/// Response headers worth offering to `add_header` and the like.
const RESPONSE_HEADERS: [&str; 30] = [
    "Access-Control-Allow-Credentials",
    "Access-Control-Allow-Headers",
    "Access-Control-Allow-Methods",
    "Access-Control-Allow-Origin",
    "Access-Control-Expose-Headers",
    "Access-Control-Max-Age",
    "Alt-Svc",
    "Cache-Control",
    "Content-Disposition",
    "Content-Language",
    "Content-Security-Policy",
    "Content-Security-Policy-Report-Only",
    "Content-Type",
    "Cross-Origin-Embedder-Policy",
    "Cross-Origin-Opener-Policy",
    "Cross-Origin-Resource-Policy",
    "ETag",
    "Expires",
    "Last-Modified",
    "Link",
    "Location",
    "Permissions-Policy",
    "Referrer-Policy",
    "Retry-After",
    "Set-Cookie",
    "Strict-Transport-Security",
    "Vary",
    "X-Content-Type-Options",
    "X-Frame-Options",
    "X-Robots-Tag",
];

/// nginx's `conf/mime.types`, for `types { }`: the MIME types with their extensions.
const MIME_TYPES: &str = include_str!("../../data/mime.types");

/// The MIME types of nginx's `conf/mime.types`, each with its extensions.
fn mime_types() -> Vec<Word> {
    static TYPES: LazyLock<Vec<Word>> = LazyLock::new(|| {
        let parse = parse(MIME_TYPES);
        let tree = parse.tree();
        tree.directives()
            .filter_map(|types| types.block())
            .flat_map(|block| block.directives().collect::<Vec<_>>())
            .filter_map(|entry| {
                let label = name(&entry)?;
                let extensions: Vec<String> = entry.args().map(|a| a.token().to_string()).collect();
                Some(Word::new(label, WordKind::MimeType).with_detail(extensions.join(" ")))
            })
            .collect()
    });
    TYPES.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{ContextSet, database};

    /// The request at `$0` of `fixture`, at a top level of any context, with the replaced text
    /// and the labels of its words, or the kind of thing it wants otherwise.
    fn at(fixture: &str) -> Option<(String, Vec<String>)> {
        let offset = fixture.find("$0")?;
        let text = fixture.replacen("$0", "", 1);
        let file = parse(&text).tree();
        let request = request(database(), &file, offset, Place::Directives(ContextSet::ANY))?;
        let replaced = text[request.range.clone()].to_owned();
        assert!(replaced.starts_with(&request.typed), "{replaced:?} {request:?}");
        let wants = request
            .wants
            .iter()
            .flat_map(|want| {
                match want {
                    Want::Words(words) => words.iter().map(|w| w.label.clone()).collect(),
                    other => vec![format!("{other:?}")],
                }
            })
            .collect();
        Some((replaced, wants))
    }

    fn labels(fixture: &str) -> Vec<String> { at(fixture).map_or_default(|(_, l)| l) }

    #[test]
    fn flags_and_enums() {
        assert_eq!(
            at("http { gzip o$0n; }").unwrap(),
            ("on".to_owned(), vec!["on".to_owned(), "off".to_owned()])
        );
        assert_eq!(labels("http { gzip_http_version $0 }"), ["1.0", "1.1"]);
        // A bitmask takes each value once.
        let protocols = labels("http { ssl_protocols TLSv1.2 $0; }");
        assert!(protocols.contains(&"TLSv1.3".to_owned()));
        assert!(!protocols.contains(&"TLSv1.2".to_owned()));
        // Inside quotes, the quotes stay; outside them, nothing goes into the argument.
        assert_eq!(at("http { gzip \"o$0\"; }").unwrap().0, "o");
        assert_eq!(at("http { gzip $0\"on\"; }"), None);
        assert_eq!(at("http { gzip \"on\"$0; }"), None);
        // Untyped and empty: nothing.
        assert_eq!(at("http { server_name $0 }"), None);
    }

    #[test]
    fn options_and_their_values() {
        let found = labels("http { server { listen 443 ssl $0; } }");
        assert!(found.contains(&"backlog=".to_owned()) && found.contains(&"http2".to_owned()));
        assert!(!found.contains(&"ssl".to_owned()), "used already");
        assert_eq!(labels("http { server { listen 443 ipv6only=$0; } }"), ["on", "off"]);
        assert_eq!(
            labels("http { limit_req zone=$0; }"),
            ["Names(Ref(LimitReqZone), Http)"]
        );
        // The address isn't an option.
        assert_eq!(at("http { server { listen $0 } }"), None);
        let upstream = labels("http { upstream u { server 10.0.0.1 $0; } }");
        assert!(
            upstream.contains(&"weight=".to_owned()) && upstream.contains(&"backup".to_owned())
        );
    }

    #[test]
    fn variables_where_nginx_reads_them() {
        assert_eq!(
            at("http { server { return 200 \"$ho$0\"; } }").unwrap(),
            ("ho".to_owned(), vec!["Variables(Http)".to_owned()])
        );
        assert_eq!(at("http { server { return 200 ${ho$0}; } }").unwrap().0, "ho");
        assert_eq!(labels("stream { server { return $$0; } }"), ["Variables(Stream)"]);
        // A map's value; not its key, a regex, Lua, `set`'s name or a directive compiling nothing.
        assert_eq!(labels("http { map $a $b { x $$0; } }"), ["Variables(Http)"]);
        for fixture in [
            "http { map $a $b { $$0 1; } }",
            "http { server { location ~ ^/$$0 { } } }",
            "http { server { rewrite ^/$$0 /; } }",
            "http { server { set $$0 1; } }",
            "http { server { server_name $$0; } }",
            "http { server { location / { content_by_lua 'ngx.say($$0)'; } } }",
        ] {
            assert_eq!(at(fixture), None, "{fixture}");
        }
    }

    #[test]
    fn names_the_configuration_defines() {
        assert_eq!(
            at("http { server { try_files $uri @fa$0; } }").unwrap(),
            ("fa".to_owned(), vec!["Names(NamedLocation, Http)".to_owned()])
        );
        assert_eq!(
            labels("http { proxy_cache $0 }"),
            ["Names(Ref(ProxyCacheZone), Http)", "off"]
        );
        assert_eq!(
            labels("http { access_log /a.log $0 }"),
            ["Names(Ref(LogFormat), Http)", "combined"]
        );
        // proxy_pass needs a scheme first, then the host is an upstream's name.
        assert_eq!(
            labels("http { server { location / { proxy_pass $0 } } }"),
            ["http://", "https://"]
        );
        assert_eq!(
            at("http { server { location / { proxy_pass http://ba$0ck/x; } } }").unwrap(),
            ("back".to_owned(), vec!["Names(Upstream, Http)".to_owned()])
        );
        assert_eq!(
            labels("http { server { location / { fastcgi_pass $0 } } }"),
            ["Names(Upstream, Http)"]
        );
        assert_eq!(at("http { server { location / { proxy_pass http://a/$0 } } }"), None);
    }

    #[test]
    fn paths_by_their_last_component() {
        assert_eq!(
            at("http { server { root /var/w$0ww/html; } }").unwrap(),
            (
                "www".to_owned(),
                vec!["Paths { dir: \"/var/\", relative: false }".to_owned()]
            )
        );
        assert_eq!(
            labels("include conf.d/$0"),
            ["Paths { dir: \"conf.d/\", relative: true }"]
        );
    }

    #[test]
    fn fixed_lists() {
        assert_eq!(labels("http { server { location $0 } }"), ["=", "~", "~*", "^~", "@"]);
        let codes = labels("http { server { return $0 } }");
        assert!(codes.contains(&"301".to_owned()) && codes.contains(&"204".to_owned()));
        let pages = labels("http { server { error_page 5$0 } }");
        assert!(pages.contains(&"502".to_owned()) && !pages.contains(&"204".to_owned()));
        assert!(labels("http { proxy_set_header $0 }").contains(&"X-Forwarded-For".to_owned()));
        assert!(labels("http { add_header $0 }").contains(&"Strict-Transport-Security".to_owned()));
        assert_eq!(labels("http { add_header X-A $0 }"), Vec::<String>::new());
        let mime = at("http { types { text/h$0 } }").unwrap();
        assert_eq!(mime.0, "text/h");
        assert!(mime.1.contains(&"text/html".to_owned()));
        // Directive names are the front end's.
        assert_eq!(at("http { gz$0 }"), None);
    }
}
