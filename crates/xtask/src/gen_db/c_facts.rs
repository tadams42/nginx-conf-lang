//! Directive facts derived from the `ngx_command_t` entries that [`c_scrape`] reads: contexts and
//! arity from the type flags, argument kind and repeatability from the handler, the body a block
//! opens from the handler's `cf->cmd_type` assignment, deprecation from `ngx_conf_deprecated_t`.
//!
//! [`c_scrape`]: super::c_scrape

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::c_scrape::{CCommand, CFile};

/// One directive as the C sources declare it.
#[derive(Debug, Clone)]
pub struct SrcDirective {
    pub name:          String,
    /// The `ngx_module_t` that owns the commands array, or the array's name if no module in the
    /// same file refers to it.
    pub module:        String,
    /// Path of the C file, relative to its repository.
    pub file:          String,
    pub contexts:      BTreeSet<&'static str>,
    pub arity:         Option<Arity>,
    pub block:         bool,
    /// Type flags that are neither a known context nor a known arity.
    pub unknown_flags: Vec<String>,
    pub handler:       String,
    /// The `post` field, see [`CCommand::post`].
    pub post:          Option<String>,
    pub values:        Option<Vec<String>>,
    pub deprecated:    Option<Deprecated>,
}

/// Facts that need the bodies of the handler functions, so only computed for the newest release.
#[derive(Debug, Clone, Default)]
pub struct HandlerFacts {
    pub arg:        Option<&'static str>,
    pub repeatable: Option<bool>,
    pub body:       Option<Body>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Deprecated {
    /// The directive to use instead, when nginx names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
}

/// Allowed argument counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Arity {
    pub min:    usize,
    /// `None`: unbounded.
    pub max:    Option<usize>,
    /// The exact allowed counts, only when they have gaps (`NGX_CONF_TAKE13` is `[1, 3]`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<Vec<usize>>,
}

impl Arity {
    /// Whether `n` arguments are allowed.
    pub fn allows(&self, n: usize) -> bool {
        match &self.counts {
            Some(counts) => counts.contains(&n),
            None => n >= self.min && self.max.is_none_or(|max| n <= max),
        }
    }
}

/// What the block of a block directive contains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Body {
    /// Directives, in one of these contexts (`if` opens a different one in `server` and in
    /// `location`).
    Directives { contexts: Vec<&'static str> },
    /// Not directives but table rows, parsed by the named directive's own handler (`map`, `geo`,
    /// `types`, ...).
    Table { table: String },
}

/// Context names, as used in `nginx.json`, for nginx's context flags.
pub fn context_of_flag(flag: &str) -> Option<&'static str> {
    Some(match flag {
        "NGX_MAIN_CONF" => "main",
        "NGX_EVENT_CONF" => "events",
        "NGX_ANY_CONF" => "any",
        "NGX_HTTP_MAIN_CONF" => "http",
        "NGX_HTTP_SRV_CONF" => "http-server",
        "NGX_HTTP_LOC_CONF" => "http-location",
        "NGX_HTTP_UPS_CONF" => "http-upstream",
        "NGX_HTTP_SIF_CONF" => "http-if-in-server",
        "NGX_HTTP_LIF_CONF" => "http-if-in-location",
        "NGX_HTTP_LMT_CONF" => "http-limit-except",
        "NGX_STREAM_MAIN_CONF" => "stream",
        "NGX_STREAM_SRV_CONF" => "stream-server",
        "NGX_STREAM_UPS_CONF" => "stream-upstream",
        "NGX_MAIL_MAIN_CONF" | "NGX_IMAP_MAIN_CONF" => "mail",
        "NGX_MAIL_SRV_CONF" | "NGX_IMAP_SRV_CONF" => "mail-server",
        _ => return None,
    })
}

/// The `&'static` form of a context name, if it is one of [`context_of_flag`]'s.
pub fn context_of_name(name: &str) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "main",
        "events",
        "any",
        "http",
        "http-server",
        "http-location",
        "http-upstream",
        "http-if-in-server",
        "http-if-in-location",
        "http-limit-except",
        "stream",
        "stream-server",
        "stream-upstream",
        "mail",
        "mail-server",
    ];
    NAMES.iter().copied().find(|n| *n == name)
}

/// Argument counts for an arity flag: `(counts, unbounded from)`.
fn counts_of_flag(flag: &str) -> Option<(&'static [usize], Option<usize>)> {
    Some(match flag {
        "NGX_CONF_NOARGS" => (&[0], None),
        "NGX_CONF_TAKE1" | "NGX_CONF_FLAG" => (&[1], None),
        "NGX_CONF_TAKE2" => (&[2], None),
        "NGX_CONF_TAKE3" => (&[3], None),
        "NGX_CONF_TAKE4" => (&[4], None),
        "NGX_CONF_TAKE5" => (&[5], None),
        "NGX_CONF_TAKE6" => (&[6], None),
        "NGX_CONF_TAKE7" => (&[7], None),
        "NGX_CONF_TAKE12" => (&[1, 2], None),
        "NGX_CONF_TAKE13" => (&[1, 3], None),
        "NGX_CONF_TAKE23" => (&[2, 3], None),
        "NGX_CONF_TAKE123" => (&[1, 2, 3], None),
        "NGX_CONF_TAKE1234" => (&[1, 2, 3, 4], None),
        "NGX_CONF_1MORE" => (&[], Some(1)),
        "NGX_CONF_2MORE" => (&[], Some(2)),
        "NGX_CONF_ANY" => (&[], Some(0)),
        _ => return None,
    })
}

/// The arity of a set of type flags, `None` if they contain no arity flag.
pub fn arity_of_flags<'a>(flags: impl IntoIterator<Item = &'a str>) -> Option<Arity> {
    let mut counts = BTreeSet::new();
    let mut open_from: Option<usize> = None;
    let mut any = false;
    for flag in flags {
        if let Some((c, from)) = counts_of_flag(flag) {
            any = true;
            counts.extend(c.iter().copied());
            if let Some(from) = from {
                open_from = Some(open_from.map_or(from, |f| f.min(from)));
            }
        }
    }
    if !any {
        return None;
    }
    if let Some(from) = open_from {
        counts.retain(|&c| c < from);
        let min = counts.first().copied().unwrap_or(from).min(from);
        let has_gap = counts
            .iter()
            .any(|&c| c + 1 < from && !counts.contains(&(c + 1)));
        return Some(Arity {
            min,
            max: None,
            counts: has_gap.then(|| counts.into_iter().collect()),
        });
    }
    let min = counts.first().copied().unwrap_or_default();
    let max = counts.last().copied().unwrap_or_default();
    let contiguous = counts.len() == max - min + 1;
    Some(Arity {
        min,
        max: Some(max),
        counts: (!contiguous).then(|| counts.into_iter().collect()),
    })
}

/// Turns the commands of one file into directives.
pub fn directives_of(file: &CFile, path: &str) -> Vec<SrcDirective> {
    let module_of: BTreeMap<&str, &str> = file
        .modules
        .iter()
        .map(|(module, array)| (array.as_str(), module.as_str()))
        .collect();
    file.commands
        .iter()
        .map(|cmd| directive_of(cmd, module_of.get(cmd.array.as_str()).copied(), file, path))
        .collect()
}

static SELF_DEPRECATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"the \\"%[sV]\\" directive is (?:deprecated|obsolete)"#)
        .unwrap_or_else(|_| unreachable!())
});

fn directive_of(cmd: &CCommand, module: Option<&str>, file: &CFile, path: &str) -> SrcDirective {
    let mut contexts = BTreeSet::new();
    let mut unknown_flags = Vec::new();
    let mut block = false;
    for flag in &cmd.flags {
        if let Some(context) = context_of_flag(flag) {
            contexts.insert(context);
        } else if flag == "NGX_CONF_BLOCK" {
            block = true;
        } else if flag != "NGX_DIRECT_CONF" && counts_of_flag(flag).is_none() {
            unknown_flags.push(flag.clone());
        }
    }
    let handler_deprecates = file
        .functions
        .get(&cmd.handler)
        .is_some_and(|body| SELF_DEPRECATED.is_match(body));
    let deprecated = match (&cmd.deprecated, handler_deprecates) {
        (Some(replacement), _) => {
            Some(Deprecated {
                replacement: Some(replacement.clone()),
            })
        }
        (None, true) => Some(Deprecated { replacement: None }),
        (None, false) => None,
    };
    SrcDirective {
        name: cmd.name.clone(),
        module: module.unwrap_or(&cmd.array).to_owned(),
        file: path.to_owned(),
        contexts,
        arity: arity_of_flags(cmd.flags.iter().map(String::as_str)),
        block,
        unknown_flags,
        handler: cmd.handler.clone(),
        post: cmd.post.clone(),
        values: cmd.values.clone(),
        deprecated,
    }
}

/// The argument kind a stock slot handler implies.
fn arg_of_handler(handler: &str) -> Option<&'static str> {
    Some(match handler {
        "ngx_conf_set_flag_slot" => "flag",
        "ngx_conf_set_size_slot" | "ngx_conf_set_off_slot" => "size",
        "ngx_conf_set_msec_slot" | "ngx_conf_set_sec_slot" => "time",
        "ngx_conf_set_num_slot" => "number",
        "ngx_conf_set_str_slot" | "ngx_conf_set_str_array_slot" => "string",
        "ngx_conf_set_keyval_slot" => "keyval",
        "ngx_conf_set_enum_slot" => "enum",
        "ngx_conf_set_bitmask_slot" => "bitmask",
        "ngx_conf_set_bufs_slot" => "bufs",
        "ngx_conf_set_path_slot" => "path",
        "ngx_conf_set_access_slot" => "access",
        "ngx_http_set_complex_value_slot"
        | "ngx_http_set_complex_value_zero_slot"
        | "ngx_stream_set_complex_value_slot"
        | "ngx_stream_set_complex_value_zero_slot" => "complex",
        "ngx_http_set_complex_value_size_slot" | "ngx_stream_set_complex_value_size_slot" => {
            "complex-size"
        }
        "ngx_http_set_predicate_slot" => "predicate",
        "ngx_http_types_slot" => "mime-types",
        _ => return None,
    })
}

/// Stock slot handlers that append to a list, so a repeated directive adds to it.
const ACCUMULATING: &[&str] = &[
    "ngx_conf_set_str_array_slot",
    "ngx_conf_set_keyval_slot",
    "ngx_conf_set_bitmask_slot",
    "ngx_http_set_predicate_slot",
    "ngx_http_types_slot",
];

static CMD_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"cf->cmd_type\s*=\s*(NGX_\w+)\s*;").unwrap_or_else(|_| unreachable!())
});
static SETS_HANDLER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bcf->handler\s*=\s*\w+").unwrap_or_else(|_| unreachable!()));
static IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(ngx_\w+)\s*\(").unwrap_or_else(|_| unreachable!()));

/// Argument kind, repeatability and block body, from the handler and the functions it calls.
///
/// `functions` is every function of the release, since stock slot handlers live in
/// `src/core` and `src/http` while the commands that use them are spread over all modules.
pub fn handler_facts(dir: &SrcDirective, functions: &BTreeMap<String, String>) -> HandlerFacts {
    let arg = arg_of_handler(&dir.handler);
    let repeatable = if ACCUMULATING.contains(&dir.handler.as_str()) {
        Some(true)
    } else if rejects_duplicate(&dir.handler, functions, 2) {
        Some(false)
    } else {
        None
    };
    let body = if dir.block {
        functions.get(&dir.handler).and_then(|body| {
            let mut contexts: Vec<_> = CMD_TYPE
                .captures_iter(body)
                .filter_map(|c| context_of_flag(c.get(1)?.as_str()))
                .collect();
            contexts.dedup();
            if !contexts.is_empty() {
                Some(Body::Directives { contexts })
            } else if SETS_HANDLER.is_match(body) {
                Some(Body::Table {
                    table: dir.name.clone(),
                })
            } else {
                None
            }
        })
    } else {
        None
    };
    HandlerFacts {
        arg,
        repeatable,
        body,
    }
}

/// Whether `function`, or a function it calls (to `depth` levels), returns "is duplicate".
fn rejects_duplicate(function: &str, functions: &BTreeMap<String, String>, depth: u8) -> bool {
    let Some(body) = functions.get(function) else {
        return false;
    };
    if body.contains("\"is duplicate\"") {
        return true;
    }
    depth > 0
        && IDENT
            .captures_iter(body)
            .filter_map(|c| c.get(1))
            .any(|callee| {
                callee.as_str() != function
                    && callee.as_str().ends_with("_slot")
                    && rejects_duplicate(callee.as_str(), functions, depth - 1)
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arity(flags: &[&str]) -> Option<Arity> { arity_of_flags(flags.iter().copied()) }

    #[test]
    fn arity_from_flags() {
        assert_eq!(
            arity(&["NGX_HTTP_LOC_CONF", "NGX_CONF_TAKE1"]),
            Some(Arity {
                min:    1,
                max:    Some(1),
                counts: None,
            })
        );
        assert_eq!(
            arity(&["NGX_CONF_TAKE13"]),
            Some(Arity {
                min:    1,
                max:    Some(3),
                counts: Some(vec![1, 3]),
            })
        );
        assert_eq!(
            arity(&["NGX_CONF_NOARGS", "NGX_CONF_TAKE1"]),
            Some(Arity {
                min:    0,
                max:    Some(1),
                counts: None,
            })
        );
        assert_eq!(
            arity(&["NGX_CONF_TAKE1", "NGX_CONF_2MORE"]),
            Some(Arity {
                min:    1,
                max:    None,
                counts: None,
            })
        );
        assert_eq!(
            arity(&["NGX_CONF_NOARGS", "NGX_CONF_2MORE"]),
            Some(Arity {
                min:    0,
                max:    None,
                counts: Some(vec![0]),
            })
        );
        assert_eq!(arity(&["NGX_HTTP_LOC_CONF"]), None);
        let take13 = arity(&["NGX_CONF_TAKE13"]).unwrap_or_else(|| unreachable!());
        assert!(take13.allows(3) && !take13.allows(2));
    }

    #[test]
    fn handler_facts_follow_calls() {
        let functions: BTreeMap<String, String> = [
            ("ngx_conf_set_str_slot", "{ if (x) { return \"is duplicate\"; } }"),
            ("custom", "{ return ngx_conf_set_str_slot(cf, cmd, conf); }"),
            (
                "block",
                "{ cf->cmd_type = NGX_HTTP_SIF_CONF; cf->cmd_type = NGX_HTTP_LIF_CONF; }",
            ),
            ("table", "{ cf->handler = ngx_http_map; }"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let dir = |handler: &str, block: bool| {
            SrcDirective {
                name: "d".to_owned(),
                module: "m".to_owned(),
                file: "f.c".to_owned(),
                contexts: BTreeSet::new(),
                arity: None,
                block,
                unknown_flags: vec![],
                handler: handler.to_owned(),
                post: None,
                values: None,
                deprecated: None,
            }
        };
        let facts = handler_facts(&dir("custom", false), &functions);
        assert_eq!((facts.arg, facts.repeatable), (None, Some(false)));
        let facts = handler_facts(&dir("ngx_conf_set_str_array_slot", false), &functions);
        assert_eq!((facts.arg, facts.repeatable), (Some("string"), Some(true)));
        assert_eq!(
            handler_facts(&dir("block", true), &functions).body,
            Some(Body::Directives {
                contexts: vec!["http-if-in-server", "http-if-in-location"],
            })
        );
        assert_eq!(
            handler_facts(&dir("table", true), &functions).body,
            Some(Body::Table {
                table: "d".to_owned(),
            })
        );
    }
}
