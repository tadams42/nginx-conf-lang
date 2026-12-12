//! Fixtures for the feature handlers, and tests of the ones that need no more than a document.

use std::collections::HashMap;
use std::path::Path;

use lsp_types::{
    CompletionParams, DocumentFormattingParams, DocumentSymbolParams, DocumentSymbolResponse,
    FoldingRangeParams, FormattingOptions, HoverParams, PartialResultParams, Position,
    TextDocumentIdentifier, TextDocumentPositionParams, Uri, WorkDoneProgressParams,
};
use nginx_conf_lang::db::database;
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::text::Encoding;
use nginx_conf_lang::workspace::Workspace;

use super::document::{Document, Positions};
use super::server::{Ctx, guard};
use super::{Client, diagnostics, folding, formatting, symbols};

/// One open document, from a text with an optional `$0` cursor marker.
pub struct Fixture {
    pub uri:      Uri,
    pub text:     String,
    pub cursor:   usize,
    pub settings: Settings,
    documents:    HashMap<Uri, Document>,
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
            documents,
        }
    }

    /// Runs `f` with a context in which the client supports everything, positions in UTF-16.
    pub fn with_ctx<T>(&self, f: impl FnOnce(&Ctx<'_>) -> T) -> T {
        let ctx = Ctx {
            encoding:  Encoding::Utf16,
            client:    Client {
                configuration:          true,
                register_configuration: true,
                snippets:               true,
                related_information:    true,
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
    assert_eq!(edits[0].new_text, "http {\n  sendfile on;\n}\n# 𝄞\n");
    assert_eq!(format("http {\n  sendfile on;\n}\n"), Some(Vec::new()));
    // Syntax errors: no edits and no error, the diagnostics tell.
    assert_eq!(format("http {"), None);
}

const NO_INPUTS: diagnostics::Inputs<'static> = diagnostics::Inputs {
    problems: &[],
    findings: &[],
    locate:   &|_, _| None,
};

#[test]
fn diagnostics_report_syntax_errors_and_the_bom() {
    let fixture = Fixture::new("\u{feff}http { a;\n");
    let found = fixture.with_ctx(|ctx| {
        let doc = &ctx.documents[&fixture.uri];
        diagnostics::compute(ctx, &fixture.uri, &doc.text, &doc.parse, &NO_INPUTS)
    });
    let summary: Vec<String> = found
        .iter()
        .map(|d| {
            format!(
                "{:?} {}:{} {}",
                d.code, d.range.start.line, d.range.start.character, d.message
            )
        })
        .collect();
    expect_test::expect![[r#"
        [
            "Some(String(\"bom\")) 0:0 UTF-8 byte order mark: nginx reads it as part of the first word",
            "Some(String(\"syntax\")) 1:0 unexpected end of file, expecting \"}\"",
        ]
    "#]]
    .assert_debug_eq(&summary);

    let mut quiet = Fixture::new("\u{feff}http { a;\n");
    quiet.settings =
        serde_json::from_value(serde_json::json!({ "diagnostics": { "disabled": ["bom"] } }))
            .unwrap();
    let found = quiet.with_ctx(|ctx| {
        let doc = &ctx.documents[&quiet.uri];
        diagnostics::compute(ctx, &quiet.uri, &doc.text, &doc.parse, &NO_INPUTS)
    });
    assert_eq!(found.len(), 1);
}

#[test]
fn suppression_comments_then_settings() {
    use nginx_conf_lang::analysis::check::Finding;
    use nginx_conf_lang::settings::Severity;

    let text = "# nginx-conf: allow(arity, if-in-location)\ngzip a b;\n\
                # nginx-conf: allow(duplicate)\ngzip c d;\n";
    let mut fixture = Fixture::new(text);
    fixture.settings = serde_json::from_value(
        serde_json::json!({ "diagnostics": { "severity": { "arity": "warning" } } }),
    )
    .unwrap();
    let finding = |needle: &str| {
        let start = text.find(needle).unwrap();
        Finding {
            file:     std::path::PathBuf::from("/a.conf"),
            range:    start..start + 4,
            code:     "arity",
            severity: Severity::Error,
            message:  "arity".to_owned(),
            related:  Vec::new(),
        }
    };
    // The first allow is before the first directive: it covers the whole file.
    let findings = [finding("gzip a"), finding("gzip c")];
    let found = fixture.with_ctx(|ctx| {
        let doc = &ctx.documents[&fixture.uri];
        let inputs = diagnostics::Inputs {
            problems: &[],
            findings: &findings,
            locate:   &|_, _| None,
        };
        diagnostics::compute(ctx, &fixture.uri, &doc.text, &doc.parse, &inputs)
    });
    let summary: Vec<String> = found
        .iter()
        .map(|d| format!("{:?} {:?} {}: {}", d.code, d.severity, d.range.start.line, d.message))
        .collect();
    // `if-in-location` is a lint of a later milestone: never called unused.
    expect_test::expect![[r#"
        [
            "Some(String(\"unused-suppression\")) Some(Hint) 2: `allow(duplicate)` suppresses nothing here",
        ]
    "#]]
    .assert_debug_eq(&summary);
    // Unsuppressed, the setting's severity.
    let mut plain = Fixture::new("gzip a b;\n");
    plain.settings = fixture.settings.clone();
    let findings = [Finding {
        range: 0..4,
        ..finding("gzip a")
    }];
    let found = plain.with_ctx(|ctx| {
        let doc = &ctx.documents[&plain.uri];
        let inputs = diagnostics::Inputs {
            problems: &[],
            findings: &findings,
            locate:   &|_, _| None,
        };
        diagnostics::compute(ctx, &plain.uri, &doc.text, &doc.parse, &inputs)
    });
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].severity, Some(lsp_types::DiagnosticSeverity::WARNING));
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
