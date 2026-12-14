//! `textDocument/semanticTokens/full` (`language-server.md`, "Semantic tokens").
//!
//! What a file shows alone, with the directive database for known names and for what directives
//! define and use (`analysis::symbols`): upstream and named-location names (`function`), variable
//! definitions (`declaration`). Envsubst placeholders (`macro`) need the resolved configuration,
//! since a variable is one only if nothing defines it. Raw bodies get no tokens: the editor's Lua
//! grammar colours them.

use std::collections::HashSet;
use std::ops::Range;

use lsp_server::ResponseError;
use lsp_types::{
    SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensLegend,
    SemanticTokensParams, SemanticTokensResult,
};
use nginx_conf_lang::analysis::args::{
    self, IF_OPERATORS, IF_REGEX_OPERATORS, LOCATION_MODIFIERS, looks_numeric,
};
use nginx_conf_lang::analysis::availability::{embedded, enabled};
use nginx_conf_lang::analysis::context::{Place, body_place, name};
use nginx_conf_lang::analysis::symbols::{Kind, Protocol, Role, occurrences};
use nginx_conf_lang::db::{Database, Directive};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::syntax::ast::{self, AstNode};
use nginx_conf_lang::syntax::{SyntaxKind, SyntaxToken};
use nginx_conf_lang::text::WideLines;
use nginx_conf_lang::workspace::ContextSource;

use super::navigation::placeholders;
use super::server::Ctx;

/// Declares the token types once: the enum, whose discriminant is a type's number on the wire,
/// and the legend in the same order.
macro_rules! token_types {
    ($($(#[$meta:meta])* $variant:ident => $lsp:expr),* $(,)?) => {
        /// Token types, in legend order.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u32)]
        enum Type {
            $($(#[$meta])* $variant),*
        }

        /// The legend's token types, one per [`Type`] in its order.
        const TYPES: &[SemanticTokenType] = &[$($lsp),*];
    };
}

token_types! {
    Keyword => SemanticTokenType::KEYWORD,
    Namespace => SemanticTokenType::NAMESPACE,
    Variable => SemanticTokenType::VARIABLE,
    String => SemanticTokenType::STRING,
    Number => SemanticTokenType::NUMBER,
    Regexp => SemanticTokenType::REGEXP,
    Operator => SemanticTokenType::OPERATOR,
    EnumMember => SemanticTokenType::ENUM_MEMBER,
    Function => SemanticTokenType::FUNCTION,
    Macro => SemanticTokenType::MACRO,
    Comment => SemanticTokenType::COMMENT,
    // Names the database doesn't know, rendered like an error by default.
    UnknownDirective => SemanticTokenType::new("unknownDirective"),
}

impl Type {
    /// The type's number on the wire: its index in the legend.
    #[expect(clippy::as_conversions, reason = "reads the `repr(u32)` discriminant")]
    const fn index(self) -> u32 { self as u32 }
}

/// Modifier bits, in legend order.
const DEPRECATED: u32 = 1;
const DECLARATION: u32 = 1 << 1;
const DEFAULT_LIBRARY: u32 = 1 << 2;

pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types:     TYPES.to_vec(),
        token_modifiers: vec![
            SemanticTokenModifier::DEPRECATED,
            SemanticTokenModifier::DECLARATION,
            SemanticTokenModifier::DEFAULT_LIBRARY,
        ],
    }
}

pub fn full(
    ctx: &Ctx<'_>, params: &SemanticTokensParams,
) -> Result<Option<SemanticTokensResult>, ResponseError> {
    let uri = &params.text_document.uri;
    let document = ctx.document(uri)?;
    // A file that isn't nginx configuration is left to the grammar (A125).
    if ctx.ws.context(ctx.db, uri, &document.parse).source == ContextSource::Foreign {
        return Ok(Some(SemanticTokensResult::Tokens(SemanticTokens::default())));
    }
    let lines = WideLines::new(&document.text, ctx.encoding);
    let placeholders: HashSet<usize> = placeholders(ctx, uri)
        .into_iter()
        .map(|p| p.span.start)
        .collect();
    let env = Env {
        db:           ctx.db,
        settings:     ctx.settings,
        placeholders: &placeholders,
    };
    let mut found = classify(&env, &document.parse.tree(), ctx.top);
    found.sort_by_key(|t| t.range.start);
    let data = encode(&found, &lines);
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

/// What classifying reads besides the tree: the database, the document's settings (which modules
/// are on) and where the placeholders start.
struct Env<'a> {
    db:           &'a Database,
    settings:     &'a Settings,
    placeholders: &'a HashSet<usize>,
}

fn classify(env: &Env<'_>, file: &ast::SourceFile, top: Place) -> Vec<Classified> {
    let mut found = Vec::new();
    for element in file.syntax().descendants_with_tokens() {
        if let Some(token) = element
            .as_token()
            .filter(|t| t.kind() == SyntaxKind::Comment)
        {
            push(&mut found, span(token), Type::Comment, 0);
        }
    }
    // The top level's own protocol, or http when it tells none.
    level(env, file.directives(), top, Protocol::Http, &mut found);
    found
}

/// Classifies the directives of one level, which is `place`, and the levels inside them. A table's
/// entries are of the `protocol` of the block holding them.
fn level(
    env: &Env<'_>, directives: impl Iterator<Item = ast::Directive>, place: Place,
    protocol: Protocol, found: &mut Vec<Classified>,
) {
    let protocol = match place {
        Place::Directives(contexts) => Protocol::of(contexts).unwrap_or(protocol),
        Place::Table(_) | Place::Raw => protocol,
    };
    for directive in directives {
        let marks = Marks {
            definitions: HashSet::new(),
            protocol,
        };
        classify_directive(env, &directive, place, marks, found);
        let (Some(block), Place::Directives(contexts)) = (directive.block(), place) else {
            continue;
        };
        let inner = body_place(env.db, &directive, contexts);
        level(env, block.directives(), inner, protocol, found);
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

/// What a directive's variables are: where the ones it defines start, and whose embedded
/// variables they may be.
struct Marks {
    definitions: HashSet<usize>,
    protocol:    Protocol,
}

/// Classifies a directive's name and arguments, which is in `place`. In a table the name is an
/// entry's key, which gets no token.
fn classify_directive(
    env: &Env<'_>, directive: &ast::Directive, place: Place, mut marks: Marks,
    found: &mut Vec<Classified>,
) {
    let in_table = matches!(place, Place::Table(_));
    for occurrence in occurrences(env.db, env.settings, directive, place) {
        let definition = occurrence.role == Role::Definition;
        match occurrence.kind {
            Kind::Upstream | Kind::NamedLocation => {
                let modifiers = if definition { DECLARATION } else { 0 };
                push(found, occurrence.span, Type::Function, modifiers);
            }
            Kind::Variable if definition => {
                marks.definitions.insert(occurrence.span.start);
            }
            Kind::Variable | Kind::Ref(_) => {}
        }
    }
    let mut push = |range: Range<usize>, kind, modifiers| push(found, range, kind, modifiers);
    let (Some(name_node), Some(directive_name)) = (directive.name(), name(directive)) else {
        return;
    };
    // A disabled module's directive is unknown, as the diagnostics say (D79).
    let entries: Vec<&Directive> = env
        .db
        .named(&directive_name)
        .iter()
        .filter(|d| enabled(&d.source, env.settings))
        .collect();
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
                for (variable, kind, modifiers) in variables(env, text, range.start, &marks) {
                    push(at..variable.start, Type::String, 0);
                    at = variable.end;
                    push(variable, kind, modifiers);
                }
                push(at..range.end, Type::String, 0);
            }
            SyntaxKind::Word if matches!(text, "on" | "off") => {
                push(range, Type::EnumMember, 0);
            }
            SyntaxKind::Word if looks_numeric(text) => push(range, Type::Number, 0),
            SyntaxKind::Word => {
                for (variable, kind, modifiers) in variables(env, text, range.start, &marks) {
                    push(variable, kind, modifiers);
                }
            }
            _ => {}
        }
    }
}

/// The variables in `text`, which starts at byte `base`, with their type and modifiers: a
/// placeholder is a `macro`; an embedded variable gets `defaultLibrary`, a definition
/// `declaration`.
fn variables(
    env: &Env<'_>, text: &str, base: usize, marks: &Marks,
) -> Vec<(Range<usize>, Type, u32)> {
    args::variables(text, base)
        .into_iter()
        .map(|v| {
            if env.placeholders.contains(&v.range.start) {
                return (v.range, Type::Macro, 0);
            }
            let mut modifiers = 0;
            let name = v.name.to_ascii_lowercase();
            if embedded(env.db, env.settings, marks.protocol, &name) {
                modifiers |= DEFAULT_LIBRARY;
            }
            if marks.definitions.contains(&v.range.start) {
                modifiers |= DECLARATION;
            }
            (v.range, Type::Variable, modifiers)
        })
        .collect()
}

/// The tokens in the protocol's relative encoding. Each is cut at line breaks, since clients
/// need not support tokens that span lines.
fn encode(found: &[Classified], lines: &WideLines<'_>) -> Vec<SemanticToken> {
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
            let length = lines.encoding().width(piece);
            if length > 0 {
                let position = lines.position(start);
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
    use nginx_conf_lang::analysis::context::file_contexts;
    use nginx_conf_lang::db::database;
    use nginx_conf_lang::syntax::parse;

    use super::*;

    /// Each classified range as `kind text`.
    fn tokens(text: &str) -> Vec<String> { tokens_with(text, &Settings::default()) }

    /// [`tokens`] under `settings`.
    fn tokens_with(text: &str, settings: &Settings) -> Vec<String> {
        let file = parse(text).tree();
        let top = Place::Directives(file_contexts(database(), &file));
        let placeholders = HashSet::new();
        let env = Env {
            db: database(),
            settings,
            placeholders: &placeholders,
        };
        let mut found = classify(&env, &file, top);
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
    fn directives_of_disabled_modules_are_unknown() {
        let text = "http { server { location / { content_by_lua_block { } } } }";
        let none: Settings = serde_json::from_value(serde_json::json!({ "modules": [] })).unwrap();
        let lua = |kind: &str| format!("{kind} content_by_lua_block");
        assert!(tokens(text).contains(&lua("Namespace")));
        assert!(tokens_with(text, &none).contains(&lua("UnknownDirective")));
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
    fn upstreams_and_named_locations_are_functions() {
        let text = "http { upstream b { } server { location @fb { } location / {\n  \
                    try_files $uri @fb; proxy_pass http://b/x; } } }";
        let functions: Vec<String> = tokens(text)
            .into_iter()
            .filter(|t| t.starts_with("Function"))
            .collect();
        assert_eq!(
            functions,
            [
                "Function b +declaration",
                "Function @fb +declaration",
                "Function @fb",
                "Function b",
            ]
        );
    }

    #[test]
    fn embedded_variables_of_the_protocol_only() {
        let found = tokens("stream { server { return $host$remote_addr; } }");
        assert!(found.contains(&"Variable $host".to_owned()), "{found:?}");
        assert!(
            found.contains(&"Variable $remote_addr +defaultLibrary".to_owned()),
            "{found:?}"
        );
    }

    #[test]
    fn placeholders_are_macros() {
        let text = "listen ${NGINX_PORT};";
        let file = parse(text).tree();
        let top = Place::Directives(file_contexts(database(), &file));
        let settings = Settings::default();
        let placeholders = HashSet::from([7]);
        let env = Env {
            db:           database(),
            settings:     &settings,
            placeholders: &placeholders,
        };
        let found = classify(&env, &file, top);
        assert!(
            found
                .iter()
                .any(|t| t.kind == Type::Macro && t.range == (7..20))
        );
    }

    #[test]
    fn tokens_spanning_lines_are_cut() {
        let text = "a \"x\r\n𝄞y\";";
        let lines = WideLines::new(text, nginx_conf_lang::text::Encoding::Utf16);
        let file = parse(text).tree();
        let top = Place::Directives(file_contexts(database(), &file));
        let settings = Settings::default();
        let placeholders = HashSet::new();
        let env = Env {
            db:           database(),
            settings:     &settings,
            placeholders: &placeholders,
        };
        let mut found = classify(&env, &file, top);
        found.sort_by_key(|t| t.range.start);
        let data = encode(&found, &lines);
        let simple: Vec<(u32, u32, u32)> = data
            .iter()
            .map(|t| (t.delta_line, t.delta_start, t.length))
            .collect();
        // `a`, then `"x` on line 0, then `𝄞y"` (four UTF-16 units) on line 1.
        assert_eq!(simple, [(0, 0, 1), (0, 2, 2), (1, 0, 4)]);
    }
}
