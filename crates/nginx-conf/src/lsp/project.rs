//! The project settings files in the server (`language-server.md`, "Project settings file"):
//! which file covers each open document, reading the files, the diagnostics on them, which
//! directories to watch, and the settings part of `nginx/status`.
//!
//! Every settings file in a workspace folder is read, and each one's directory is a scope of its
//! own (A133). A document inside a folder is covered by the nearest file above it, up to the top of
//! the innermost folder holding it, and by the file at that top, whether or not it exists, when
//! there is none nearer. A document outside every folder is covered by the nearest file walking up
//! from its directory (D64). The files are tiny, so every change reloads all of them
//! ([`Projects::refresh`]) instead of tracking which one changed; which files a folder holds is
//! looked for once, and again after one appears or goes ([`Projects::forget_found`]).
//!
//! File URIs are built from the folder's or the document's own URI, never from a path, so the
//! diagnostics land on the resource the editor knows, whatever its drive letter case and
//! percent-encoding.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use lsp_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::settings::project::{FILE_NAME, Level, Problem};
use nginx_conf_lang::text::Encoding;
use nginx_conf_lang::workspace::{Scope, ScopeKind};
use serde::Serialize;

use super::document::Positions;
use super::uri::{dir_uri, join_uri, parent_uri, uri_to_path};
use super::workspace::ContextStatus;
use crate::project::{Loaded, Visit, find_all, load, walk_up};

/// What the editor shows as the source of the diagnostics on the file.
const SOURCE: &str = "nginx-conf";

/// A workspace folder.
#[derive(Debug, Clone)]
struct Folder {
    /// The folder's URI, ending in `/`.
    uri:  String,
    path: PathBuf,
}

/// A settings file in use.
#[derive(Debug)]
struct File {
    uri:   Uri,
    state: State,
}

#[derive(Debug)]
enum State {
    Missing,
    Unreadable(String),
    Loaded(Box<Loaded>),
}

impl State {
    /// The settings in the file, `None` when it is missing, can't be read, or has an error.
    fn settings(&self) -> Option<&Settings> {
        match self {
            Self::Loaded(loaded) => loaded.file.settings.as_ref(),
            Self::Missing | Self::Unreadable(_) => None,
        }
    }
}

/// The settings files of the workspace folders and of the open documents.
#[derive(Debug, Default)]
pub struct Projects {
    folders:   Vec<Folder>,
    /// Every file in use, by path.
    files:     HashMap<PathBuf, File>,
    /// The file covering each open document, `None` when none does.
    covering:  HashMap<Uri, Option<PathBuf>>,
    /// The settings files in each workspace folder, by the folder's path, the one at its top too.
    found:     HashMap<PathBuf, Vec<PathBuf>>,
    /// Directories (URIs ending in `/`) watched already, for the file in them alone (`false`) or
    /// in their whole tree (`true`).
    watched:   HashSet<(String, bool)>,
    /// The diagnostics last published for each file.
    published: HashMap<Uri, Vec<Diagnostic>>,
}

/// What a [`Projects::refresh`] asks the server to send.
#[derive(Debug, Default)]
pub struct Refreshed {
    /// Diagnostics of settings files that changed, an empty list for ones fixed or gone.
    pub diagnostics: Vec<PublishDiagnosticsParams>,
    /// Directories (URIs ending in `/`) whose settings file is not watched yet: those a walk up
    /// looked in.
    pub watch:       Vec<String>,
    /// Directories (URIs ending in `/`) the settings files anywhere under which are not watched
    /// yet: the workspace folders.
    pub watch_trees: Vec<String>,
}

/// The `nginx/status` notification: the state of one open document. The editor keeps the last
/// one for each document and shows the active document's.
pub const STATUS: &str = "nginx/status";

/// The parameters of [`STATUS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusParams {
    /// The document this is about.
    pub uri:      Uri,
    pub settings: SettingsStatus,
    /// The roots reaching the document, empty for an orphan.
    pub roots:    Vec<Uri>,
    /// The context of the document's top level, and where it came from.
    pub context:  ContextStatus,
}

/// The settings file in effect for a document, and its health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingsStatus {
    /// The settings file that covers the document, `null` when none exists.
    pub file:    Option<Uri>,
    pub health:  Health,
    /// What is wrong, when the health is not `ok`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    /// No file, or a file without problems.
    Ok,
    /// The file is used, but some keys in it are ignored.
    Warning,
    /// The file can't be read or has an error, and is ignored as a whole.
    Error,
}

impl Projects {
    pub fn new(folders: &[Uri]) -> Self {
        let mut projects = Self::default();
        projects.change_folders(folders, &[]);
        projects
    }

    /// Adds and removes workspace folders. Takes effect at the next [`Self::refresh`].
    pub fn change_folders(&mut self, added: &[Uri], removed: &[Uri]) {
        let removed: Vec<String> = removed.iter().map(|u| dir_uri(u.as_str())).collect();
        self.folders.retain(|f| !removed.contains(&f.uri));
        self.found.clear();
        for uri in added {
            let uri = dir_uri(uri.as_str());
            let Some(path) = uri_to_path(&uri) else {
                tracing::warn!("workspace folder that isn't a local directory: {uri}");
                continue;
            };
            if !self.folders.iter().any(|f| f.uri == uri) {
                self.folders.push(Folder { uri, path });
            }
        }
    }

    /// Looks for the settings files in each workspace folder again at the next
    /// [`Self::refresh`]: one appeared or went.
    pub fn forget_found(&mut self) { self.found.clear(); }

    /// Reads every settings file in use again: every one in the workspace folders, and those
    /// covering `documents`, the documents open now.
    pub fn refresh<'a>(
        &mut self, documents: impl Iterator<Item = &'a Uri>, encoding: Encoding,
    ) -> Refreshed {
        let found = &mut self.found;
        for folder in &self.folders {
            found
                .entry(folder.path.clone())
                .or_insert_with(|| find_all(&folder.path));
        }
        // Settings file → its URI.
        let mut wanted: HashMap<PathBuf, String> = HashMap::new();
        let mut dirs: Vec<String> = Vec::new();
        let mut trees: Vec<String> = Vec::new();
        for folder in &self.folders {
            wanted.insert(folder.path.join(FILE_NAME), file_uri(&folder.uri, FILE_NAME));
            for path in self.found.get(&folder.path).into_iter().flatten() {
                if let Some(uri) = Self::uri_in(folder, path) {
                    wanted.entry(path.clone()).or_insert(uri);
                }
            }
            trees.push(folder.uri.clone());
        }
        self.covering.clear();
        for document in documents {
            let found = self.locate(document.as_str(), &mut dirs);
            let path = found.map(|(path, uri)| {
                wanted.entry(path.clone()).or_insert(uri);
                path
            });
            self.covering.insert(document.clone(), path);
        }

        let mut loaded: Vec<(PathBuf, Uri, State)> = Vec::new();
        for (path, uri) in wanted {
            let Ok(uri) = uri.parse::<Uri>() else {
                tracing::warn!("not a URI: {uri}");
                continue;
            };
            let state = match load(&path) {
                Ok(loaded) => State::Loaded(Box::new(loaded)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => State::Missing,
                Err(error) => State::Unreadable(format!("can't read {}: {error}", name_of(&path))),
            };
            loaded.push((path, uri, state));
        }
        nested_roots(&mut loaded);

        self.files.clear();
        let mut refreshed = Refreshed::default();
        for (path, uri, state) in loaded {
            if !matches!(state, State::Missing) {
                tracing::info!("settings file {}: {}", path.display(), summary(&state));
            }
            let diagnostics = diagnostics(&state, encoding);
            if self
                .published
                .get(&uri)
                .map_or(!diagnostics.is_empty(), |d| *d != diagnostics)
            {
                self.published.insert(uri.clone(), diagnostics.clone());
                refreshed
                    .diagnostics
                    .push(publish(uri.clone(), diagnostics));
            }
            self.files.insert(path, File { uri, state });
        }
        let in_use: HashSet<&str> = self.files.values().map(|f| f.uri.as_str()).collect();
        let gone: Vec<Uri> = self
            .published
            .keys()
            .filter(|uri| !in_use.contains(uri.as_str()))
            .cloned()
            .collect();
        for uri in gone {
            if self.published.remove(&uri).is_some_and(|d| !d.is_empty()) {
                refreshed.diagnostics.push(publish(uri, Vec::new()));
            }
        }
        self.published.retain(|_, d| !d.is_empty());

        for dir in dirs {
            if self.watched.insert((dir.clone(), false)) {
                refreshed.watch.push(dir);
            }
        }
        for dir in trees {
            if self.watched.insert((dir.clone(), true)) {
                refreshed.watch_trees.push(dir);
            }
        }
        refreshed
    }

    /// The innermost workspace folder holding `path`.
    fn folder_of(&self, path: &Path) -> Option<&Folder> {
        self.folders
            .iter()
            .filter(|f| path.starts_with(&f.path))
            .max_by_key(|f| f.path.components().count())
    }

    /// The URI of `path`, in `folder`, under the folder's URI.
    fn uri_in(folder: &Folder, path: &Path) -> Option<String> {
        let relative = path.strip_prefix(&folder.path).ok()?;
        join_uri(&folder.uri, relative)
    }

    /// The settings file covering a file at `path` in `folder`: the nearest one above it, up to
    /// the folder's top, else the one at the top, which may not exist.
    fn nearest_in(&self, folder: &Folder, path: &Path) -> PathBuf {
        self.found
            .get(&folder.path)
            .into_iter()
            .flatten()
            .filter(|file| {
                file.parent()
                    .is_some_and(|dir| dir.starts_with(&folder.path) && path.starts_with(dir))
            })
            .max_by_key(|file| file.components().count())
            .cloned()
            .unwrap_or_else(|| folder.path.join(FILE_NAME))
    }

    /// Whether the settings file at `file` is nested in a workspace folder, below its top.
    fn nested(&self, file: &Path) -> bool {
        file.parent()
            .is_some_and(|dir| self.folder_of(dir).is_some_and(|f| f.path != dir))
    }

    /// The settings file covering `document`, as its path and URI. Every directory looked in
    /// outside the workspace folders goes to `dirs`.
    fn locate(&self, document: &str, dirs: &mut Vec<String>) -> Option<(PathBuf, String)> {
        let path = uri_to_path(document)?;
        if let Some(folder) = self.folder_of(&path) {
            let file = self.nearest_in(folder, &path);
            let uri = Self::uri_in(folder, &file)?;
            return Some((file, uri));
        }
        // Walk up the path and the URI together, one directory at a time: `uri` is the URI of
        // the directory being looked in.
        let mut next = parent_uri(document);
        let mut uri = "";
        let found = walk_up(path.parent()?, |_| {
            let Some(dir) = next else {
                return Visit::Known(None);
            };
            dirs.push(dir.to_owned());
            uri = dir;
            next = parent_uri(dir);
            Visit::Look
        })?;
        let uri = file_uri(uri, &name_of(&found));
        Some((found, uri))
    }

    /// The directories whose settings say where roots are, each with its settings over `base`,
    /// the editor's: every workspace folder, the directory of every settings file nested in one,
    /// and the directory of each settings file covering an open document outside them. The
    /// editor's `roots` and `pathMappings` are relative to a workspace folder, so they apply to
    /// the folders' own scopes only (A133).
    pub fn scopes(&self, base: &Settings) -> Vec<Scope> {
        let loaded = |path: &PathBuf| self.files.get(path).and_then(|file| file.state.settings());
        let mut scopes: Vec<Scope> = self
            .folders
            .iter()
            .map(|folder| {
                let file = self
                    .used_in(&folder.path)
                    .and_then(|file| file.state.settings());
                let settings = Settings::effective(file, base);
                Scope::new(&folder.path, ScopeKind::Folder, &settings)
            })
            .collect();
        let nested = without_folder_keys(base);
        let mut seen: HashSet<&Path> = self.folders.iter().map(|f| f.path.as_path()).collect();
        let files = self
            .folders
            .iter()
            .filter_map(|folder| self.found.get(&folder.path))
            .flatten();
        for path in files {
            // A file with an error still bounds its scope, as the file at a folder's top does.
            if let Some(dir) = path.parent()
                && seen.insert(dir)
            {
                let settings = Settings::effective(loaded(path), &nested);
                scopes.push(Scope::new(dir, ScopeKind::Nested, &settings));
            }
        }
        let outside: HashSet<&PathBuf> = self
            .covering
            .values()
            .flatten()
            .filter(|path| !self.folders.iter().any(|f| path.starts_with(&f.path)))
            .collect();
        for path in outside {
            if let Some(dir) = path.parent() {
                let settings = Settings::effective(loaded(path), base);
                scopes.push(Scope::new(dir, ScopeKind::Outside, &settings));
            }
        }
        scopes
    }

    /// The settings of a file that isn't open, over the editor's `base`: those of the nearest
    /// settings file above it in the innermost workspace folder holding it, else of the one at the
    /// folder's top. Outside every folder, those of the nearest settings file above it that an
    /// open document's walk up found (D64).
    pub fn effective_for_path(&self, path: &Path, base: &Settings) -> Settings {
        let file = match self.folder_of(path) {
            Some(folder) => Some(self.nearest_in(folder, path)),
            None => {
                self.files
                    .iter()
                    .filter(|(file, state)| {
                        !matches!(state.state, State::Missing)
                            && file.parent().is_some_and(|dir| path.starts_with(dir))
                    })
                    .max_by_key(|(file, _)| file.components().count())
                    .map(|(file, _)| file.clone())
            }
        };
        let Some(file) = file else {
            return base.clone();
        };
        let settings = self.files.get(&file).and_then(|f| f.state.settings());
        self.over(&file, settings, base)
    }

    /// The settings of `document`, over the editor's `base`.
    pub fn effective(&self, document: &Uri, base: &Settings) -> Settings {
        match self.covering.get(document).and_then(Option::as_ref) {
            Some(file) => self.over(file, self.settings(document), base),
            None => base.clone(),
        }
    }

    /// The settings of the settings file at `file`, `settings`, over the editor's `base`, which
    /// for a file nested in a folder goes without the keys relative to the folder (A133).
    fn over(&self, file: &Path, settings: Option<&Settings>, base: &Settings) -> Settings {
        if self.nested(file) {
            Settings::effective(settings, &without_folder_keys(base))
        } else {
            Settings::effective(settings, base)
        }
    }

    /// The project settings of `document`: `None` when no file covers it, or the file has an
    /// error.
    pub fn settings(&self, document: &Uri) -> Option<&Settings> {
        self.file_of(document)?.state.settings()
    }

    /// The settings file in use in directory `dir`, missing or not.
    fn used_in(&self, dir: &Path) -> Option<&File> { self.files.get(&dir.join(FILE_NAME)) }

    fn file_of(&self, document: &Uri) -> Option<&File> {
        let path = self.covering.get(document)?.as_ref()?;
        self.files.get(path)
    }

    /// The settings part of `document`'s `nginx/status`.
    pub fn status(&self, document: &Uri) -> SettingsStatus {
        let ok = |file| {
            SettingsStatus {
                file,
                health: Health::Ok,
                message: None,
            }
        };
        let Some(file) = self.file_of(document) else {
            return ok(None);
        };
        let uri = Some(file.uri.clone());
        match &file.state {
            State::Missing => ok(None),
            State::Unreadable(message) => {
                SettingsStatus {
                    file:    uri,
                    health:  Health::Error,
                    message: Some(format!("{message}, ignored")),
                }
            }
            State::Loaded(loaded) => {
                let problems = &loaded.file.problems;
                let worst = loaded.file.level();
                let Some(first) = problems.iter().find(|p| Some(p.level) == worst) else {
                    return ok(uri);
                };
                let more = match problems.len() {
                    1 => String::new(),
                    n => format!(" (and {} more)", n - 1),
                };
                let (health, message) = if worst == Some(Level::Error) {
                    let name = file.uri.as_str().rsplit('/').next().unwrap_or_default();
                    let message =
                        format!("{name} has an error and is ignored: {}{more}", first.message);
                    (Health::Error, message)
                } else {
                    (Health::Warning, format!("{}{more}", first.message))
                };
                SettingsStatus {
                    file: uri,
                    health,
                    message: Some(message),
                }
            }
        }
    }
}

/// The editor's settings `base` without the keys relative to a workspace folder, `roots` and
/// `pathMappings`, for a scope nested in one (A133).
fn without_folder_keys(base: &Settings) -> Settings {
    Settings {
        roots: None,
        path_mappings: None,
        ..base.clone()
    }
}

/// Puts a warning on each `roots` entry of the `loaded` settings files that names a file in the
/// scope of another file nested below its own: such a root is ignored, since its scope's
/// settings, not these, describe it (A133).
fn nested_roots(loaded: &mut [(PathBuf, Uri, State)]) {
    let dirs: Vec<PathBuf> = loaded
        .iter()
        .filter(|(_, _, state)| !matches!(state, State::Missing))
        .filter_map(|(path, _, _)| path.parent().map(Path::to_path_buf))
        .collect();
    for (path, _, state) in loaded {
        let (Some(own), State::Loaded(loaded)) = (path.parent(), state) else {
            continue;
        };
        let roots = loaded
            .file
            .settings
            .as_ref()
            .and_then(|s| s.roots.clone())
            .unwrap_or_default();
        for (root, range) in roots.iter().zip(loaded.file.roots_at.clone()) {
            let owner = dirs
                .iter()
                .filter(|dir| {
                    *dir != own && dir.starts_with(own) && Path::new(root).starts_with(dir)
                })
                .max_by_key(|dir| dir.components().count());
            if let Some(owner) = owner {
                let other = owner.join(FILE_NAME);
                let other = other.strip_prefix(own).unwrap_or(&other);
                loaded.file.problems.push(Problem {
                    range,
                    level: Level::Warning,
                    message: format!(
                        "this root is in the scope of {}, ignored here: list it in that file",
                        other.display()
                    ),
                });
            }
        }
        loaded.file.problems.sort_by_key(|p| p.range.start);
    }
}

/// For the log.
fn summary(state: &State) -> String {
    match state {
        State::Missing => "missing".to_owned(),
        State::Unreadable(message) => message.clone(),
        State::Loaded(loaded) if loaded.file.problems.is_empty() => "loaded".to_owned(),
        State::Loaded(loaded) => format!("{} problems", loaded.file.problems.len()),
    }
}

fn diagnostics(state: &State, encoding: Encoding) -> Vec<Diagnostic> {
    let diagnostic = |range, severity, message| {
        Diagnostic {
            range,
            severity: Some(severity),
            source: Some(SOURCE.to_owned()),
            message,
            ..Diagnostic::default()
        }
    };
    match state {
        State::Missing => Vec::new(),
        State::Unreadable(message) => {
            let start = Range::new(Position::new(0, 0), Position::new(0, 0));
            vec![diagnostic(
                start,
                DiagnosticSeverity::ERROR,
                message.clone(),
            )]
        }
        State::Loaded(loaded) => {
            let lines = Positions::new(&loaded.text, encoding);
            loaded
                .file
                .problems
                .iter()
                .map(|problem| {
                    let severity = match problem.level {
                        Level::Error => DiagnosticSeverity::ERROR,
                        Level::Warning => DiagnosticSeverity::WARNING,
                    };
                    let message = match problem.level {
                        Level::Error => format!("{}; the file is ignored", problem.message),
                        Level::Warning => problem.message.clone(),
                    };
                    diagnostic(lines.range(problem.range.clone()), severity, message)
                })
                .collect()
        }
    }
}

const fn publish(uri: Uri, diagnostics: Vec<Diagnostic>) -> PublishDiagnosticsParams {
    PublishDiagnosticsParams {
        uri,
        diagnostics,
        version: None,
    }
}

/// The URI of settings file `name` in directory `dir` (ending in `/`).
fn file_uri(dir: &str, name: &str) -> String { format!("{dir}{name}") }

/// The file name of `path`, for messages.
fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn uri(path: &std::path::Path) -> Uri { format!("file://{}", path.display()).parse().unwrap() }

    #[test]
    fn folders_nested_files_and_walking_up() {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p);
        for dir in ["ws/sub/deeper", "outside/a/b", "other"] {
            fs::create_dir_all(at(dir)).unwrap();
        }
        // A nested file in a folder is read (A133); one above a folder is not.
        fs::write(at("ws/sub/.nginx-conf-lang.toml"), "version = \"1.20\"").unwrap();
        fs::write(at("outside/.nginx-conf-lang.toml"), "version = \"1.22\"").unwrap();
        fs::write(at(".nginx-conf-lang.toml"), "version = \"1.24\"").unwrap();

        let mut projects = Projects::new(&[uri(&at("ws"))]);
        let in_folder = uri(&at("ws/x.conf"));
        let nested = uri(&at("ws/sub/deeper/w.conf"));
        let outside = uri(&at("outside/a/b/y.conf"));
        let other = uri(&at("other/z.conf"));
        let docs = [
            in_folder.clone(),
            nested.clone(),
            outside.clone(),
            other.clone(),
        ];
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert!(refreshed.diagnostics.is_empty());
        let ws = format!("{}/", uri(&at("ws")).as_str());
        assert_eq!(refreshed.watch_trees, std::slice::from_ref(&ws));
        assert!(!refreshed.watch.contains(&ws));
        assert!(
            refreshed
                .watch
                .contains(&format!("{}/", uri(&at("outside/a")).as_str()))
        );

        assert_eq!(projects.settings(&in_folder), None);
        assert_eq!(projects.status(&in_folder).file, None);
        let version = |projects: &Projects, doc| projects.settings(doc).and_then(|s| s.version);
        assert_eq!(version(&projects, &nested).unwrap().minor, 20);
        assert_eq!(
            projects.status(&nested).file,
            Some(uri(&at("ws/sub/.nginx-conf-lang.toml")))
        );
        assert_eq!(version(&projects, &outside).unwrap().minor, 22);
        assert_eq!(version(&projects, &other).unwrap().minor, 24);
        assert_eq!(
            projects.status(&outside).file,
            Some(uri(&at("outside/.nginx-conf-lang.toml")))
        );
        // A file that isn't open: the nearest file in its folder, or outside the folders the
        // nearest file a walk up found.
        let base = Settings::default();
        let closed = |p: &str| projects.effective_for_path(&at(p), &base).version;
        assert_eq!(closed("outside/a/closed.conf").unwrap().minor, 22);
        assert_eq!(closed("other/sub/closed.conf").unwrap().minor, 24);
        assert_eq!(closed("ws/sub/closed.conf").unwrap().minor, 20);
        assert_eq!(closed("ws/closed.conf"), None);

        // A file at the folder's top is created with an error, then fixed.
        fs::write(at("ws/.nginx-conf-lang.toml"), "version = 1").unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        assert_eq!(refreshed.diagnostics[0].uri, uri(&at("ws/.nginx-conf-lang.toml")));
        assert!(refreshed.watch.is_empty(), "watched already");
        let status = projects.status(&in_folder);
        assert_eq!(status.health, Health::Error);
        assert_eq!(projects.settings(&in_folder), None);

        fs::write(
            at("ws/.nginx-conf-lang.toml"),
            "version = \"1.26\"\ninlay-hints = {}\n",
        )
        .unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        let warning = &refreshed.diagnostics[0].diagnostics;
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(projects.status(&in_folder).health, Health::Warning);
        assert_eq!(version(&projects, &in_folder).unwrap().minor, 26);

        // Deleted: back to no settings, and the diagnostics are cleared.
        fs::remove_file(at("ws/.nginx-conf-lang.toml")).unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        assert!(refreshed.diagnostics[0].diagnostics.is_empty());
        assert_eq!(projects.settings(&in_folder), None);
        assert_eq!(projects.status(&in_folder).health, Health::Ok);
    }

    /// A nested file's directory is a scope of its own, without the editor's `roots` and
    /// `pathMappings`; a `roots` entry in it, listed by the folder's file, is warned about.
    #[test]
    fn nested_scopes_and_roots_in_them() {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p);
        fs::create_dir_all(at("ws/a")).unwrap();
        let top = "roots = [\"top/nginx.conf\", \"a/nginx.conf\"]\n";
        fs::write(at("ws/.nginx-conf-lang.toml"), top).unwrap();
        let nested = "[path-mappings]\n\"/etc/nginx\" = \"etc\"\n";
        fs::write(at("ws/a/.nginx-conf-lang.toml"), nested).unwrap();

        let mut projects = Projects::new(&[uri(&at("ws"))]);
        let refreshed = projects.refresh([].iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        assert_eq!(refreshed.diagnostics[0].uri, uri(&at("ws/.nginx-conf-lang.toml")));
        let warnings = &refreshed.diagnostics[0].diagnostics;
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(warnings[0].range.start, Position::new(0, 27));
        assert!(warnings[0].message.contains("a/.nginx-conf-lang.toml"));

        let editor = Settings {
            path_mappings: Some([("/srv".to_owned(), "srv".to_owned())].into()),
            ..Settings::default()
        };
        let scopes = projects.scopes(&editor);
        assert_eq!(scopes.len(), 2);
        assert_eq!(scopes[0].kind, ScopeKind::Folder);
        assert_eq!(scopes[0].roots.as_ref().map(Vec::len), Some(2));
        assert_eq!(scopes[0].mappings.apply(Path::new("/srv/x")).0, at("ws/srv/x"));
        assert_eq!(scopes[1].kind, ScopeKind::Nested);
        assert_eq!(scopes[1].dir, at("ws/a"));
        assert!(!scopes[1].mappings.apply(Path::new("/srv/x")).1);
        assert_eq!(
            scopes[1].mappings.apply(Path::new("/etc/nginx/x")).0,
            at("ws/a/etc/x")
        );
    }

    /// `.nginx-conf-lang.toml` is the only name read: a plain `nginx-conf-lang.toml` at the
    /// folder's top is not, and gets nothing.
    #[test]
    fn only_the_one_name_is_read() {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p);
        fs::create_dir_all(at("ws")).unwrap();
        fs::write(at("ws/nginx-conf-lang.toml"), "version = \"1.22\"\n").unwrap();
        let mut projects = Projects::new(&[uri(&at("ws"))]);
        let doc = uri(&at("ws/x.conf"));
        let refreshed = projects.refresh([doc.clone()].iter(), Encoding::Utf16);
        assert!(refreshed.diagnostics.is_empty());
        assert_eq!(projects.settings(&doc), None);
        assert_eq!(projects.status(&doc).file, None);
    }
}
