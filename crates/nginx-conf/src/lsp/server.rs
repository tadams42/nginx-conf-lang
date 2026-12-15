//! The main loop: messages in, responses and notifications out, one at a time on this thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response, ResponseError};
use lsp_types::notification::{
    Cancel, DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles,
    DidChangeWorkspaceFolders, DidCloseTextDocument, DidOpenTextDocument, Exit, Notification as _,
    PublishDiagnostics,
};
use lsp_types::request::{
    CodeActionRequest, Completion, DocumentLinkRequest, DocumentSymbolRequest, FoldingRangeRequest,
    Formatting, GotoDefinition, HoverRequest, PrepareRenameRequest, References, RegisterCapability,
    Rename, Request as _, SemanticTokensFullRequest, Shutdown, SignatureHelpRequest,
    WorkspaceConfiguration, WorkspaceSymbolRequest,
};
use lsp_types::{
    ConfigurationItem, ConfigurationParams, Diagnostic, DidChangeWatchedFilesRegistrationOptions,
    FileChangeType, FileSystemWatcher, GlobPattern, NumberOrString, OneOf,
    PublishDiagnosticsParams, Registration, RegistrationParams, RelativePattern, Uri,
};
use nginx_conf_lang::analysis::context::Place;
use nginx_conf_lang::config::check::Finding;
use nginx_conf_lang::db::{ContextSet, Database, database};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::settings::project::FILE_NAME;
use nginx_conf_lang::text::Encoding;
use nginx_conf_lang::workspace::{Problem, ScopeKind};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::document::Document;
use super::project::{Projects, STATUS, StatusParams};
use super::uri::path_to_uri;
use super::workspace::WorkspaceState;
use super::{
    Client, code_action, completion, diagnostics, folding, formatting, hover, links, navigation,
    semantic_tokens, signature, symbols,
};

/// How long diagnostics wait for edits to settle (`architecture.md`, "Threading").
const DEBOUNCE: Duration = Duration::from_millis(150);

/// The settings section pulled with `workspace/configuration` (A36).
const SECTION: &str = "nginx-conf-lang";

/// The request that rescans the roots and reads every file again.
pub const RELOAD_WORKSPACE: &str = "nginx/reloadWorkspace";

/// What a feature handler sees: the state, read-only.
pub struct Ctx<'a> {
    pub encoding:  Encoding,
    pub client:    Client,
    pub settings:  &'a Settings,
    pub db:        &'static Database,
    pub documents: &'a HashMap<Uri, Document>,
    /// What may appear at the top level of the document the request is about, from the
    /// workspace model.
    pub top:       Place,
    /// The workspace model, the roots' resolved configurations and their names.
    pub ws:        &'a WorkspaceState,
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

/// The settings in the editor's JSON value, each wrong key dropped and logged, or `None` (logged)
/// if it isn't an object at all.
pub fn read_settings(value: &serde_json::Value) -> Option<Settings> {
    match Settings::read_per_key(value) {
        Ok((settings, dropped)) => {
            for why in dropped {
                tracing::warn!("invalid setting, ignored: {why}");
            }
            Some(settings)
        }
        Err(error) => {
            tracing::warn!("invalid settings, ignored: {error}");
            None
        }
    }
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
    sender:           Sender<Message>,
    encoding:         Encoding,
    client:           Client,
    /// From `initializationOptions`.
    init_settings:    Settings,
    /// From `workspace/configuration` or `workspace/didChangeConfiguration`.
    editor_settings:  Settings,
    /// The two merged, the editor's winning: the settings of a document no project settings file
    /// covers.
    settings:         Settings,
    /// The project settings files.
    projects:         Projects,
    /// The settings in effect for each open document: its project file's, under `settings`.
    effective:        HashMap<Uri, Settings>,
    /// The `nginx/status` last sent for each open document.
    statuses:         HashMap<Uri, StatusParams>,
    /// Whether `**/` settings files are watched, for editors without relative patterns.
    glob_watched:     bool,
    documents:        HashMap<Uri, Document>,
    /// The diagnostics last published for each document.
    published:        HashMap<Uri, Vec<Diagnostic>>,
    /// The roots, their include graphs, the trees of the files they reach.
    ws:               WorkspaceState,
    /// The diagnostics last published for each file a root reaches that isn't open.
    closed_published: HashMap<Uri, Vec<Diagnostic>>,
    /// Whether every file is watched by one `**/*` watcher, for editors without relative
    /// patterns.
    all_watched:      bool,
    /// The workspace folders whose `nginx.conf` files are watched, for editors with relative
    /// patterns.
    root_watched:     HashSet<std::path::PathBuf>,
    /// Documents whose diagnostics are due, and when: each document has its own time, so edits
    /// to one don't hold back another's.
    due:              HashMap<Uri, Instant>,
    /// Messages received and not yet handled.
    queue:            VecDeque<Message>,
    next_id:          i32,
    /// The `workspace/configuration` request waiting for its answer.
    config_request:   Option<RequestId>,
    shut_down:        bool,
}

impl Server {
    pub fn new(
        sender: Sender<Message>, encoding: Encoding, client: Client, settings: Settings,
        folders: &[Uri],
    ) -> Self {
        Self {
            sender,
            encoding,
            client,
            init_settings: settings.clone(),
            editor_settings: Settings::default(),
            settings,
            projects: Projects::new(folders),
            effective: HashMap::new(),
            statuses: HashMap::new(),
            glob_watched: false,
            documents: HashMap::new(),
            published: HashMap::new(),
            ws: WorkspaceState::default(),
            closed_published: HashMap::new(),
            all_watched: false,
            root_watched: HashSet::new(),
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

    /// The context of a request about `document`, with its settings.
    fn ctx(&self, document: Option<&Uri>) -> Ctx<'_> {
        let settings = document
            .and_then(|uri| self.effective.get(uri))
            .unwrap_or(&self.settings);
        let db = database();
        let top = document
            .and_then(|uri| {
                Some(
                    self.ws
                        .context(db, uri, &self.documents.get(uri)?.parse)
                        .top,
                )
            })
            .unwrap_or(Place::Directives(ContextSet::ANY));
        Ctx {
            encoding: self.encoding,
            client: self.client,
            settings,
            db,
            documents: &self.documents,
            top,
            ws: &self.ws,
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
        if request.method == RELOAD_WORKSPACE {
            tracing::info!("reloading the workspace");
            self.ws.reload();
            // The settings files too: a full start over.
            self.projects.forget_found();
            let result = guard(RELOAD_WORKSPACE, || self.refresh_projects())
                .map(|()| serde_json::Value::Null)
                .map_err(|message| error(ErrorCode::InternalError, message));
            self.send(response(id, result));
            return;
        }
        if self.ws.dirty {
            let _ = guard("workspace", || self.ensure_workspace());
        }
        let method = request.method.clone();
        let result = guard(&method, || self.handle_request(request))
            .unwrap_or_else(|message| Err(error(ErrorCode::InternalError, message)));
        self.send(response(id, result));
    }

    fn handle_request(&self, request: Request) -> Result<serde_json::Value, ResponseError> {
        // Every request but `workspace/symbol` is about one document.
        let document = request
            .params
            .pointer("/textDocument/uri")
            .and_then(serde_json::Value::as_str)
            .and_then(|uri| uri.parse::<Uri>().ok());
        let ctx = self.ctx(document.as_ref());
        match request.method.as_str() {
            Formatting::METHOD => answer(request, |p| formatting::format(&ctx, &p)),
            DocumentSymbolRequest::METHOD => answer(request, |p| symbols::symbols(&ctx, &p)),
            FoldingRangeRequest::METHOD => answer(request, |p| folding::ranges(&ctx, &p)),
            SemanticTokensFullRequest::METHOD => {
                answer(request, |p| semantic_tokens::full(&ctx, &p))
            }
            Completion::METHOD => answer(request, |p| completion::complete(&ctx, &p)),
            HoverRequest::METHOD => answer(request, |p| hover::hover(&ctx, &p)),
            DocumentLinkRequest::METHOD => answer(request, |p| links::links(&ctx, &p)),
            SignatureHelpRequest::METHOD => {
                answer(request, |p| signature::signature_help(&ctx, &p))
            }
            CodeActionRequest::METHOD => answer(request, |p| code_action::actions(&ctx, &p)),
            GotoDefinition::METHOD => answer(request, |p| navigation::definition(&ctx, &p)),
            References::METHOD => answer(request, |p| navigation::references(&ctx, &p)),
            PrepareRenameRequest::METHOD => {
                answer(request, |p| navigation::prepare_rename(&ctx, &p))
            }
            Rename::METHOD => answer(request, |p| navigation::rename(&ctx, &p)),
            WorkspaceSymbolRequest::METHOD => {
                answer(request, |p| navigation::workspace_symbols(&ctx, &p))
            }
            method => Err(error(ErrorCode::MethodNotFound, format!("unknown method {method}"))),
        }
    }

    fn on_notification(&mut self, notification: Notification) {
        let method = notification.method.clone();
        // A panic is logged by `guard`. The state is whatever the handler left, which is
        // consistent: documents are replaced, never changed in place.
        let _ = guard(&method, || self.handle_notification(notification));
    }

    fn handle_notification(&mut self, notification: Notification) {
        let Notification { method, params } = notification;
        match method.as_str() {
            DidOpenTextDocument::METHOD => {
                let Some(p) = parse::<lsp_types::DidOpenTextDocumentParams>(params) else {
                    return;
                };
                let document = Document::new(p.text_document.version, p.text_document.text);
                self.ws.set_text(&p.text_document.uri, &document.parse);
                self.documents.insert(p.text_document.uri.clone(), document);
                self.schedule(p.text_document.uri, Duration::ZERO);
                self.refresh_projects();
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
                self.ws.set_text(&uri, &changed.parse);
                self.documents.insert(uri.clone(), changed);
                self.schedule(uri, DEBOUNCE);
            }
            DidCloseTextDocument::METHOD => {
                let Some(p) = parse::<lsp_types::DidCloseTextDocumentParams>(params) else {
                    return;
                };
                let uri = p.text_document.uri;
                self.documents.remove(&uri);
                self.ws.close(&uri);
                self.due.remove(&uri);
                self.effective.remove(&uri);
                self.statuses.remove(&uri);
                if self.published.remove(&uri).is_some() {
                    self.send_diagnostics(uri, Vec::new(), None);
                }
                self.refresh_projects();
            }
            DidChangeWatchedFiles::METHOD => {
                let Some(p) = parse::<lsp_types::DidChangeWatchedFilesParams>(params) else {
                    return;
                };
                let mut settings_changed = false;
                for change in &p.changes {
                    let name = change.uri.as_str().rsplit('/').next().unwrap_or_default();
                    if name == FILE_NAME {
                        settings_changed = true;
                        if change.typ != FileChangeType::CHANGED {
                            self.projects.forget_found();
                        }
                    } else {
                        self.ws.file_changed(&change.uri, change.typ);
                    }
                }
                if settings_changed {
                    self.refresh_projects();
                } else if self.ws.dirty {
                    self.ensure_workspace();
                }
            }
            DidChangeWorkspaceFolders::METHOD => {
                let Some(p) = parse::<lsp_types::DidChangeWorkspaceFoldersParams>(params) else {
                    return;
                };
                let uris = |folders: &[lsp_types::WorkspaceFolder]| {
                    folders.iter().map(|f| f.uri.clone()).collect::<Vec<_>>()
                };
                self.projects
                    .change_folders(&uris(&p.event.added), &uris(&p.event.removed));
                self.refresh_projects();
            }
            DidChangeConfiguration::METHOD => {
                if self.client.configuration {
                    self.request_configuration();
                } else if let Some(p) = parse::<lsp_types::DidChangeConfigurationParams>(params) {
                    let mut value = p.settings;
                    if let Some(section) = value.get_mut(SECTION) {
                        value = section.take();
                    }
                    if let Some(settings) = read_settings(&value) {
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
        self.refresh_projects();
    }

    /// Reads the settings files again, publishes their diagnostics, watches the
    /// directories not watched yet, and updates the workspace and the open documents.
    fn refresh_projects(&mut self) {
        // Without watchers nothing says a settings file appeared or went: look again each time.
        if !self.client.watch_files {
            self.projects.forget_found();
        }
        let refreshed = self.projects.refresh(self.documents.keys(), self.encoding);
        for params in refreshed.diagnostics {
            self.send(Notification::new(PublishDiagnostics::METHOD.to_owned(), params));
        }
        self.watch(refreshed.watch, refreshed.watch_trees);
        self.ws.dirty = true;
        self.ensure_workspace();
    }

    /// Rebuilds the workspace model if something changed, then brings everything that depends
    /// on it up to date: the open documents' settings and status, the diagnostics of the files
    /// that aren't open, and the watchers.
    fn ensure_workspace(&mut self) {
        if self.ws.dirty {
            let open: Vec<Uri> = self.documents.keys().cloned().collect();
            let before: Vec<_> = open.iter().map(|uri| self.open_state(uri)).collect();
            let scopes = self.projects.scopes(&self.settings);
            let projects = &self.projects;
            let settings = &self.settings;
            let settings_for = |path: &Path| projects.effective_for_path(path, settings);
            self.ws.rebuild(database(), &scopes, &settings_for);
            // Documents whose graph problems or findings changed get their diagnostics again: an
            // edit in one file can change another's. One already due keeps its time, so a rebuild
            // during typing doesn't cut the debounce short.
            for (uri, before) in open.into_iter().zip(before) {
                if self.open_state(&uri) != before && !self.due.contains_key(&uri) {
                    self.schedule(uri, Duration::ZERO);
                }
            }
        }
        self.update_documents();
        self.publish_closed();
        let dirs = self.ws.new_watch_dirs();
        self.watch_workspace(&dirs);
    }

    /// The graph's problems in the open document `uri`, and what the checks find in it.
    fn open_state(&self, uri: &Uri) -> (Vec<Problem>, Vec<Finding>) {
        let problems = self
            .ws
            .path_of(uri)
            .map_or_default(|path| self.ws.problems_in(path).into_iter().cloned().collect());
        let findings = self.documents.get(uri).map_or_default(|document| {
            let settings = self.effective.get(uri).unwrap_or(&self.settings);
            self.ws
                .findings(database(), self.ws.path_of(uri), &document.parse, settings)
        });
        (problems, findings)
    }

    /// Publishes the diagnostics of the files the roots reach that aren't open (D10), unless
    /// `diagnostics.workspace` is off for them, and clears those of files no longer reached.
    fn publish_closed(&mut self) {
        let db = database();
        #[expect(clippy::mutable_key_type, reason = "`Uri` is never mutated")]
        let mut now: HashMap<Uri, Vec<Diagnostic>> = HashMap::new();
        for (path, parse) in self.ws.closed_files() {
            let settings = self.projects.effective_for_path(path, &self.settings);
            if settings.diagnostics.workspace == Some(false) {
                continue;
            }
            let Some(uri) = self.ws.uri_of(path) else {
                continue;
            };
            let ctx = Ctx {
                encoding: self.encoding,
                client: self.client,
                settings: &settings,
                db,
                documents: &self.documents,
                top: Place::Directives(ContextSet::ANY),
                ws: &self.ws,
            };
            let text = parse.syntax().to_string();
            let encoding = self.encoding;
            let Ok(found) = guard("diagnostics", || {
                let found = self.ws.diagnostics(db, Some(path), parse, &settings);
                let locate = |path: &Path, range| self.ws.locate(path, range, encoding);
                diagnostics::compute(&ctx, &uri, &text, Some(path), found, &locate)
            }) else {
                continue;
            };
            now.insert(uri, found);
        }
        let gone: Vec<Uri> = self
            .closed_published
            .keys()
            .filter(|uri| !now.contains_key(*uri))
            .cloned()
            .collect();
        for uri in gone {
            self.closed_published.remove(&uri);
            // An open document's own diagnostics replace them.
            if !self.documents.contains_key(&uri) {
                self.send_diagnostics(uri, Vec::new(), None);
            }
        }
        for (uri, found) in now {
            let before = self.closed_published.get(&uri);
            if before == Some(&found) || (before.is_none() && found.is_empty()) {
                continue;
            }
            self.closed_published.insert(uri.clone(), found.clone());
            self.send_diagnostics(uri, found, None);
        }
    }

    /// Watches `dirs` for files changing, appearing or going: with relative patterns, each
    /// directory's children, and every `nginx.conf` in the workspace folders for the scan;
    /// without them, one `**/*` watcher, which editors apply in the workspace folders only.
    fn watch_workspace(&mut self, dirs: &[std::path::PathBuf]) {
        if !self.client.watch_files {
            return;
        }
        let watchers: Vec<FileSystemWatcher> = if self.client.relative_patterns {
            let mut watchers: Vec<FileSystemWatcher> = dirs
                .iter()
                .filter_map(|dir| path_to_uri(dir))
                .map(|base| relative_watcher(base, "*"))
                .collect();
            // Every `nginx.conf` of each workspace folder, for the scan: folders added later too.
            let folders: Vec<std::path::PathBuf> = self
                .projects
                .scopes(&self.settings)
                .into_iter()
                .filter(|scope| {
                    scope.kind == ScopeKind::Folder && !self.root_watched.contains(&scope.dir)
                })
                .map(|scope| scope.dir)
                .collect();
            for dir in folders {
                if let Some(base) = path_to_uri(&dir) {
                    watchers.push(relative_watcher(
                        base,
                        &format!("**/{}", nginx_conf_lang::workspace::fs::ROOT_NAME),
                    ));
                }
                self.root_watched.insert(dir);
            }
            if watchers.is_empty() {
                return;
            }
            watchers
        } else if self.all_watched {
            return;
        } else {
            self.all_watched = true;
            vec![FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/*".to_owned()),
                kind:         None,
            }]
        };
        self.register_watchers(watchers);
    }

    fn register_watchers(&mut self, watchers: Vec<FileSystemWatcher>) {
        if watchers.is_empty() {
            return;
        }
        let options = DidChangeWatchedFilesRegistrationOptions { watchers };
        self.next_id += 1_i32;
        let registration = Registration {
            id:               format!("nginx-conf/watch/{}", self.next_id),
            method:           DidChangeWatchedFiles::METHOD.to_owned(),
            register_options: serde_json::to_value(options).ok(),
        };
        self.request::<RegisterCapability>(&RegistrationParams {
            registrations: vec![registration],
        });
    }

    /// Asks the editor to report changes to the settings file in each of `dirs`, and to every
    /// settings file under each of `trees` (URIs ending in `/`). Without relative patterns, the
    /// editor watches them as `**/` globs in the workspace folders instead, and files outside them
    /// are read again only when a document opens.
    fn watch(&mut self, dirs: Vec<String>, trees: Vec<String>) {
        if !self.client.watch_files || (dirs.is_empty() && trees.is_empty()) {
            return;
        }
        let watchers: Vec<FileSystemWatcher> = if self.client.relative_patterns {
            let tree_pattern = format!("**/{FILE_NAME}");
            dirs.into_iter()
                .map(|dir| (dir, FILE_NAME))
                .chain(trees.into_iter().map(|dir| (dir, tree_pattern.as_str())))
                .filter_map(|(dir, pattern)| Some((dir.parse::<Uri>().ok()?, pattern)))
                .map(|(base, pattern)| {
                    FileSystemWatcher {
                        glob_pattern: GlobPattern::Relative(RelativePattern {
                            base_uri: OneOf::Right(base),
                            pattern:  pattern.to_owned(),
                        }),
                        kind:         None,
                    }
                })
                .collect()
        } else if self.glob_watched {
            return;
        } else {
            self.glob_watched = true;
            vec![FileSystemWatcher {
                glob_pattern: GlobPattern::String(format!("**/{FILE_NAME}")),
                kind:         None,
            }]
        };
        self.register_watchers(watchers);
    }

    /// Works out each open document's settings and status again. Documents whose settings
    /// changed get their diagnostics again, and ones whose status changed a new `nginx/status`.
    fn update_documents(&mut self) {
        let open: Vec<Uri> = self.documents.keys().cloned().collect();
        for uri in open {
            let settings = self.projects.effective(&uri, &self.settings);
            if self.effective.get(&uri) != Some(&settings) {
                self.effective.insert(uri.clone(), settings);
                self.schedule(uri.clone(), Duration::ZERO);
            }
            let Some(document) = self.documents.get(&uri) else {
                continue;
            };
            let (roots, context) = self.ws.status(database(), &uri, &document.parse);
            let status = StatusParams {
                uri: uri.clone(),
                settings: self.projects.status(&uri),
                roots,
                context,
            };
            if self.statuses.get(&uri) != Some(&status) {
                self.send(Notification::new(STATUS.to_owned(), &status));
                self.statuses.insert(uri, status);
            }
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
        if let Some(settings) = read_settings(&value) {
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
        self.ws.dirty = true;
        self.ensure_workspace();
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
        if self.ws.dirty {
            let _ = guard("workspace", || self.ensure_workspace());
        }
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
            let ctx = self.ctx(Some(&uri));
            let path = self.ws.path_of(&uri);
            let encoding = self.encoding;
            let Ok(found) = guard("diagnostics", || {
                let found = self
                    .ws
                    .diagnostics(database(), path, &document.parse, ctx.settings);
                let locate = |path: &Path, range| self.ws.locate(path, range, encoding);
                diagnostics::compute(&ctx, &uri, &document.text, path, found, &locate)
            }) else {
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

/// A watcher for `pattern` relative to the directory `base`.
fn relative_watcher(base: Uri, pattern: &str) -> FileSystemWatcher {
    FileSystemWatcher {
        glob_pattern: GlobPattern::Relative(RelativePattern {
            base_uri: OneOf::Right(base),
            pattern:  pattern.to_owned(),
        }),
        kind:         None,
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
