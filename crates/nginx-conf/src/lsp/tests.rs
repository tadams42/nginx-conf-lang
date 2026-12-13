//! Fixtures for the feature handlers, and tests of the ones that need no more than a document.

use std::collections::HashMap;
use std::path::Path;

use lsp_types::{
    CompletionParams, DocumentFormattingParams, DocumentSymbolParams, DocumentSymbolResponse,
    FoldingRangeParams, FormattingOptions, HoverParams, PartialResultParams, Position,
    TextDocumentIdentifier, TextDocumentPositionParams, Uri, WorkDoneProgressParams,
};
use nginx_conf_lang::config::diagnostics::{Found, of_file};
use nginx_conf_lang::db::database;
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::text::Encoding;
use nginx_conf_lang::workspace::Workspace;

use super::document::{Document, Positions};
use super::server::{Ctx, guard};
use super::workspace::WorkspaceState;
use super::{Client, diagnostics, folding, formatting, symbols};

/// One open document, from a text with an optional `$0` cursor marker.
pub struct Fixture {
    pub uri:      Uri,
    pub text:     String,
    pub cursor:   usize,
    pub settings: Settings,
    /// Whether the client shows related information.
    pub related:  bool,
    documents:    HashMap<Uri, Document>,
    /// An empty workspace: the document is a file no root reaches.
    ws:           WorkspaceState,
}

impl Fixture {
    pub fn new(fixture: &str) -> Self {
        let cursor = fixture.find("$0").unwrap_or_default();
        let text = fixture.replacen("$0", "", 1);
        let uri: Uri = "file:///etc/nginx/test.conf".parse().unwrap();
        #[expect(
            clippy::mutable_key_type,
            reason = "`Uri` hashes and compares its text, which never changes"
        )]
        let mut documents = HashMap::new();
        documents.insert(uri.clone(), Document::new(1, text.clone()));
        Self {
            uri,
            text,
            cursor,
            settings: Settings::default(),
            related: true,
            documents,
            ws: WorkspaceState::default(),
        }
    }

    /// Runs `f` with a context in which the client supports everything (related information as
    /// `self.related` says), positions in UTF-16.
    pub fn with_ctx<T>(&self, f: impl FnOnce(&Ctx<'_>) -> T) -> T {
        let ctx = Ctx {
            encoding:  Encoding::Utf16,
            client:    Client {
                configuration:          true,
                register_configuration: true,
                snippets:               true,
                related_information:    self.related,
                label_details:          true,
                watch_files:            true,
                relative_patterns:      true,
            },
            settings:  &self.settings,
            // An orphan: the file's pragma, or what its contents suggest.
            top:       Workspace::default()
                .file_context(database(), Path::new(""), &self.documents[&self.uri].parse)
                .top,
            db:        database(),
            documents: &self.documents,
            ws:        &self.ws,
        };
        f(&ctx)
    }

    fn document(&self) -> TextDocumentIdentifier { TextDocumentIdentifier::new(self.uri.clone()) }

    fn position(&self) -> TextDocumentPositionParams {
        let lines = Positions::new(&self.text, Encoding::Utf16);
        TextDocumentPositionParams::new(self.document(), lines.position(self.cursor))
    }

    pub fn completion_params(&self) -> CompletionParams {
        CompletionParams {
            text_document_position:    self.position(),
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params:     PartialResultParams::default(),
            context:                   None,
        }
    }

    pub fn hover_params(&self) -> HoverParams {
        HoverParams {
            text_document_position_params: self.position(),
            work_done_progress_params:     WorkDoneProgressParams::default(),
        }
    }
}

#[test]
fn formatting_replaces_the_whole_text_or_nothing() {
    let format = |text: &str| {
        let fixture = Fixture::new(text);
        let params = DocumentFormattingParams {
            text_document:             fixture.document(),
            options:                   FormattingOptions::default(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        fixture.with_ctx(|ctx| formatting::format(ctx, &params).unwrap())
    };
    let edits = format("http { sendfile on; }\n# 𝄞\n").unwrap();
    assert_eq!(edits.len(), 1);
    // The end of the text, in UTF-16: the empty line 2.
    assert_eq!(edits[0].range.end, Position::new(2, 0));
    assert_eq!(edits[0].new_text, "http {\n    sendfile on;\n}\n# 𝄞\n");
    assert_eq!(format("http {\n    sendfile on;\n}\n"), Some(Vec::new()));
    // Syntax errors: no edits and no error, the diagnostics tell.
    assert_eq!(format("http {"), None);
}

#[test]
fn diagnostics_report_syntax_errors_and_the_bom() {
    let fixture = Fixture::new("\u{feff}http { a;\n");
    let found = fixture.with_ctx(|ctx| {
        let doc = &ctx.documents[&fixture.uri];
        let found = of_file(Path::new(""), &doc.parse, Found::default(), ctx.settings);
        diagnostics::compute(ctx, &fixture.uri, &doc.text, None, found, &|_, _| None)
    });
    let summary: Vec<String> = found
        .iter()
        .map(|d| {
            format!(
                "{:?} {:?} {}:{} {}",
                d.code, d.severity, d.range.start.line, d.range.start.character, d.message
            )
        })
        .collect();
    expect_test::expect![[r#"
        [
            "Some(String(\"bom\")) Some(Error) 0:0 UTF-8 byte order mark: nginx reads it as part of the first word",
            "Some(String(\"syntax\")) Some(Error) 1:0 unexpected end of file, expecting \"}\"",
        ]
    "#]]
    .assert_debug_eq(&summary);
}

#[test]
fn related_information_becomes_locations_or_folds_into_the_message() {
    use nginx_conf_lang::code::Code;
    use nginx_conf_lang::config::check::{Finding, Related};

    let text = "gzip on;\ngzip off;\n";
    let here = Path::new("/etc/nginx/test.conf");
    let findings = [Finding {
        file:    here.to_path_buf(),
        range:   9..13,
        code:    Code::Duplicate,
        message: "\"gzip\" directive is duplicate".to_owned(),
        related: vec![
            Related {
                file:    here.to_path_buf(),
                range:   0..4,
                message: "the first \"gzip\"".to_owned(),
                inline:  Some("the first is at test.conf:1".to_owned()),
            },
            Related {
                file:    "/etc/nginx/nginx.conf".into(),
                range:   0..7,
                message: "included here".to_owned(),
                inline:  None,
            },
        ],
        fixes:   Vec::new(),
    }];
    let run = |fixture: &Fixture| {
        fixture.with_ctx(|ctx| {
            let doc = &ctx.documents[&fixture.uri];
            let found = Found {
                problems: &[],
                findings: &findings,
            };
            let found = of_file(here, &doc.parse, found, ctx.settings);
            diagnostics::compute(ctx, &fixture.uri, &doc.text, Some(here), found, &|_, _| None)
        })
    };
    // The same file's place by the document's URI; another file's only if the editor knows it.
    let shown = run(&Fixture::new(text));
    let related = shown[0].related_information.as_ref().unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(related[0].location.uri, Fixture::new(text).uri);
    assert_eq!(related[0].location.range.start, Position::new(0, 0));
    assert_eq!(shown[0].message, "\"gzip\" directive is duplicate");

    let mut plain = Fixture::new(text);
    plain.related = false;
    let shown = run(&plain);
    assert_eq!(shown[0].related_information, None);
    assert_eq!(
        shown[0].message,
        "\"gzip\" directive is duplicate (the first is at test.conf:1)"
    );
}

#[test]
fn symbols_outline_the_blocks() {
    let fixture = Fixture::new(
        "http {\n  upstream app { server 127.0.0.1; }\n  server {\n    listen 443 ssl;\n    \
         server_name example.com www.example.com;\n    location ~ ^/api { }\n  }\n}\n",
    );
    let params = DocumentSymbolParams {
        text_document:             fixture.document(),
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params:     PartialResultParams::default(),
    };
    let Some(DocumentSymbolResponse::Nested(found)) =
        fixture.with_ctx(|ctx| symbols::symbols(ctx, &params).unwrap())
    else {
        unreachable!("nested symbols");
    };
    fn outline(symbols: &[lsp_types::DocumentSymbol], depth: usize, out: &mut Vec<String>) {
        for symbol in symbols {
            assert!(
                symbol.range.start <= symbol.selection_range.start
                    && symbol.selection_range.end <= symbol.range.end
            );
            out.push(format!(
                "{}{} {:?} {}",
                "  ".repeat(depth),
                symbol.name,
                symbol.kind,
                symbol.detail.clone().unwrap_or_default()
            ));
            outline(symbol.children.as_deref().unwrap_or_default(), depth + 1, out);
        }
    }
    let mut lines = Vec::new();
    outline(&found, 0, &mut lines);
    expect_test::expect![[r#"
        [
            "http Namespace ",
            "  upstream app Struct ",
            "  server example.com www.example.com Class 443",
            "    location ~ ^/api Method ",
        ]
    "#]]
    .assert_debug_eq(&lines);
}

#[test]
fn folding_covers_blocks_raw_bodies_and_comment_runs() {
    let fixture = Fixture::new(
        "# a\n# b\nhttp {\n  server {\n    content_by_lua_block {\n      x()\n    }\n  }\n  \
         # lone\n  sendfile on; # trailing\n  # c\n}\n",
    );
    let params = FoldingRangeParams {
        text_document:             fixture.document(),
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params:     PartialResultParams::default(),
    };
    let found = fixture
        .with_ctx(|ctx| folding::ranges(ctx, &params).unwrap())
        .unwrap();
    let summary: Vec<(u32, u32, bool)> = found
        .iter()
        .map(|r| (r.start_line, r.end_line, r.kind.is_some()))
        .collect();
    assert_eq!(summary, [(0, 1, true), (2, 10, false), (3, 6, false), (4, 5, false)]);
}

#[test]
fn a_panic_becomes_an_error() {
    #[expect(clippy::panic, reason = "the panic under test")]
    let result: Result<(), String> = guard("test", || panic!("boom"));
    assert_eq!(result, Err("test failed: boom".to_owned()));
}

#[test]
fn code_actions_offer_the_fixes_of_the_diagnostics_in_range() {
    use lsp_types::{
        CodeActionContext, CodeActionKind, CodeActionOrCommand, CodeActionParams, Range,
    };

    use super::code_action;

    let fixture = Fixture::new("http {\n  gzipp on;\n  gzip on;\n  gzip off;\n}\n");
    let params = |range: Range, only: Option<Vec<CodeActionKind>>| {
        CodeActionParams {
            text_document: fixture.document(),
            range,
            context: CodeActionContext {
                diagnostics: Vec::new(),
                only,
                trigger_kind: None,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        }
    };
    let titles = |range: Range, only| {
        fixture.with_ctx(|ctx| {
            code_action::actions(ctx, &params(range, only))
                .unwrap()
                .unwrap_or_default()
                .into_iter()
                .map(|action| {
                    let CodeActionOrCommand::CodeAction(action) = action else {
                        return "a command".to_owned();
                    };
                    let edit = action.edit.unwrap().changes.unwrap()[&fixture.uri][0].clone();
                    let code = action.diagnostics.unwrap()[0].code.clone();
                    format!(
                        "{} {:?} {}:{} {:?} {:?}",
                        action.title,
                        edit.new_text,
                        edit.range.start.line,
                        edit.range.start.character,
                        code,
                        action.is_preferred
                    )
                })
                .collect::<Vec<_>>()
        })
    };
    // The cursor on the misspelt name: its fix alone.
    let cursor = Range::new(Position::new(1, 3), Position::new(1, 3));
    expect_test::expect![[r#"
        [
            "Change to \"gzip\" \"gzip\" 1:2 Some(String(\"unknown-directive\")) Some(true)",
        ]
    "#]]
    .assert_debug_eq(&titles(cursor, None));
    let all = Range::new(Position::new(0, 0), Position::new(5, 0));
    assert_eq!(titles(all, None).len(), 2);
    assert_eq!(titles(all, Some(vec![CodeActionKind::QUICKFIX])).len(), 2);
    assert!(titles(all, Some(vec![CodeActionKind::REFACTOR])).is_empty());
}

#[test]
fn signature_help_highlights_the_parameter_of_the_cursors_argument() {
    use lsp_types::{ParameterLabel, SignatureHelpParams};

    use super::signature;

    let help = |text: &str| {
        let fixture = Fixture::new(text);
        let params = SignatureHelpParams {
            context:                       None,
            text_document_position_params: fixture.position(),
            work_done_progress_params:     WorkDoneProgressParams::default(),
        };
        fixture.with_ctx(|ctx| {
            let help = signature::signature_help(ctx, &params).unwrap()?;
            let active = help.active_signature.unwrap_or_default();
            let shown = help
                .signatures
                .iter()
                .enumerate()
                .map(|(number, s)| {
                    let label = &s.label;
                    let highlighted = s
                        .active_parameter
                        .and_then(|a| s.parameters.as_ref()?.get(usize::try_from(a).ok()?))
                        .map_or_default(|p| {
                            let ParameterLabel::LabelOffsets([start, end]) = p.label else {
                                return String::new();
                            };
                            label
                                .get(usize::try_from(start).unwrap()..usize::try_from(end).unwrap())
                                .unwrap_or_default()
                                .to_owned()
                        });
                    let mark = if number == usize::try_from(active).unwrap() {
                        ">"
                    } else {
                        " "
                    };
                    format!("{mark} {label} [{highlighted}]")
                })
                .collect::<Vec<_>>();
            Some(shown)
        })
    };
    expect_test::expect![[r#"
        Some(
            [
                "> gzip_types mime-type ...; [mime-type ...]",
            ],
        )
    "#]]
    .assert_debug_eq(&help("http {\n  gzip_types text/css $0\n}\n"));
    // Several syntax lines: the first that takes the arguments so far is the active one.
    expect_test::expect![[r#"
        Some(
            [
                "> return code [text]; [[text]]",
                "  return code URL; [URL]",
                "  return URL; []",
            ],
        )
    "#]]
    .assert_debug_eq(&help("server {\n  return 200 $0;\n}\n"));
    assert_eq!(help("http {\n  gzip$0 on;\n}\n"), None);
    assert_eq!(help("http {\n  gzip on; $0\n}\n"), None);
}
