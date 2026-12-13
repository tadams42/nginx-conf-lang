//! A tolerant, regex-level reader of the `ngx_command_t` arrays in nginx's C sources.
//!
//! Nothing is compiled or preprocessed: comments and preprocessor lines are dropped (so both arms
//! of an `#if` are kept), and the few C constructs that declare directives are matched by shape.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

/// Everything one C file says about directives.
#[derive(Debug, Default, Clone)]
pub struct CFile {
    /// `ngx_module_t` definitions: module name → name of its commands array.
    pub modules:   Vec<(String, String)>,
    /// Commands from every `ngx_command_t` array in the file, with `array` naming the array.
    pub commands:  Vec<CCommand>,
    /// Function definitions: name → body, comments stripped.
    pub functions: BTreeMap<String, String>,
    /// `ngx_conf_enum_t` and `ngx_conf_bitmask_t` arrays: name → values. A command's `post` may
    /// name one defined in another file (`ngx_http_upstream_cache_method_mask`).
    pub values:    BTreeMap<String, Vec<String>>,
}

/// One `ngx_command_t` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CCommand {
    pub array:      String,
    pub name:       String,
    /// The type field split at `|`, e.g. `["NGX_HTTP_LOC_CONF", "NGX_CONF_TAKE1"]`.
    pub flags:      Vec<String>,
    pub handler:    String,
    /// The `post` field without a leading `&`, or `None` for `NULL`/`0`.
    pub post:       Option<String>,
    /// Values of the `ngx_conf_enum_t` or `ngx_conf_bitmask_t` array that `post` names.
    pub values:     Option<Vec<String>>,
    /// Set when `post` names an `ngx_conf_deprecated_t`: the replacement directive it names.
    pub deprecated: Option<String>,
}

/// Blanks the lines of `#if 0` arms (up to the matching `#else`, `#elif` or `#endif`), which
/// hold dead code that would otherwise be read as directives.
fn drop_if0(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut depth = 0_usize; // > 0: inside an `#if 0` arm, counting nested `#if`s
    for line in src.split_inclusive('\n') {
        let directive = line.trim_start().strip_prefix('#').map(str::trim_start);
        let word = directive.map(|d| {
            d.split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or_default()
        });
        if depth == 0 {
            if word == Some("if")
                && directive.is_some_and(|d| d.get(2..).is_some_and(|r| r.trim() == "0"))
            {
                depth = 1;
                out.push('\n');
            } else {
                out.push_str(line);
            }
            continue;
        }
        match word {
            Some("if" | "ifdef" | "ifndef") => depth += 1,
            Some("endif") => depth -= 1,
            Some("else" | "elif") if depth == 1 => depth = 0,
            _ => {}
        }
        if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Removes comments, preprocessor lines and `#if 0` arms, keeping string and character literals
/// intact. Both arms of every other `#if` are kept.
///
/// Line breaks are kept, so the result has the line structure of the input.
pub fn strip(src: &str) -> String {
    let src = drop_if0(src);
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut at_line_start = true;
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                    }
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
                out.push(' ');
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        at_line_start = true;
                        break;
                    }
                }
            }
            '#' if at_line_start => {
                // A preprocessor line, with backslash continuations.
                let mut prev = '\0';
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        if prev != '\\' {
                            break;
                        }
                    }
                    prev = c;
                }
                at_line_start = true;
            }
            '"' | '\'' => {
                out.push(c);
                let mut escaped = false;
                for d in chars.by_ref() {
                    out.push(d);
                    if escaped {
                        escaped = false;
                    } else if d == '\\' {
                        escaped = true;
                    } else if d == c || d == '\n' {
                        break;
                    }
                }
                at_line_start = false;
            }
            '\n' => {
                out.push(c);
                at_line_start = true;
            }
            c if c.is_whitespace() => out.push(c),
            c => {
                out.push(c);
                at_line_start = false;
            }
        }
    }
    out
}

/// Byte offset just past the bracket that closes the one at `open`, skipping string literals.
fn matching_close(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (open_ch, close_ch) = match bytes.get(open)? {
        b'{' => (b'{', b'}'),
        b'(' => (b'(', b')'),
        _ => return None,
    };
    let mut depth = 0_usize;
    let mut i = open;
    while let Some(&b) = bytes.get(i) {
        if b == b'"' || b == b'\'' {
            i += 1;
            while let Some(&s) = bytes.get(i) {
                if s == b'\\' {
                    i += 1;
                } else if s == b {
                    break;
                }
                i += 1;
            }
        } else if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

/// Splits at `sep` outside brackets and string literals, trimming each part.
pub fn split_top_level(text: &str, sep: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' | b'\'' => {
                i += 1;
                while let Some(&s) = bytes.get(i) {
                    if s == b'\\' {
                        i += 1;
                    } else if s == b {
                        break;
                    }
                    i += 1;
                }
            }
            b'{' | b'(' | b'[' => depth += 1_i32,
            b'}' | b')' | b']' => depth -= 1_i32,
            _ if b == sep && depth == 0_i32 => {
                parts.push(text.get(start..i).unwrap_or_default().trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(text.get(start..).unwrap_or_default().trim());
    parts
}

static COMMANDS_ARRAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"ngx_command_t\s+(\w+)\s*\[\s*\]\s*=\s*\{").unwrap_or_else(|_| unreachable!())
});
static MODULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"ngx_module_t\s+(\w+)\s*=\s*\{").unwrap_or_else(|_| unreachable!())
});
static VALUES_ARRAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"ngx_conf_(?:enum|bitmask)_t\s+(\w+)\s*\[\s*\]\s*=\s*\{")
        .unwrap_or_else(|_| unreachable!())
});
static DEPRECATED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"ngx_conf_deprecated_t\s+(\w+)\s*=\s*\{\s*\w+\s*,\s*"[^"]*"\s*,\s*"([^"]*)"\s*\}"#)
        .unwrap_or_else(|_| unreachable!())
});
static NGX_STRING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^ngx_string\s*\(\s*"([^"]*)"\s*\)$"#).unwrap_or_else(|_| unreachable!())
});
static NGX_STRING_ANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"ngx_string\s*\(\s*"([^"]*)"\s*\)"#).unwrap_or_else(|_| unreachable!())
});
static FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^([A-Za-z_]\w*)\s*\(").unwrap_or_else(|_| unreachable!()));

/// Reads the directive declarations of one C file.
pub fn scrape(src: &str) -> CFile {
    let text = strip(src);
    let mut file = CFile::default();

    let values = &mut file.values;
    for caps in VALUES_ARRAY.captures_iter(&text) {
        let (Some(whole), Some(name)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let open = whole.end() - 1;
        let Some(close) = matching_close(&text, open) else {
            continue;
        };
        let body = text.get(open..close).unwrap_or_default();
        let list = NGX_STRING_ANY
            .captures_iter(body)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_owned()))
            .collect();
        values.insert(name.as_str().to_owned(), list);
    }

    let deprecated: BTreeMap<&str, &str> = DEPRECATED
        .captures_iter(&text)
        .filter_map(|c| Some((c.get(1)?.as_str(), c.get(2)?.as_str())))
        .collect();

    for caps in COMMANDS_ARRAY.captures_iter(&text) {
        let (Some(whole), Some(array)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let open = whole.end() - 1;
        let Some(close) = matching_close(&text, open) else {
            continue;
        };
        let inner = text.get(open + 1..close - 1).unwrap_or_default();
        for entry in split_top_level(inner, b',') {
            let Some(entry) = entry.strip_prefix('{').and_then(|e| e.strip_suffix('}')) else {
                // `ngx_null_command` and empty trailing parts.
                continue;
            };
            let fields = split_top_level(entry, b',');
            let [name, flags, handler, _conf, _offset, post, ..] = fields.as_slice() else {
                continue;
            };
            let Some(name) = NGX_STRING.captures(name).and_then(|c| c.get(1)) else {
                continue;
            };
            let post = post.trim_start_matches('&').trim();
            let post = (!post.is_empty() && post != "NULL" && post != "0").then(|| post.to_owned());
            let post_values = post.as_ref().and_then(|p| file.values.get(p)).cloned();
            let post_deprecated = post
                .as_ref()
                .and_then(|p| deprecated.get(p.as_str()))
                .map(|r| (*r).to_owned());
            file.commands.push(CCommand {
                array: array.as_str().to_owned(),
                name: name.as_str().to_owned(),
                flags: split_top_level(flags, b'|')
                    .into_iter()
                    .map(|f| f.trim_matches(|c| c == '(' || c == ')').trim().to_owned())
                    .filter(|f| !f.is_empty())
                    .collect(),
                handler: (*handler).to_owned(),
                post,
                values: post_values,
                deprecated: post_deprecated,
            });
        }
    }

    for caps in MODULE.captures_iter(&text) {
        let (Some(whole), Some(name)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let open = whole.end() - 1;
        let Some(close) = matching_close(&text, open) else {
            continue;
        };
        let inner = text.get(open + 1..close - 1).unwrap_or_default();
        let array = split_top_level(inner, b',')
            .into_iter()
            .find(|item| file.commands.iter().any(|c| c.array == *item));
        if let Some(array) = array {
            file.modules
                .push((name.as_str().to_owned(), array.to_owned()));
        }
    }

    file.functions = functions_of(&text);

    file
}

/// Function definitions in comment-stripped `text`: name → body (braces included).
fn functions_of(text: &str) -> BTreeMap<String, String> {
    let mut functions = BTreeMap::new();
    for caps in FUNCTION.captures_iter(text) {
        let (Some(whole), Some(name)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let Some(params_end) = matching_close(text, whole.end() - 1) else {
            continue;
        };
        let rest = text.get(params_end..).unwrap_or_default();
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('{') {
            continue;
        }
        let open = params_end + (rest.len() - trimmed.len());
        let Some(close) = matching_close(text, open) else {
            continue;
        };
        functions.insert(
            name.as_str().to_owned(),
            text.get(open..close).unwrap_or_default().to_owned(),
        );
    }

    functions
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
/*
 * Copyright (C) Igor Sysoev
 */

#include <ngx_config.h>

static ngx_conf_enum_t  ngx_http_demo_modes[] = {
    { ngx_string("off"), 0 },
#if (NGX_HAVE_X)
    { ngx_string("on"), 1 },
#endif
    { ngx_null_string, 0 }
};

static ngx_conf_deprecated_t  ngx_http_demo_old_deprecated = {
    ngx_conf_deprecated, "demo_old", "demo_new"
};

static ngx_command_t  ngx_http_demo_commands[] = {

    { ngx_string("demo_mode"),
      NGX_HTTP_MAIN_CONF|NGX_HTTP_SRV_CONF
                        |NGX_CONF_TAKE1,   /* a comment, with { braces } */
      ngx_conf_set_enum_slot,
      NGX_HTTP_LOC_CONF_OFFSET,
      offsetof(ngx_http_demo_conf_t, mode),
      &ngx_http_demo_modes },

#if (NGX_HTTP_SSL)
    { ngx_string("demo_old"),
      NGX_HTTP_LOC_CONF|NGX_CONF_FLAG,
      ngx_conf_set_flag_slot,
      NGX_HTTP_LOC_CONF_OFFSET,
      0,
      &ngx_http_demo_old_deprecated },
#endif

    { ngx_string("demo"),
      NGX_HTTP_SRV_CONF|NGX_CONF_BLOCK|NGX_CONF_NOARGS,
      ngx_http_demo_block,
      0,
      0,
      NULL },

      ngx_null_command
};

ngx_module_t  ngx_http_demo_module = {
    NGX_MODULE_V1,
    &ngx_http_demo_module_ctx,             /* module context */
    ngx_http_demo_commands,                /* module directives */
    NGX_HTTP_MODULE,                       /* module type */
    NULL,
    NGX_MODULE_V1_PADDING
};

static char *
ngx_http_demo_block(ngx_conf_t *cf, ngx_command_t *cmd, void *conf)
{
    if (x) {
        return "is duplicate";
    }
    cf->cmd_type = NGX_HTTP_LOC_CONF;
    return "}";
}
"#;

    #[test]
    fn reads_commands_module_values_and_functions() {
        let file = scrape(SAMPLE);
        assert_eq!(
            file.modules,
            vec![("ngx_http_demo_module".to_owned(), "ngx_http_demo_commands".to_owned())]
        );
        let names: Vec<_> = file.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["demo_mode", "demo_old", "demo"]);

        let mode = &file.commands[0];
        assert_eq!(
            mode.flags,
            ["NGX_HTTP_MAIN_CONF", "NGX_HTTP_SRV_CONF", "NGX_CONF_TAKE1"]
        );
        assert_eq!(mode.handler, "ngx_conf_set_enum_slot");
        assert_eq!(mode.values.as_deref(), Some(&["off".to_owned(), "on".to_owned()][..]));
        assert_eq!(mode.deprecated, None);

        assert_eq!(file.commands[1].deprecated.as_deref(), Some("demo_new"));
        assert_eq!(file.commands[2].post, None);

        let body = &file.functions["ngx_http_demo_block"];
        assert!(body.contains("cf->cmd_type = NGX_HTTP_LOC_CONF;"));
        assert!(body.ends_with('}'));
    }

    #[test]
    fn strip_keeps_strings_and_lines() {
        let src = "a /* x\ny */ \"/* not */\" // c\n#define X \\\n  1\nb '\"'";
        assert_eq!(strip(src), "a \n  \"/* not */\" \n\n\nb '\"'");
    }

    #[test]
    fn strip_drops_if0_arms() {
        let src = "a\n#if 0\nb\n#if (X)\nc\n#endif\n#else\nd\n#endif\ne\n#if 0\nf\n#endif\n";
        assert_eq!(strip(src), "a\n\n\n\n\n\n\nd\n\ne\n\n\n\n");
    }
}
