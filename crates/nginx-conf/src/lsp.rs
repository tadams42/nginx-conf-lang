//! `nginx-conf lsp`: the language server (`language-server.md`), over stdio on `lsp-server`.
//!
//! The protocol plumbing is here and in [`server`]: the handshake, the main loop, text sync and
//! settings. Each feature is a module that turns the library's results into `lsp-types` values
//! (D3). Everything runs on the main thread (`architecture.md`, "Threading").

mod code_action;
mod completion;
mod diagnostics;
mod document;
mod folding;
mod formatting;
mod hover;
mod links;
mod navigation;
mod project;
mod semantic_tokens;
mod server;
mod signature;
mod symbols;
#[cfg(test)]
mod tests;
mod uri;
mod workspace;

use std::fs::File;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Mutex;

use lsp_server::Connection;
use lsp_types::{
    ClientCapabilities, CompletionOptions, HoverProviderCapability, InitializeParams,
    InitializeResult, OneOf, PositionEncodingKind, SemanticTokensFullOptions,
    SemanticTokensOptions, SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions, Uri,
    WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::text::Encoding;
use tracing_subscriber::EnvFilter;

/// The environment variable with the log filter (`tracing` env-filter syntax).
const LOG_ENV: &str = "NGINX_CONF_LOG";

/// What the editor said it supports, reduced to what the features ask.
#[derive(Debug, Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent client capabilities"
)]
pub struct Client {
    /// `workspace/configuration` requests.
    pub configuration:          bool,
    /// Registering for `workspace/didChangeConfiguration` at run time.
    pub register_configuration: bool,
    /// Snippets in completion items.
    pub snippets:               bool,
    /// `relatedInformation` in diagnostics.
    pub related_information:    bool,
    /// `labelDetails` in completion items.
    pub label_details:          bool,
    /// Registering for `workspace/didChangeWatchedFiles` at run time.
    pub watch_files:            bool,
    /// Relative patterns in file watchers, which can watch outside the workspace folders.
    pub relative_patterns:      bool,
}

impl Client {
    fn new(caps: &ClientCapabilities) -> Self {
        let workspace = caps.workspace.as_ref();
        let text = caps.text_document.as_ref();
        let watched = workspace.and_then(|w| w.did_change_watched_files.as_ref());
        let completion_item = text
            .and_then(|t| t.completion.as_ref())
            .and_then(|c| c.completion_item.as_ref());
        Self {
            configuration:          workspace.and_then(|w| w.configuration) == Some(true),
            register_configuration: workspace
                .and_then(|w| w.did_change_configuration.as_ref())
                .and_then(|d| d.dynamic_registration)
                == Some(true),
            snippets:               completion_item.and_then(|c| c.snippet_support) == Some(true),
            related_information:    text
                .and_then(|t| t.publish_diagnostics.as_ref())
                .and_then(|p| p.related_information)
                == Some(true),
            label_details:          completion_item.and_then(|c| c.label_details_support)
                == Some(true),
            watch_files:            watched.and_then(|w| w.dynamic_registration) == Some(true),
            relative_patterns:      watched.and_then(|w| w.relative_pattern_support) == Some(true),
        }
    }
}

/// UTF-8 when the editor offers it, otherwise the protocol's default, UTF-16.
/// Adds each of `items` that `into` doesn't hold yet, in order.
fn extend_unique<T: PartialEq>(into: &mut Vec<T>, items: impl IntoIterator<Item = T>) {
    for item in items {
        if !into.contains(&item) {
            into.push(item);
        }
    }
}

fn negotiate_encoding(caps: &ClientCapabilities) -> Encoding {
    let offered = caps
        .general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref());
    if offered.is_some_and(|o| o.contains(&PositionEncodingKind::UTF8)) {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    }
}

fn capabilities(encoding: Encoding) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(match encoding {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
            open_close: Some(true),
            change: Some(TextDocumentSyncKind::INCREMENTAL),
            ..TextDocumentSyncOptions::default()
        })),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(lsp_types::FoldingRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: semantic_tokens::legend(),
                full: Some(SemanticTokensFullOptions::Bool(true)),
                ..SemanticTokensOptions::default()
            },
        )),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(["$", "@", "/", "="].map(str::to_owned).to_vec()),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        document_link_provider: Some(lsp_types::DocumentLinkOptions {
            resolve_provider:           Some(false),
            work_done_progress_options: lsp_types::WorkDoneProgressOptions::default(),
        }),
        signature_help_provider: Some(lsp_types::SignatureHelpOptions {
            trigger_characters:         Some(vec![" ".to_owned()]),
            retrigger_characters:       None,
            work_done_progress_options: lsp_types::WorkDoneProgressOptions::default(),
        }),
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Options(
            lsp_types::CodeActionOptions {
                code_action_kinds: Some(vec![lsp_types::CodeActionKind::QUICKFIX]),
                ..lsp_types::CodeActionOptions::default()
            },
        )),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(lsp_types::RenameOptions {
            prepare_provider:           Some(true),
            work_done_progress_options: lsp_types::WorkDoneProgressOptions::default(),
        })),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported:            Some(true),
                change_notifications: Some(OneOf::Left(true)),
            }),
            file_operations:   None,
        }),
        // The custom notifications and requests, so a client can check for them (A16).
        experimental: Some(serde_json::json!({
            project::STATUS: true,
            server::RELOAD_WORKSPACE: true,
        })),
        ..ServerCapabilities::default()
    }
}

/// Logs to `log_file`, or to stderr, which editors show in an output channel. Never to stdout,
/// which carries the protocol.
fn init_logging(log_file: Option<&Path>) -> Result<(), String> {
    let filter = EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_unset| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false);
    let result = match log_file {
        Some(path) => {
            let file = File::create(path)
                .map_err(|error| format!("can't create {}: {error}", path.display()))?;
            builder.with_writer(Mutex::new(file)).try_init()
        }
        None => builder.with_writer(std::io::stderr).try_init(),
    };
    result.map_err(|error| error.to_string())
}

/// The workspace folders, or the root of an editor that only knows one.
fn workspace_folders(params: &InitializeParams) -> Vec<Uri> {
    if let Some(folders) = &params.workspace_folders {
        return folders.iter().map(|f| f.uri.clone()).collect();
    }
    #[expect(
        deprecated,
        reason = "the fallback for editors without workspace folders"
    )]
    params.root_uri.iter().cloned().collect()
}

/// Runs the server until the editor ends the session.
pub fn run(log_file: Option<&Path>) -> ExitCode {
    if let Err(error) = init_logging(log_file) {
        eprintln!("nginx-conf lsp: {error}");
        return ExitCode::from(crate::EXIT_USAGE);
    }
    let (connection, io_threads) = Connection::stdio();
    let code = match serve(&connection) {
        Ok(code) => code,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    };
    // Dropping the connection closes the writer's channel, so its thread can finish.
    drop(connection);
    if let Err(error) = io_threads.join() {
        tracing::error!("stdio: {error}");
    }
    code
}

fn serve(connection: &Connection) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params).unwrap_or_else(|error| {
        tracing::warn!("unreadable initialize parameters, assuming defaults: {error}");
        InitializeParams::default()
    });
    let encoding = negotiate_encoding(&params.capabilities);
    let client = Client::new(&params.capabilities);
    let result = InitializeResult {
        capabilities: capabilities(encoding),
        server_info:  Some(ServerInfo {
            name:    "nginx-conf".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    connection.initialize_finish(id, serde_json::to_value(result)?)?;
    let folders = workspace_folders(&params);
    let settings = params
        .initialization_options
        .map_or_else(Settings::default, |options| {
            server::read_settings(&options).unwrap_or_default()
        });
    tracing::info!("initialized: {encoding:?} positions, {client:?}, folders {folders:?}");
    let mut server =
        server::Server::new(connection.sender.clone(), encoding, client, settings, &folders);
    Ok(server.run(&connection.receiver))
}
