//! What one directive defines and refers to (`language-server.md`, the rows of goto definition,
//! references and rename): variables, upstreams, named locations, zones and `log_format` names.
//! `config::symbols` gathers these over a root's whole configuration.
//!
//! The rules come from `tests/oracle/symbols.toml`:
//!
//! - A variable is defined by an argument of kind [`ArgKind::VariableDef`] (`set`, `map`, ...), by
//!   the last argument of `geo` and `num_map`, and by a named capture (`(?<name>...)`,
//!   `(?P<name>...)`, `(?'name'...)`) in any regex.
//! - `$name` and `${name}` refer to a variable in every argument nginx compiles, quoted or not. Not
//!   in a regex, a table's key, a `location`, a few directives that compile nothing (`server_name`,
//!   `error_log`, `lua_package_path`, ...), nor in code: the Lua of `*_by_lua` and the Perl of
//!   `perl_set` and `perl` (D87). `$1` is a capture, never a variable, but `${1}` is a variable
//!   named `1`.
//! - An upstream is referred to by a [`ArgKind::Url`] argument whose host has no port: nginx
//!   rejects `http://name:8080` when `name` is an upstream.
//! - A named location is defined by `location @name` and referred to by the last argument of
//!   `try_files`, `error_page` and `post_action` when it starts with `@`.

use std::ops::Range;

use super::args::{IF_REGEX_OPERATORS, LOCATION_MODIFIERS, variables};
use super::availability::enabled;
use super::context::{Place, name};
use crate::db::{ArgKind, Context, ContextSet, Database, Directive, RefKind, TableKind};
use crate::settings::Settings;
use crate::syntax::{SyntaxKind, ast};

/// The configurations whose names are apart: a variable or upstream of `http` is unknown to
/// `stream`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protocol {
    Http,
    Stream,
}

impl Protocol {
    /// The protocol of an embedded variable of `module`: `ngx_stream_*` modules' are stream
    /// variables, every other module's are http ones.
    #[must_use]
    pub fn of_module(module: &str) -> Self {
        if module.starts_with("ngx_stream_") {
            Self::Stream
        } else {
            Self::Http
        }
    }

    /// The protocol of a place of `contexts`: `http` if any of them is one of its contexts, else
    /// `stream` if any is one of its. `None` for `main`, `events` and `mail`, which define and
    /// refer to nothing.
    #[must_use]
    pub fn of(contexts: ContextSet) -> Option<Self> {
        let http = contexts.iter().any(|c| {
            matches!(
                c,
                Context::Http
                    | Context::HttpServer
                    | Context::HttpLocation
                    | Context::HttpIfInServer
                    | Context::HttpIfInLocation
                    | Context::HttpLimitExcept
                    | Context::HttpUpstream
            )
        });
        let stream = contexts.iter().any(|c| {
            matches!(c, Context::Stream | Context::StreamServer | Context::StreamUpstream)
        });
        if http {
            Some(Self::Http)
        } else if stream {
            Some(Self::Stream)
        } else {
            None
        }
    }
}

/// What kind of thing a name names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Variable,
    Upstream,
    NamedLocation,
    /// A zone or `log_format` name, by what defines it.
    Ref(RefKind),
}

impl Kind {
    /// Whether two names of this kind are the same name whatever their case, as nginx compares
    /// them: variables, upstreams and log formats, not zones (`tests/oracle/symbols.toml`). Named
    /// locations are compared as written (`ngx_http_named_location`).
    #[must_use]
    pub const fn ignores_case(self) -> bool {
        matches!(self, Self::Variable | Self::Upstream | Self::Ref(RefKind::LogFormat))
    }

    /// The kind as messages name it.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Variable => "variable",
            Self::Upstream => "upstream",
            Self::NamedLocation => "named location",
            Self::Ref(RefKind::LogFormat) => "log format",
            Self::Ref(_) => "zone",
        }
    }

    /// `new_name` as a new name of this kind, without a `$` or `@` the user typed, or why it can't
    /// be one: a variable name is letters, digits and `_`, and can't be a capture (`$1st` is `$1`
    /// and `st`); no name holds what ends an argument or a directive.
    ///
    /// # Errors
    ///
    /// Why `new_name` is no name of this kind, as a message.
    pub fn new_name(self, new_name: &str) -> Result<String, String> {
        let name = match self {
            Self::Variable => new_name.strip_prefix('$').unwrap_or(new_name),
            Self::NamedLocation => new_name.strip_prefix('@').unwrap_or(new_name),
            Self::Upstream | Self::Ref(_) => new_name,
        };
        let bad = |what: &str| Err(format!("`{new_name}` is no {} name: {what}", self.describe()));
        if name.is_empty() {
            return bad("it is empty");
        }
        match self {
            Self::Variable if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
                bad("only letters, digits and `_`")
            }
            Self::Variable if name.starts_with(|c: char| ('1'..='9').contains(&c)) => {
                bad("`$1` to `$9` are regex captures")
            }
            _ if name.contains(|c: char| c.is_whitespace() || ";{}\"'$\\#".contains(c)) => {
                bad("no spaces, quotes, `$`, `#` or `;{}`")
            }
            Self::Upstream | Self::Ref(_) if name.contains([':', '/']) => bad("no `:` or `/`"),
            _ => Ok(name.to_owned()),
        }
    }
}

/// Whether an [`Occurrence`] defines its name or uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Definition,
    Reference,
}

/// A name in a directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub kind:  Kind,
    pub role:  Role,
    /// The name as written, without `$`, `@` or braces.
    pub name:  String,
    /// The bytes of the name in the file, which a rename replaces.
    pub range: Range<usize>,
    /// The bytes of the whole reference, `$name`, `${name}` or `@name`, for diagnostics and
    /// hover.
    pub span:  Range<usize>,
}

/// The names `directive` defines and refers to, in `place`. A table entry's key (`map`'s) may
/// define named captures, and a `map` value refers to variables; other table entries hold no
/// names. In a directive the database doesn't know, or whose modules `settings` leaves out, every
/// argument that is a whole `$name` counts as defining that variable (A109), and nothing else is
/// read.
#[must_use]
pub fn occurrences(
    db: &Database, settings: &Settings, directive: &ast::Directive, place: Place,
) -> Vec<Occurrence> {
    let name = name(directive).unwrap_or_default();
    occurrences_named(db, settings, directive, &name, place)
}

/// [`occurrences`] of a directive whose name, without quotes, is known to be `name`.
#[must_use]
pub fn occurrences_named(
    db: &Database, settings: &Settings, directive: &ast::Directive, name: &str, place: Place,
) -> Vec<Occurrence> {
    let mut found = Vec::new();
    match place {
        Place::Table(TableKind::Map) => map_entry(directive, name, &mut found),
        Place::Directives(contexts) => {
            // Which of `server`'s entries a block makes it doesn't matter: neither names
            // anything.
            let known: Vec<&Directive> = db
                .named(name)
                .iter()
                .filter(|d| enabled(&d.source, settings))
                .collect();
            let entries: Vec<&Directive> = known
                .iter()
                .copied()
                .filter(|d| !d.contexts.intersection(contexts).is_empty())
                .collect();
            if known.is_empty() {
                // Nothing tells what its arguments are, but a `$name` argument may well define
                // the variable (A109): its uses shouldn't add an error to `unknown-directive`.
                for arg in directive.args() {
                    found.extend(variable_def(&arg.token()));
                }
            } else if !entries.is_empty() {
                Reader {
                    directive,
                    name,
                    entries: &entries,
                }
                .scan(&mut found);
            }
        }
        Place::Table(_) | Place::Raw => {}
    }
    found
}

/// The variable references in `token`, skipping captures.
fn variable_refs(token: &crate::syntax::SyntaxToken, found: &mut Vec<Occurrence>) {
    let text = token.text();
    let base = usize::from(token.text_range().start());
    for variable in variables(text, base) {
        if variable.is_capture() {
            continue;
        }
        let offset = if variable.braced { 2 } else { 1 };
        let start = variable.range.start + offset;
        found.push(Occurrence {
            kind:  Kind::Variable,
            role:  Role::Reference,
            name:  variable.name.to_owned(),
            range: start..start + variable.name.len(),
            span:  variable.range.clone(),
        });
    }
}

/// The named captures of the regex `token` defines.
fn captures(token: &crate::syntax::SyntaxToken, found: &mut Vec<Occurrence>) {
    let base = usize::from(token.text_range().start());
    for range in named_captures(token.text()) {
        let name = token
            .text()
            .get(range.clone())
            .unwrap_or_default()
            .to_owned();
        let range = base + range.start..base + range.end;
        found.push(Occurrence {
            kind: Kind::Variable,
            role: Role::Definition,
            name,
            span: range.clone(),
            range,
        });
    }
}

/// The bytes of each capture name in the regex `text`: `(?<name>`, `(?P<name>` and `(?'name'`,
/// not after a backslash that escapes the `(`. A lookbehind (`(?<=`, `(?<!`) is no name, since a
/// name starts with a letter or `_`.
#[must_use]
pub fn named_captures(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes.get(i) {
            Some(b'\\') => {
                i += 2;
                continue;
            }
            Some(b'(') => {}
            _ => {
                i += 1;
                continue;
            }
        }
        let rest = bytes.get(i + 1..).unwrap_or_default();
        let (skip, close) = if rest.starts_with(b"?<") {
            (3, b'>')
        } else if rest.starts_with(b"?P<") {
            (4, b'>')
        } else if rest.starts_with(b"?'") {
            (3, b'\'')
        } else {
            i += 1;
            continue;
        };
        let start = i + skip;
        let len = bytes
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        let named = len > 0
            && bytes
                .get(start)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            && bytes.get(start + len) == Some(&close);
        if named {
            found.push(start..start + len);
        }
        i = start;
    }
    found
}

/// A `map` entry, whose key unquoted is `name`: its key may be a regex with named captures; its
/// value refers to variables.
fn map_entry(entry: &ast::Directive, name: &str, found: &mut Vec<Occurrence>) {
    let Some(key) = entry.name() else {
        return;
    };
    if name == "include" {
        return;
    }
    let key = key.token();
    let unquoted = key.text().trim_start_matches(['"', '\'']);
    if unquoted.starts_with('~') {
        captures(&key, found);
    }
    for arg in entry.args() {
        variable_refs(&arg.token(), found);
    }
}

/// Directives whose arguments nginx never compiles, so a `$` in them is text: shown by the
/// oracle for `server_name` and `error_log`. lua-nginx-module replaces `$prefix` in its search
/// paths itself.
const NOT_COMPILED: [&str; 6] = [
    "server_name",
    "error_log",
    "include",
    "listen",
    "lua_package_path",
    "lua_package_cpath",
];

/// Directives whose arguments starting with `~` are regexes.
const TILDE_REGEX: [&str; 5] = [
    "server_name",
    "valid_referers",
    "proxy_redirect",
    "proxy_cookie_domain",
    "proxy_cookie_path",
];

/// The schemes before an upstream's name in a URL argument.
const SCHEMES: [&str; 6] = [
    "http://",
    "https://",
    "grpc://",
    "grpcs://",
    "uwsgi://",
    "suwsgi://",
];

/// The index of the code argument (Lua, Perl) of a directive named `name`, if it has one (D87):
/// the string forms of `*_by_lua`, whose `set_by_lua` takes the variable first, and `perl_set`
/// and `perl`.
fn code_arg(name: &str) -> Option<usize> {
    match name {
        "set_by_lua" | "perl_set" => Some(1),
        "perl" => Some(0),
        _ if name.ends_with("_by_lua") => Some(0),
        _ => None,
    }
}

/// One directive being read, with the database entries it can be.
struct Reader<'a, 'd> {
    directive: &'a ast::Directive,
    name:      &'a str,
    entries:   &'a [&'d Directive],
}

impl Reader<'_, '_> {
    /// The kind of argument `index`, from the first entry that says.
    fn kind(&self, index: usize) -> Option<&ArgKind> {
        self.entries.iter().find_map(|e| e.arg(index))
    }

    /// What argument `index` of `args` is to the names, after the directives the analysis knows
    /// by name (`location`, `geo`, `num_map`) are handled.
    fn role(&self, args: &[ast::Arg], index: usize) -> ArgRole<'_> {
        let name = self.name;
        let Some(arg) = args.get(index) else {
            return ArgRole::Kind(None);
        };
        let token = arg.token();
        let text = token.text();
        let unquoted = text.trim_start_matches(['"', '\'']);
        if name == "if" && IF_REGEX_OPERATORS.contains(&text) {
            return ArgRole::Operator;
        }
        let kind = self.kind(index);
        let after_operator = name == "if"
            && index > 0
            && args
                .get(index - 1)
                .is_some_and(|a| IF_REGEX_OPERATORS.contains(&a.token().text()));
        if after_operator
            || kind == Some(&ArgKind::Regex)
            || (TILDE_REGEX.contains(&name) && unquoted.starts_with('~'))
        {
            return ArgRole::Regex;
        }
        if code_arg(name) == Some(index) {
            return ArgRole::Code;
        }
        let last = args.len().saturating_sub(1);
        let named_location =
            (index == last && index > 0 && matches!(name, "try_files" | "error_page"))
                || name == "post_action";
        if named_location && unquoted.starts_with('@') {
            return ArgRole::NamedLocation;
        }
        ArgRole::Kind(kind)
    }

    /// Whether a `$` in argument `index` of `args` refers to a variable.
    fn takes_variables(&self, args: &[ast::Arg], index: usize) -> bool {
        match self.role(args, index) {
            ArgRole::Kind(
                None
                | Some(
                    ArgKind::Flag
                    | ArgKind::Enum(_)
                    | ArgKind::Size
                    | ArgKind::Time
                    | ArgKind::Number
                    | ArgKind::Path
                    | ArgKind::Url
                    | ArgKind::Options(_)
                    | ArgKind::Complex,
                ),
            ) => !NOT_COMPILED.contains(&self.name),
            ArgRole::Kind(Some(
                ArgKind::VariableDef | ArgKind::Regex | ArgKind::Define(_) | ArgKind::Ref(_),
            ))
            | ArgRole::Operator
            | ArgRole::Regex
            | ArgRole::Code
            | ArgRole::NamedLocation => false,
        }
    }

    fn scan(&self, found: &mut Vec<Occurrence>) {
        let directive_name = self.name;
        let args: Vec<ast::Arg> = self.directive.args().collect();
        match directive_name {
            "location" => return location(&args, found),
            "geo" | "num_map" => {
                if let Some((last, rest)) = args.split_last() {
                    if let Some(def) = variable_def(&last.token()) {
                        found.push(def);
                    }
                    for arg in rest {
                        variable_refs(&arg.token(), found);
                    }
                }
                return;
            }
            _ => {}
        }
        for (index, arg) in args.iter().enumerate() {
            let token = arg.token();
            match self.role(&args, index) {
                ArgRole::Operator | ArgRole::Code => {}
                ArgRole::Regex => captures(&token, found),
                ArgRole::NamedLocation => {
                    found.extend(prefixed(&token, '@', Kind::NamedLocation, Role::Reference));
                }
                ArgRole::Kind(Some(ArgKind::VariableDef)) => found.extend(variable_def(&token)),
                ArgRole::Kind(Some(ArgKind::Define(ref_kind))) => {
                    found.extend(plain(&token, symbol_kind(*ref_kind), Role::Definition));
                }
                ArgRole::Kind(Some(ArgKind::Ref(ref_kind))) => {
                    found.extend(plain(&token, symbol_kind(*ref_kind), Role::Reference));
                }
                ArgRole::Kind(kind) => {
                    match kind {
                        Some(ArgKind::Url) => found.extend(upstream_in_url(&token)),
                        Some(ArgKind::Options(specs)) => found.extend(option(&token, specs)),
                        _ => {}
                    }
                    if self.takes_variables(&args, index) {
                        variable_refs(&token, found);
                    }
                }
            }
        }
    }
}

/// What an argument is to the names in it.
enum ArgRole<'k> {
    /// An `if` operator.
    Operator,
    /// A regex: named captures, no variables.
    Regex,
    /// Lua or Perl code (D87).
    Code,
    /// `@name` at the end of `try_files`, `error_page` or in `post_action`.
    NamedLocation,
    /// Whatever its kind says.
    Kind(Option<&'k ArgKind>),
}

/// Whether a `$` in argument `index` of `directive`, which is in `place`, refers to a variable,
/// as [`occurrences`] reads it: not in a regex, code, a `location`, a name being defined or
/// referred to, a table's key, or a directive that compiles nothing. In a directive the database
/// doesn't know, never.
#[must_use]
pub fn takes_variables(
    db: &Database, directive: &ast::Directive, place: Place, index: usize,
) -> bool {
    let name = name(directive).unwrap_or_default();
    match place {
        // A `map` entry's value; the key is the entry's name, not an argument.
        Place::Table(TableKind::Map) => name != "include",
        Place::Directives(contexts) => {
            match name.as_str() {
                "location" => return false,
                "geo" | "num_map" => return true,
                _ => {}
            }
            let known = db.named(&name);
            let entries: Vec<&Directive> = known
                .iter()
                .filter(|d| !d.contexts.intersection(contexts).is_empty())
                .collect();
            if entries.is_empty() {
                return false;
            }
            let args: Vec<ast::Arg> = directive.args().collect();
            Reader {
                directive,
                name: &name,
                entries: &entries,
            }
            .takes_variables(&args, index)
        }
        Place::Table(_) | Place::Raw => false,
    }
}

/// `location`: a named location's definition, or the named captures of a regex. Nothing in a
/// `location` refers to a variable.
fn location(args: &[ast::Arg], found: &mut Vec<Occurrence>) {
    let Some(first) = args.first() else {
        return;
    };
    let token = first.token();
    let text = token.text();
    if LOCATION_MODIFIERS.contains(&text) {
        if text.starts_with('~')
            && let Some(pattern) = args.get(1)
        {
            captures(&pattern.token(), found);
        }
        return;
    }
    let unquoted = text.trim_start_matches(['"', '\'']);
    if unquoted.starts_with('@') {
        found.extend(prefixed(&token, '@', Kind::NamedLocation, Role::Definition));
    } else if unquoted.starts_with('~') {
        captures(&token, found);
    }
}

const fn symbol_kind(kind: RefKind) -> Kind {
    match kind {
        RefKind::Upstream => Kind::Upstream,
        other => Kind::Ref(other),
    }
}

/// The bytes inside `token`'s quotes, if it has any, as a range of the file.
fn inner(token: &crate::syntax::SyntaxToken) -> (usize, &str) {
    let text = token.text();
    let base = usize::from(token.text_range().start());
    if token.kind() == SyntaxKind::QuotedString && text.len() >= 2 {
        (base + 1, text.get(1..text.len() - 1).unwrap_or_default())
    } else {
        (base, text)
    }
}

/// A name that is the whole argument, unless it is `off` or holds a variable.
fn plain(token: &crate::syntax::SyntaxToken, kind: Kind, role: Role) -> Option<Occurrence> {
    let (start, text) = inner(token);
    if text.is_empty() || text == "off" || text.contains('$') {
        return None;
    }
    let range = start..start + text.len();
    Some(Occurrence {
        kind,
        role,
        name: text.to_owned(),
        span: range.clone(),
        range,
    })
}

/// A name after `prefix` (`@`): the argument without it.
fn prefixed(
    token: &crate::syntax::SyntaxToken, prefix: char, kind: Kind, role: Role,
) -> Option<Occurrence> {
    let (start, text) = inner(token);
    let name = text.strip_prefix(prefix)?;
    if name.is_empty() || name.contains('$') {
        return None;
    }
    Some(Occurrence {
        kind,
        role,
        name: name.to_owned(),
        range: start + prefix.len_utf8()..start + text.len(),
        span: start..start + text.len(),
    })
}

/// The variable `set $name` defines: the argument without `$` (or `${...}`).
fn variable_def(token: &crate::syntax::SyntaxToken) -> Option<Occurrence> {
    let (start, text) = inner(token);
    let (offset, name) = match text.strip_prefix("${") {
        Some(rest) => (2, rest.strip_suffix('}')?),
        None => (1, text.strip_prefix('$')?),
    };
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some(Occurrence {
        kind:  Kind::Variable,
        role:  Role::Definition,
        name:  name.to_owned(),
        range: start + offset..start + offset + name.len(),
        span:  start..start + text.len(),
    })
}

/// The upstream a URL names: its host after an optional scheme, when it has no port, no
/// variable and is no `unix:` socket.
fn upstream_in_url(token: &crate::syntax::SyntaxToken) -> Option<Occurrence> {
    let (start, text) = inner(token);
    let scheme = SCHEMES
        .iter()
        .find(|s| {
            text.get(..s.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(s))
        })
        .map_or(0, |s| s.len());
    let rest = text.get(scheme..).unwrap_or_default();
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() || host.contains([':', '$', '[']) {
        return None;
    }
    let range = start + scheme..start + scheme + host.len();
    Some(Occurrence {
        kind: Kind::Upstream,
        role: Role::Reference,
        name: host.to_owned(),
        span: range.clone(),
        range,
    })
}

/// A `key=value` parameter whose value names a zone (`keys_zone=name:10m`, `zone=name`): the
/// name before any `:`.
fn option(
    token: &crate::syntax::SyntaxToken, specs: &[crate::db::OptionSpec],
) -> Option<Occurrence> {
    let (start, text) = inner(token);
    let (key, value) = text.split_once('=')?;
    let spec = specs.iter().find(|s| s.name == key)?;
    let (kind, role) = match spec.value.as_ref()? {
        ArgKind::Define(kind) => (symbol_kind(*kind), Role::Definition),
        ArgKind::Ref(kind) => (symbol_kind(*kind), Role::Reference),
        _ => return None,
    };
    let name = value.split(':').next().unwrap_or_default();
    if name.is_empty() || name.contains('$') {
        return None;
    }
    let at = start + key.len() + 1;
    Some(Occurrence {
        kind,
        role,
        name: name.to_owned(),
        range: at..at + name.len(),
        span: at..at + name.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::database;
    use crate::syntax::parse;

    #[test]
    fn new_names_are_checked_for_their_kind() {
        assert_eq!(Kind::Variable.new_name("$a_1").as_deref(), Ok("a_1"));
        assert_eq!(Kind::Variable.new_name("0x").as_deref(), Ok("0x"));
        assert!(Kind::Variable.new_name("1st").is_err());
        assert!(Kind::Variable.new_name("a-b").is_err());
        assert_eq!(Kind::NamedLocation.new_name("@fb").as_deref(), Ok("fb"));
        assert!(Kind::Upstream.new_name("b:80").is_err());
        assert!(Kind::Ref(RefKind::ProxyCacheZone).new_name("a b").is_err());
        assert_eq!(
            Kind::Ref(RefKind::LogFormat)
                .new_name("main_json")
                .as_deref(),
            Ok("main_json")
        );
        assert!(Kind::Upstream.new_name("").is_err());
    }

    /// Every occurrence in the directives of `text`, at `contexts`' top level and in their blocks,
    /// as `role kind name "text of range"`.
    fn found(text: &str, top: Context) -> Vec<String> {
        let db = database();
        let parse = parse(text);
        let mut out = Vec::new();
        let mut stack: Vec<(ast::Directive, Place)> = parse
            .tree()
            .directives()
            .map(|d| (d, Place::Directives(ContextSet::EMPTY.with(top))))
            .collect();
        stack.reverse();
        while let Some((directive, place)) = stack.pop() {
            for o in occurrences(db, &Settings::default(), &directive, place) {
                let role = match o.role {
                    Role::Definition => "def",
                    Role::Reference => "ref",
                };
                assert!(text[o.span.clone()].contains(&text[o.range.clone()]));
                out.push(format!("{role} {:?} {} {:?}", o.kind, o.name, &text[o.range]));
            }
            if let (Some(block), Place::Directives(contexts)) = (directive.block(), place) {
                let inner = crate::analysis::context::body_place(db, &directive, contexts);
                let mut children: Vec<_> = block.directives().map(|d| (d, inner)).collect();
                children.reverse();
                stack.extend(children);
            }
        }
        out
    }

    #[test]
    fn capture_names() {
        let text = r"^/(?<a>x)(?P<b_1>y)(?'c'z)(?<=w)(?<!v)\(?<no>)";
        let names: Vec<&str> = named_captures(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(names, ["a", "b_1", "c"]);
    }

    #[test]
    fn variables_defined_and_used() {
        expect_test::expect![[r#"
            [
                "def Variable a \"a\"",
                "ref Variable b \"b\"",
                "ref Variable c \"c\"",
                "ref Variable uri \"uri\"",
                "def Variable m \"m\"",
                "def Variable cap \"cap\"",
                "ref Variable x \"x\"",
                "def Variable g \"g\"",
                "def Variable g2 \"g2\"",
                "ref Variable remote_addr \"remote_addr\"",
            ]
        "#]]
        .assert_debug_eq(&found(
            "server { set $a \"$b${c}$1\"; }\nmap $uri $m { ~^(?<cap>.) $x; default 0; }\n\
             geo $g { }\ngeo $remote_addr $g2 { }\n",
            Context::Http,
        ));
    }

    #[test]
    fn no_variables_in_regexes_locations_and_code() {
        expect_test::expect![[r#"
            [
                "def Variable n \"n\"",
                "ref Variable uri \"uri\"",
                "def Variable i \"i\"",
                "def Variable r \"r\"",
                "ref Variable r \"r\"",
                "def Variable s \"s\"",
                "def NamedLocation fb \"fb\"",
                "ref Variable uri \"uri\"",
                "ref NamedLocation fb \"fb\"",
            ]
        "#]]
        .assert_debug_eq(&found(
            "location ~ ^/(?<n>.*)$x {\n\
               if ($uri ~* ^/(?<i>.)$y) { }\n\
               rewrite ^/(?<r>.*)$z /$r;\n\
               content_by_lua 'ngx.say(\"$lua\")';\n\
             }\n\
             server_name ~^(?<s>.+)$ $plain;\n\
             error_log /tmp/$e.log;\n\
             location @fb { }\n\
             location / { try_files $uri @fb; }\n",
            Context::HttpServer,
        ));
    }

    #[test]
    fn upstreams_zones_and_formats() {
        expect_test::expect![[r#"
            [
                "def Upstream b \"b\"",
                "def Ref(ProxyCacheZone) z \"z\"",
                "ref Variable binary_remote_addr \"binary_remote_addr\"",
                "def Ref(LimitReqZone) lr \"lr\"",
                "def Ref(LogFormat) main \"main\"",
                "ref Variable remote_addr \"remote_addr\"",
                "ref Upstream b \"b\"",
                "ref Upstream b \"b\"",
                "ref Ref(ProxyCacheZone) z \"z\"",
                "ref Ref(LimitReqZone) lr \"lr\"",
                "ref Ref(LogFormat) main \"main\"",
            ]
        "#]]
        .assert_debug_eq(&found(
            "upstream b { }\n\
             proxy_cache_path /c keys_zone=z:10m;\n\
             limit_req_zone $binary_remote_addr zone=lr:1m rate=1r/s;\n\
             log_format main '$remote_addr';\n\
             server { location / {\n\
               proxy_pass http://b/x;\n\
               proxy_pass http://b:8080;\n\
               fastcgi_pass b;\n\
               proxy_cache z;\n\
               proxy_cache off;\n\
               limit_req zone=lr;\n\
               access_log /l main;\n\
             } }\n",
            Context::Http,
        ));
    }

    #[test]
    fn an_unknown_directive_may_define_variables() {
        expect_test::expect![[r#"
            [
                "def Variable x \"x\"",
            ]
        "#]]
        .assert_debug_eq(&found("set_unescape_uri $x \"a$y\";\n", Context::HttpLocation));
        // A known directive out of place is not unknown: its arguments define nothing.
        assert!(found("return 200 $x;\n", Context::Http).is_empty());
    }

    #[test]
    fn protocols() {
        assert_eq!(
            Protocol::of(ContextSet::EMPTY.with(Context::HttpLocation)),
            Some(Protocol::Http)
        );
        assert_eq!(
            Protocol::of(ContextSet::EMPTY.with(Context::StreamServer)),
            Some(Protocol::Stream)
        );
        assert_eq!(Protocol::of(ContextSet::EMPTY.with(Context::Mail)), None);
    }
}
