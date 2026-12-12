//! `textDocument/semanticTokens/full` (`language-server.md`, "Semantic tokens").
//!
//! The syntactic part of the legend: what a file shows alone, with the directive database for
//! known names. Upstream and named-location references (`function`) wait for symbol tables (M5),
//! envsubst placeholders (`macro`) for template detection (M4). Raw bodies get no tokens: the
//! editor's Lua grammar colours them.

use std::ops::Range;

use lsp_server::ResponseError;
use lsp_types::{
    SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensLegend,
    SemanticTokensParams, SemanticTokensResult,
};
use nginx_conf_lang::analysis::context::{Place, body_place, file_contexts, name};
use nginx_conf_lang::db::Database;
use nginx_conf_lang::syntax::ast::{self, AstNode};
use nginx_conf_lang::syntax::{SyntaxKind, SyntaxToken};
use nginx_conf_lang::text::{Encoding, Lines};

use super::server::Ctx;

/// Token types, in legend order: a type's index is its number on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Type {
    Keyword,
    Namespace,
    Variable,
    String,
    Number,
    Regexp,
    Operator,
    EnumMember,
    Function,
    Macro,
    Comment,
    UnknownDirective,
}

/// The custom type for names the database doesn't know, rendered like an error by default.
const UNKNOWN_DIRECTIVE: &str = "unknownDirective";

const TYPES: [Type; 12] = [
    Type::Keyword,
    Type::Namespace,
    Type::Variable,
    Type::String,
    Type::Number,
    Type::Regexp,
    Type::Operator,
    Type::EnumMember,
    Type::Function,
    Type::Macro,
    Type::Comment,
    Type::UnknownDirective,
];

impl Type {
    fn lsp(self) -> SemanticTokenType {
        match self {
            Self::Keyword => SemanticTokenType::KEYWORD,
            Self::Namespace => SemanticTokenType::NAMESPACE,
            Self::Variable => SemanticTokenType::VARIABLE,
            Self::String => SemanticTokenType::STRING,
            Self::Number => SemanticTokenType::NUMBER,
            Self::Regexp => SemanticTokenType::REGEXP,
            Self::Operator => SemanticTokenType::OPERATOR,
            Self::EnumMember => SemanticTokenType::ENUM_MEMBER,
            Self::Function => SemanticTokenType::FUNCTION,
            Self::Macro => SemanticTokenType::MACRO,
            Self::Comment => SemanticTokenType::COMMENT,
            Self::UnknownDirective => SemanticTokenType::new(UNKNOWN_DIRECTIVE),
        }
    }

    fn index(self) -> u32 {
        let index = TYPES.iter().position(|t| *t == self).unwrap_or_default();
        u32::try_from(index).unwrap_or_default()
    }
}

/// Modifier bits, in legend order.
const DEPRECATED: u32 = 1;
const DECLARATION: u32 = 1 << 1;
const DEFAULT_LIBRARY: u32 = 1 << 2;

pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types:     TYPES.iter().map(|t| t.lsp()).collect(),
        token_modifiers: vec![
            SemanticTokenModifier::DEPRECATED,
            SemanticTokenModifier::DECLARATION,
            SemanticTokenModifier::DEFAULT_LIBRARY,
        ],
    }
}

/// `location` modifiers.
const LOCATION_MODIFIERS: [&str; 4] = ["=", "~", "~*", "^~"];
/// `if` operators.
const IF_OPERATORS: [&str; 18] = [
    "=", "!=", "~", "~*", "!~", "!~*", "-f", "!-f", "-d", "!-d", "-e", "!-e", "-x", "!-x", "(",
    ")", "!", "&&",
];
/// The `if` operators whose right side is a regex.
const IF_REGEX_OPERATORS: [&str; 4] = ["~", "~*", "!~", "!~*"];

pub fn full(
    ctx: &Ctx<'_>, params: &SemanticTokensParams,
) -> Result<Option<SemanticTokensResult>, ResponseError> {
    let document = ctx.document(&params.text_document.uri)?;
    let lines = document.lines();
    let mut found = classify(ctx.db, &document.parse.tree());
    found.sort_by_key(|t| t.range.start);
    let data = encode(&found, &lines, ctx.encoding);
    Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
        result_id: None,
        data,
    })))
}

/// A classified byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Classified {
    range:     Range<usize>,
    kind:      Type,
    modifiers: u32,
}

fn span(token: &SyntaxToken) -> Range<usize> {
    usize::from(token.text_range().start())..usize::from(token.text_range().end())
}

fn classify(db: &Database, file: &ast::SourceFile) -> Vec<Classified> {
    let mut found = Vec::new();
    for element in file.syntax().descendants_with_tokens() {
        if let Some(token) = element
            .as_token()
            .filter(|t| t.kind() == SyntaxKind::Comment)
        {
            push(&mut found, span(token), Type::Comment, 0);
        }
    }
    let top = Place::Directives(file_contexts(db, file));
    level(db, file.directives(), top, &mut found);
    found
}

/// Classifies the directives of one level, which is `place`, and the levels inside them.
fn level(
    db: &Database, directives: impl Iterator<Item = ast::Directive>, place: Place,
    found: &mut Vec<Classified>,
) {
    for directive in directives {
        classify_directive(db, &directive, matches!(place, Place::Table(_)), found);
        let (Some(block), Place::Directives(contexts)) = (directive.block(), place) else {
            continue;
        };
        let inner = body_place(db, &directive, contexts);
        level(db, block.directives(), inner, found);
    }
}

fn push(found: &mut Vec<Classified>, range: Range<usize>, kind: Type, modifiers: u32) {
    if !range.is_empty() {
        found.push(Classified {
            range,
            kind,
            modifiers,
        });
    }
}

/// Classifies a directive's name and arguments. In a table (`in_table`) the name is an entry's
/// key, which gets no token.
fn classify_directive(
    db: &Database, directive: &ast::Directive, in_table: bool, found: &mut Vec<Classified>,
) {
    let mut push = |range: Range<usize>, kind, modifiers| push(found, range, kind, modifiers);
    let (Some(name_node), Some(directive_name)) = (directive.name(), name(directive)) else {
        return;
    };
    let entries = db.named(&directive_name);
    let block = directive.block().is_some() || directive.raw_block().is_some();
    let kind = match (entries.is_empty(), block) {
        (true, _) => Type::UnknownDirective,
        (false, true) => Type::Namespace,
        (false, false) => Type::Keyword,
    };
    let deprecated = !entries.is_empty() && entries.iter().all(|d| d.deprecated.is_some());
    // A table entry's key is no directive, except `include`, which tables allow.
    if !in_table || directive_name == "include" {
        push(
            span(&name_node.token()),
            kind,
            if deprecated { DEPRECATED } else { 0 },
        );
    }

    let args: Vec<SyntaxToken> = directive.args().map(|arg| arg.token()).collect();
    let mut regex_next = directive_name == "rewrite";
    for (index, token) in args.iter().enumerate() {
        let text = token.text();
        let range = span(token);
        if regex_next {
            regex_next = false;
            push(range, Type::Regexp, 0);
            continue;
        }
        let operator = match directive_name.as_str() {
            "location" => index == 0 && LOCATION_MODIFIERS.contains(&text),
            "if" => IF_OPERATORS.contains(&text),
            _ => false,
        };
        if operator {
            regex_next = match directive_name.as_str() {
                "location" => text.starts_with('~'),
                _ => IF_REGEX_OPERATORS.contains(&text),
            };
            push(range, Type::Operator, 0);
            continue;
        }
        match token.kind() {
            SyntaxKind::QuotedString => {
                let mut at = range.start;
                for (variable, modifiers) in variables(db, text, range.start) {
                    push(at..variable.start, Type::String, 0);
                    at = variable.end;
                    push(variable, Type::Variable, modifiers);
                }
                push(at..range.end, Type::String, 0);
            }
            SyntaxKind::Word if matches!(text, "on" | "off") => {
                push(range, Type::EnumMember, 0);
            }
            SyntaxKind::Word if is_number(text) => push(range, Type::Number, 0),
            SyntaxKind::Word => {
                let defines = matches!(directive_name.as_str(), "set" | "map") && {
                    let definition = if directive_name == "set" { 0 } else { 1 };
                    index == definition
                };
                for (variable, modifiers) in variables(db, text, range.start) {
                    let modifiers = if defines {
                        modifiers | DECLARATION
                    } else {
                        modifiers
                    };
                    push(variable, Type::Variable, modifiers);
                }
            }
            _ => {}
        }
    }
}

/// The variables in `text`, which starts at byte `base`: `$name` and `${name}`, the name of
/// letters, digits and `_`. nginx expands them in quoted strings of both kinds, as quotes are
/// gone before it compiles a value. An embedded variable gets `defaultLibrary`.
fn variables(db: &Database, text: &str, base: usize) -> Vec<(Range<usize>, u32)> {
    let bytes = text.as_bytes();
    let is_name = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) != Some(&b'$') {
            i += 1;
            continue;
        }
        let (name, end) = if bytes.get(i + 1) == Some(&b'{') {
            let close = bytes
                .get(i + 2..)
                .and_then(|rest| rest.iter().position(|b| *b == b'}'));
            match close {
                Some(len) => (text.get(i + 2..i + 2 + len).unwrap_or_default(), i + 3 + len),
                None => ("", i + 1),
            }
        } else {
            let len = bytes
                .get(i + 1..)
                .unwrap_or_default()
                .iter()
                .take_while(|b| is_name(**b))
                .count();
            (text.get(i + 1..i + 1 + len).unwrap_or_default(), i + 1 + len)
        };
        if !name.is_empty() && name.bytes().all(is_name) {
            let embedded = !db.variable(name).is_empty();
            found.push((base + i..base + end, if embedded { DEFAULT_LIBRARY } else { 0 }));
        }
        i = end.max(i + 1);
    }
    found
}

/// A number, size or time: digits first, then digits, unit letters and at most one `.` (`80`,
/// `10m`, `1h30m`, `1.5`), so an address such as `127.0.0.1` is none.
fn is_number(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || "kKmMgGsShdwy".contains(c))
        && text.matches('.').count() <= 1
}

/// The tokens in the protocol's relative encoding. Each is cut at line breaks, since clients
/// need not support tokens that span lines.
fn encode(found: &[Classified], lines: &Lines<'_>, encoding: Encoding) -> Vec<SemanticToken> {
    let text = lines.text();
    let mut data = Vec::new();
    let (mut previous_line, mut previous_start) = (0, 0);
    for token in found {
        let mut start = token.range.start;
        while start < token.range.end {
            let rest = text.get(start..token.range.end).unwrap_or_default();
            let piece_end = rest.find('\n').map_or(token.range.end, |n| start + n);
            let piece = text.get(start..piece_end).unwrap_or_default();
            let piece = piece.strip_suffix('\r').unwrap_or(piece);
            let length = match encoding {
                Encoding::Utf8 => piece.len(),
                Encoding::Utf16 => piece.encode_utf16().count(),
            };
            if length > 0 {
                let position = lines.wide_position(start, encoding);
                let delta_line = position.line - previous_line;
                let delta_start = if delta_line == 0 {
                    position.column - previous_start
                } else {
                    position.column
                };
                data.push(SemanticToken {
                    delta_line,
                    delta_start,
                    length: u32::try_from(length).unwrap_or(u32::MAX),
                    token_type: token.kind.index(),
                    token_modifiers_bitset: token.modifiers,
                });
                previous_line = position.line;
                previous_start = position.column;
            }
            start = piece_end + 1;
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use nginx_conf_lang::db::database;
    use nginx_conf_lang::syntax::parse;

    use super::*;

    /// Each classified range as `kind text`.
    fn tokens(text: &str) -> Vec<String> {
        let mut found = classify(database(), &parse(text).tree());
        found.sort_by_key(|t| t.range.start);
        found
            .iter()
            .map(|t| {
                let mut line = format!("{:?} {}", t.kind, &text[t.range.clone()]);
                for (bit, label) in [
                    (DEPRECATED, "deprecated"),
                    (DECLARATION, "declaration"),
                    (DEFAULT_LIBRARY, "defaultLibrary"),
                ] {
                    if t.modifiers & bit != 0 {
                        line.push_str(" +");
                        line.push_str(label);
                    }
                }
                line
            })
            .collect()
    }

    #[test]
    fn names_arguments_and_comments() {
        let text = "http { # web\n  sendfile on; foo_bar 10m;\n  \
                    location ~* \\.php$ { return 301 \"https://$host$request_uri\"; }\n}";
        expect_test::expect![[r#"
            [
                "Namespace http",
                "Comment # web",
                "Keyword sendfile",
                "EnumMember on",
                "UnknownDirective foo_bar",
                "Number 10m",
                "Namespace location",
                "Operator ~*",
                "Regexp \\.php$",
                "Keyword return",
                "Number 301",
                "String \"https://",
                "Variable $host +defaultLibrary",
                "Variable $request_uri +defaultLibrary",
                "String \"",
            ]
        "#]]
        .assert_debug_eq(&tokens(text));
    }

    #[test]
    fn variables_in_words_single_quotes_and_braces() {
        let text = "set $a '${b}x$1'; if ($http_x ~ ^/(a)) { set $c $a$host; }";
        expect_test::expect![[r#"
            [
                "Keyword set",
                "Variable $a +declaration",
                "String '",
                "Variable ${b}",
                "String x",
                "Variable $1",
                "String '",
                "Namespace if",
                "Variable $http_x +defaultLibrary",
                "Operator ~",
                "Regexp ^/(a))",
                "Keyword set",
                "Variable $c +declaration",
                "Variable $a",
                "Variable $host +defaultLibrary",
            ]
        "#]]
        .assert_debug_eq(&tokens(text));
    }

    #[test]
    fn table_keys_are_no_directives() {
        let text =
            "http { types { text/html html; } map $a $b { default 0; ~^/x $1; include m; } }";
        expect_test::expect![[r#"
            [
                "Namespace http",
                "Namespace types",
                "Namespace map",
                "Variable $a",
                "Variable $b +declaration",
                "Number 0",
                "Variable $1",
                "Keyword include",
            ]
        "#]]
        .assert_debug_eq(&tokens(text));
        // The shape of nginx's `mime.types`.
        let mime = "types {\n    text/html html htm;\n    image/gif gif;\n}\n";
        assert_eq!(tokens(mime), ["Namespace types"]);
    }

    #[test]
    fn numbers_are_not_addresses() {
        assert!(is_number("80") && is_number("1h30m") && is_number("1.5"));
        assert!(!is_number("127.0.0.1") && !is_number("80/tcp") && !is_number("off"));
    }

    #[test]
    fn tokens_spanning_lines_are_cut() {
        let text = "a \"x\r\n𝄞y\";";
        let lines = Lines::new(text);
        let mut found = classify(database(), &parse(text).tree());
        found.sort_by_key(|t| t.range.start);
        let data = encode(&found, &lines, Encoding::Utf16);
        let simple: Vec<(u32, u32, u32)> = data
            .iter()
            .map(|t| (t.delta_line, t.delta_start, t.length))
            .collect();
        // `a`, then `"x` on line 0, then `𝄞y"` (four UTF-16 units) on line 1.
        assert_eq!(simple, [(0, 0, 1), (0, 2, 2), (1, 0, 4)]);
    }
}
