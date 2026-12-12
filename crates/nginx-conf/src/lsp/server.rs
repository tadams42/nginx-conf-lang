//! The main loop: messages in, responses and notifications out, one at a time on this thread.

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response, ResponseError};
use lsp_types::notification::{
    Cancel, DidChangeConfiguration, DidChangeTextDocument, DidCloseTextDocument,
    DidOpenTextDocument, Exit, Notification as _, PublishDiagnostics,
};
use lsp_types::request::{
    Completion, DocumentSymbolRequest, FoldingRangeRequest, Formatting, HoverRequest,
    RegisterCapability, Request as _, SemanticTokensFullRequest, Shutdown, WorkspaceConfiguration,
};
use lsp_types::{
    ConfigurationItem, ConfigurationParams, Diagnostic, NumberOrString, PublishDiagnosticsParams,
    Registration, RegistrationParams, Uri,
};
use nginx_conf_lang::db::{Database, database};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::text::Encoding;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::document::Document;
use super::{
    Client, completion, diagnostics, folding, formatting, hover, semantic_tokens, symbols,
};

/// How long diagnostics wait for edits to settle (`architecture.md`, "Threading").
const DEBOUNCE: Duration = Duration::from_millis(150);

/// The settings section pulled with `workspace/configuration` (A36).
const SECTION: &str = "nginx-conf-lang";

/// What a feature handler sees: the state, read-only.
pub struct Ctx<'a> {
    pub encoding:  Encoding,
    pub client:    Client,
    pub settings:  &'a Settings,
    pub db:        &'static Database,
    pub documents: &'a HashMap<Uri, Document>,
}

impl Ctx<'_> {
    /// The open document `uri`.
    pub fn document(&self, uri: &Uri) -> Result<&Document, ResponseError> {
        self.documents.get(uri).ok_or_else(|| {
            error(
                ErrorCode::InvalidParams,
                format!("not an open document: {}", uri.as_str()),
            )
        })
    }
}

/// The settings in a JSON value, or `None` (logged) if it doesn't hold valid ones.
pub fn read_settings(value: serde_json::Value) -> Option<Settings> {
    if value.is_null() {
        return Some(Settings::default());
    }
    serde_json::from_value(value)
        .inspect_err(|error| tracing::warn!("invalid settings, ignored: {error}"))
        .ok()
}

/// Runs `f`, turning a panic into an error message, so a bug costs one request, not the session.
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned());
        tracing::error!("{what} panicked: {message}");
        format!("{what} failed: {message}")
    })
}

/// A response for request `id` with `result`.
fn response(id: RequestId, result: Result<serde_json::Value, ResponseError>) -> Response {
    Response {
        id,
        response_result: result,
    }
}

/// An error response's error.
pub fn error(code: ErrorCode, message: impl Into<String>) -> ResponseError {
    #[expect(clippy::as_conversions, reason = "the protocol's number of the code")]
    ResponseError {
        code:    code as i32,
        message: message.into(),
        data:    None,
    }
}

pub struct Server {
    sender:          Sender<Message>,
    encoding:        Encoding,
    client:          Client,
    /// From `initializationOptions`.
    init_settings:   Settings,
    /// From `workspace/configuration` or `workspace/didChangeConfiguration`.
    editor_settings: Settings,
    /// The two merged, the editor's winning.
    settings:        Settings,
    documents:       HashMap<Uri, Document>,
    /// The diagnostics last published for each document.
    published:       HashMap<Uri, Vec<Diagnostic>>,
    /// Documents whose diagnostics are due, and when: each document has its own time, so edits
    /// to one don't hold back another's.
    due:             HashMap<Uri, Instant>,
    /// Messages received and not yet handled.
    queue:           VecDeque<Message>,
    next_id:         i32,
    /// The `workspace/configuration` request waiting for its answer.
    config_request:  Option<RequestId>,
    shut_down:       bool,
}

impl Server {
    pub fn new(
        sender: Sender<Message>, encoding: Encoding, client: Client, settings: Settings,
    ) -> Self {
        Self {
            sender,
            encoding,
            client,
            init_settings: settings.clone(),
            editor_settings: Settings::default(),
            settings,
            documents: HashMap::new(),
            published: HashMap::new(),
            due: HashMap::new(),
            queue: VecDeque::new(),
            next_id: 0,
            config_request: None,
            shut_down: false,
        }
    }

    /// Handles messages until `exit`: success after `shutdown`, failure without it, as the
    /// protocol asks.
    pub fn run(&mut self, receiver: &Receiver<Message>) -> ExitCode {
        // `Connection::initialize_finish` has taken the `initialized` notification already.
        self.on_initialized();
        loop {
            if self.queue.is_empty() {
                let received = match self.deadline() {
                    Some(deadline) => receiver.recv_deadline(deadline),
                    None => {
                        receiver
                            .recv()
                            .map_err(|_closed| RecvTimeoutError::Disconnected)
                    }
                };
                match received {
                    Ok(message) => self.enqueue(message),
                    Err(RecvTimeoutError::Timeout) => {
                        self.publish_diagnostics();
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        tracing::error!("the editor closed the connection without `exit`");
                        return ExitCode::FAILURE;
                    }
                }
            }
            // Take everything waiting, so a `$/cancelRequest` can reach the request it cancels.
            while let Ok(message) = receiver.try_recv() {
                self.enqueue(message);
            }
            let Some(message) = self.queue.pop_front() else {
                continue;
            };
            match message {
                Message::Request(request) => self.on_request(request),
                Message::Notification(notification) if notification.method == Exit::METHOD => {
                    return if self.shut_down {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    };
                }
                Message::Notification(notification) => self.on_notification(notification),
                Message::Response(response) => self.on_response(response),
            }
            if self
                .deadline()
                .is_some_and(|deadline| deadline <= Instant::now())
            {
                self.publish_diagnostics();
            }
        }
    }

    /// Queues `message`, or for `$/cancelRequest` answers the request it names if it hasn't
    /// started. A started request has already been answered, since requests run to the end.
    fn enqueue(&mut self, message: Message) {
        let Message::Notification(notification) = &message else {
            self.queue.push_back(message);
            return;
        };
        if notification.method != Cancel::METHOD {
            self.queue.push_back(message);
            return;
        }
        let Some(params) = parse::<lsp_types::CancelParams>(notification.params.clone()) else {
            return;
        };
        let id = match params.id {
            NumberOrString::Number(number) => RequestId::from(number),
            NumberOrString::String(string) => RequestId::from(string),
        };
        let waiting = self
            .queue
            .iter()
            .position(|m| matches!(m, Message::Request(request) if request.id == id));
        if let Some(index) = waiting {
            self.queue.remove(index);
            let cancelled = error(ErrorCode::RequestCanceled, "cancelled");
            self.send(response(id, Err(cancelled)));
        }
    }

    fn send(&self, message: impl Into<Message>) {
        if self.sender.send(message.into()).is_err() {
            tracing::error!("the connection to the editor is closed");
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            encoding:  self.encoding,
            client:    self.client,
            settings:  &self.settings,
            db:        database(),
            documents: &self.documents,
        }
    }

    fn on_request(&mut self, request: Request) {
        let id = request.id.clone();
        if self.shut_down {
            let refused = error(ErrorCode::InvalidRequest, "the server is shutting down");
            self.send(response(id, Err(refused)));
            return;
        }
        if request.method == Shutdown::METHOD {
            self.shut_down = true;
            self.send(response(id, Ok(serde_json::Value::Null)));
            return;
        }
        let method = request.method.clone();
        let result = guard(&method, || self.handle_request(request))
            .unwrap_or_else(|message| Err(error(ErrorCode::InternalError, message)));
        self.send(response(id, result));
    }

    fn handle_request(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        let ctx = self.ctx();
        match request.method.as_str() {
            Formatting::METHOD => answer(request, |p| formatting::format(&ctx, &p)),
            DocumentSymbolRequest::METHOD => answer(request, |p| symbols::symbols(&ctx, &p)),
            FoldingRangeRequest::METHOD => answer(request, |p| folding::ranges(&ctx, &p)),
            SemanticTokensFullRequest::METHOD => {
                answer(request, |p| semantic_tokens::full(&ctx, &p))
            }
            Completion::METHOD => answer(request, |p| completion::complete(&ctx, &p)),
            HoverRequest::METHOD => answer(request, |p| hover::hover(&ctx, &p)),
            method => Err(error(ErrorCode::MethodNotFound, format!("unknown method {method}"))),
        }
    }

    fn on_notification(&mut self, notification: Notification) {
        let method = notification.method.clone();
        if guard(&method, || self.handle_notification(notification)).is_err() {
            // Logged by `guard`. The state is whatever the handler left, which is consistent:
            // documents are replaced, never changed in place.
        }
    }

    fn handle_notification(&mut self, notification: Notification) {
        let Notification { method, params } = notification;
        match method.as_str() {
            DidOpenTextDocument::METHOD => {
                let Some(p) = parse::<lsp_types::DidOpenTextDocumentParams>(params) else {
                    return;
                };
                let document = Document::new(p.text_document.version, p.text_document.text);
                self.documents.insert(p.text_document.uri.clone(), document);
                self.schedule(p.text_document.uri, Duration::ZERO);
            }
            DidChangeTextDocument::METHOD => {
                let Some(p) = parse::<lsp_types::DidChangeTextDocumentParams>(params) else {
                    return;
                };
                let uri = p.text_document.uri;
                let Some(document) = self.documents.get(&uri) else {
                    tracing::warn!("change to a document that isn't open: {}", uri.as_str());
                    return;
                };
                let changed =
                    document.changed(p.text_document.version, p.content_changes, self.encoding);
                self.documents.insert(uri.clone(), changed);
                self.schedule(uri, DEBOUNCE);
            }
            DidCloseTextDocument::METHOD => {
                let Some(p) = parse::<lsp_types::DidCloseTextDocumentParams>(params) else {
                    return;
                };
                let uri = p.text_document.uri;
                self.documents.remove(&uri);
                self.due.remove(&uri);
                if self.published.remove(&uri).is_some() {
                    self.send_diagnostics(uri, Vec::new(), None);
                }
            }
            DidChangeConfiguration::METHOD => {
                if self.client.configuration {
                    self.request_configuration();
                } else if let Some(p) = parse::<lsp_types::DidChangeConfigurationParams>(params) {
                    let mut value = p.settings;
                    if let Some(section) = value.get_mut(SECTION) {
                        value = section.take();
                    }
                    if let Some(settings) = read_settings(value) {
                        self.editor_settings = settings;
                        self.apply_settings();
                    }
                }
            }
            _ => tracing::debug!("ignored notification {method}"),
        }
    }

    fn on_initialized(&mut self) {
        if self.client.register_configuration {
            let registration = Registration {
                id:               DidChangeConfiguration::METHOD.to_owned(),
                method:           DidChangeConfiguration::METHOD.to_owned(),
                register_options: None,
            };
            self.request::<RegisterCapability>(&RegistrationParams {
                registrations: vec![registration],
            });
        }
        if self.client.configuration {
            self.request_configuration();
        }
    }

    /// Sends a request to the editor and returns its id.
    fn request<R: lsp_types::request::Request>(&mut self, params: &R::Params) -> RequestId
    where
        R::Params: Serialize,
    {
        self.next_id += 1_i32;
        let id = RequestId::from(format!("nginx-conf/{}", self.next_id));
        self.send(Request::new(id.clone(), R::METHOD.to_owned(), params));
        id
    }

    fn request_configuration(&mut self) {
        let id = self.request::<WorkspaceConfiguration>(&ConfigurationParams {
            items: vec![ConfigurationItem {
                scope_uri: None,
                section:   Some(SECTION.to_owned()),
            }],
        });
        self.config_request = Some(id);
    }

    fn on_response(&mut self, response: Response) {
        if self.config_request.as_ref() != Some(&response.id) {
            if let Err(error) = response.response_result {
                tracing::warn!("request {} failed: {}", response.id, error.message);
            }
            return;
        }
        self.config_request = None;
        let result = match response.response_result {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!("workspace/configuration failed: {}", error.message);
                return;
            }
        };
        let value = match result {
            serde_json::Value::Array(mut items) if !items.is_empty() => items.swap_remove(0),
            other => other,
        };
        if let Some(settings) = read_settings(value) {
            self.editor_settings = settings;
            self.apply_settings();
        }
    }

    fn apply_settings(&mut self) {
        self.settings = self
            .init_settings
            .clone()
            .merge(self.editor_settings.clone());
        tracing::info!("settings: {:?}", self.settings);
        let open: Vec<Uri> = self.documents.keys().cloned().collect();
        for uri in open {
            self.schedule(uri, Duration::ZERO);
        }
    }

    /// Marks `uri`'s diagnostics as due: at once for [`Duration::ZERO`] (a document opened,
    /// settings changed), otherwise `delay` after the document's last edit, so typing postpones
    /// them until the edits settle. Other documents keep their times.
    fn schedule(&mut self, uri: Uri, delay: Duration) {
        let at = Instant::now() + delay;
        let due = self.due.entry(uri).or_insert(at);
        *due = if delay.is_zero() { (*due).min(at) } else { at };
    }

    /// When the next document's diagnostics are due.
    fn deadline(&self) -> Option<Instant> { self.due.values().min().copied() }

    /// Publishes the diagnostics of the documents that are due.
    fn publish_diagnostics(&mut self) {
        let now = Instant::now();
        let mut ready = Vec::new();
        self.due.retain(|uri, at| {
            let is_due = *at <= now;
            if is_due {
                ready.push(uri.clone());
            }
            !is_due
        });
        for uri in ready {
            let Some(document) = self.documents.get(&uri) else {
                continue;
            };
            let ctx = self.ctx();
            let Ok(found) = guard("diagnostics", || diagnostics::compute(&ctx, &uri, document))
            else {
                continue;
            };
            if self.published.get(&uri) == Some(&found) {
                continue;
            }
            let version = document.version;
            self.published.insert(uri.clone(), found.clone());
            self.send_diagnostics(uri, found, Some(version));
        }
    }

    fn send_diagnostics(&self, uri: Uri, diagnostics: Vec<Diagnostic>, version: Option<i32>) {
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics,
            version,
        };
        self.send(Notification::new(PublishDiagnostics::METHOD.to_owned(), params));
    }
}

/// `params` as `P`, or `None` (logged).
fn parse<P: DeserializeOwned>(params: serde_json::Value) -> Option<P> {
    serde_json::from_value(params)
        .inspect_err(|error| tracing::warn!("invalid parameters: {error}"))
        .ok()
}

/// Runs a request handler on the request's parameters and serialises its result.
fn answer<P: DeserializeOwned, R: Serialize>(
    request: Request, handler: impl FnOnce(P) -> Result<R, ResponseError>,
) -> Result<serde_json::Value, ResponseError> {
    let params = serde_json::from_value(request.params)
        .map_err(|e| error(ErrorCode::InvalidParams, e.to_string()))?;
    let result = handler(params)?;
    serde_json::to_value(result).map_err(|e| error(ErrorCode::InternalError, e.to_string()))
}
