//! `nginx-conf.json` in the server (`language-server.md`, "Project settings file"): which file
//! covers each open document, reading the files, the diagnostics on them, which directories to
//! watch, and the settings part of `nginx/status`.
//!
//! A document inside a workspace folder is covered by the file at the top of the innermost folder
//! holding it, whether or not that file exists. A document outside every folder is covered by
//! the nearest file walking up from its directory. The files are tiny, so every change reloads
//! all of them ([`Projects::refresh`]) instead of tracking which one changed.
//!
//! File URIs are built from the folder's or the document's own URI, never from a path, so the
//! diagnostics land on the resource the editor knows, whatever its drive letter case and
//! percent-encoding.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;

use lsp_types::{Diagnostic, DiagnosticSeverity, Position, PublishDiagnosticsParams, Range, Uri};
use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::settings::project::{FILE_NAME, Level};
use nginx_conf_lang::text::Encoding;
use serde::Serialize;

use super::document::Positions;
use super::workspace::ContextStatus;
use crate::project::{Loaded, load};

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

/// The settings files of the workspace folders and of the open documents.
#[derive(Debug, Default)]
pub struct Projects {
    folders:   Vec<Folder>,
    /// Every file in use, by path.
    files:     HashMap<PathBuf, File>,
    /// The file covering each open document, `None` when none does.
    covering:  HashMap<Uri, Option<PathBuf>>,
    /// Directories (URIs ending in `/`) watched already.
    watched:   HashSet<String>,
    /// The diagnostics last published for each file.
    published: HashMap<Uri, Vec<Diagnostic>>,
}

/// What a [`Projects::refresh`] asks the server to send.
#[derive(Debug, Default)]
pub struct Refreshed {
    /// Diagnostics of settings files that changed, an empty list for ones fixed or gone.
    pub diagnostics: Vec<PublishDiagnosticsParams>,
    /// Directories (URIs ending in `/`) whose `nginx-conf.json` is not watched yet.
    pub watch:       Vec<String>,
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
    /// The `nginx-conf.json` that covers the document, `null` when none exists.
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

    /// Reads every settings file in use again: the workspace folders' and those covering
    /// `documents`, the documents open now.
    pub fn refresh<'a>(
        &mut self, documents: impl Iterator<Item = &'a Uri>, encoding: Encoding,
    ) -> Refreshed {
        let mut wanted: HashMap<PathBuf, String> = HashMap::new();
        let mut dirs: Vec<String> = Vec::new();
        for folder in &self.folders {
            wanted.insert(folder.path.join(FILE_NAME), file_uri(&folder.uri));
            dirs.push(folder.uri.clone());
        }
        self.covering.clear();
        for document in documents {
            let found = self.locate(document.as_str(), &mut dirs);
            let path = found.map(|(path, uri)| {
                wanted.insert(path.clone(), uri);
                path
            });
            self.covering.insert(document.clone(), path);
        }

        self.files.clear();
        let mut refreshed = Refreshed::default();
        for (path, uri) in wanted {
            let Ok(uri) = uri.parse::<Uri>() else {
                tracing::warn!("not a URI: {uri}");
                continue;
            };
            let state = match load(&path) {
                Ok(loaded) => State::Loaded(Box::new(loaded)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => State::Missing,
                Err(error) => State::Unreadable(format!("can't read {FILE_NAME}: {error}")),
            };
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
            if self.watched.insert(dir.clone()) {
                refreshed.watch.push(dir);
            }
        }
        refreshed
    }

    /// The settings file covering `document`, as its path and URI. Every directory looked in
    /// goes to `dirs`.
    fn locate(&self, document: &str, dirs: &mut Vec<String>) -> Option<(PathBuf, String)> {
        let path = uri_to_path(document)?;
        let folder = self
            .folders
            .iter()
            .filter(|f| path.starts_with(&f.path))
            .max_by_key(|f| f.path.components().count());
        if let Some(folder) = folder {
            return Some((folder.path.join(FILE_NAME), file_uri(&folder.uri)));
        }
        // Walk up the path and the URI together, one directory at a time.
        let mut dir = parent_uri(document)?;
        for ancestor in path.parent()?.ancestors() {
            dirs.push(dir.to_owned());
            let candidate = ancestor.join(FILE_NAME);
            if candidate.is_file() {
                return Some((candidate, file_uri(dir)));
            }
            dir = parent_uri(dir)?;
        }
        None
    }

    /// The directories whose settings say where roots are, each with its settings over `base`:
    /// every workspace folder (`true`), and the directory of each settings file covering an open
    /// document outside them (`false`).
    pub fn scopes(&self, base: &Settings) -> Vec<(PathBuf, bool, Settings)> {
        let loaded = |path: &PathBuf| {
            self.files.get(path).and_then(|file| {
                match &file.state {
                    State::Loaded(loaded) => loaded.file.settings.as_ref(),
                    State::Missing | State::Unreadable(_) => None,
                }
            })
        };
        let mut scopes: Vec<(PathBuf, bool, Settings)> = self
            .folders
            .iter()
            .map(|folder| {
                let settings = Settings::effective(loaded(&folder.path.join(FILE_NAME)), base);
                (folder.path.clone(), true, settings)
            })
            .collect();
        let outside: HashSet<&PathBuf> = self
            .covering
            .values()
            .flatten()
            .filter(|path| !self.folders.iter().any(|f| path.starts_with(&f.path)))
            .collect();
        for path in outside {
            if let Some(dir) = path.parent() {
                scopes.push((dir.to_path_buf(), false, Settings::effective(loaded(path), base)));
            }
        }
        scopes
    }

    /// The project settings of a file that isn't open: those of the innermost workspace folder
    /// holding it, if its settings file is in use. Outside every folder, those of the nearest
    /// settings file above it that an open document's walk up found (D64).
    pub fn settings_for_path(&self, path: &std::path::Path) -> Option<&Settings> {
        let folder = self
            .folders
            .iter()
            .filter(|f| path.starts_with(&f.path))
            .max_by_key(|f| f.path.components().count());
        let file = match folder {
            Some(folder) => self.files.get(&folder.path.join(FILE_NAME))?,
            None => {
                self.files
                    .iter()
                    .filter(|(file, state)| {
                        !matches!(state.state, State::Missing)
                            && file.parent().is_some_and(|dir| path.starts_with(dir))
                    })
                    .max_by_key(|(file, _)| file.components().count())?
                    .1
            }
        };
        match &file.state {
            State::Loaded(loaded) => loaded.file.settings.as_ref(),
            State::Missing | State::Unreadable(_) => None,
        }
    }

    /// The project settings of `document`: `None` when no file covers it, or the file has an
    /// error.
    pub fn settings(&self, document: &Uri) -> Option<&Settings> {
        let file = self.file_of(document)?;
        match &file.state {
            State::Loaded(loaded) => loaded.file.settings.as_ref(),
            State::Missing | State::Unreadable(_) => None,
        }
    }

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
                    let message =
                        format!("{FILE_NAME} has an error and is ignored: {}{more}", first.message);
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

/// `uri` ending in `/`.
fn dir_uri(uri: &str) -> String {
    if uri.ends_with('/') {
        uri.to_owned()
    } else {
        format!("{uri}/")
    }
}

/// The URI of the settings file in directory `dir` (ending in `/`).
fn file_uri(dir: &str) -> String { format!("{dir}{FILE_NAME}") }

/// The directory holding `uri`, ending in `/`: `file:///etc/` for `file:///etc/nginx/` or
/// `file:///etc/nginx.conf`. `None` past the root.
fn parent_uri(uri: &str) -> Option<&str> {
    let trimmed = uri.strip_suffix('/').unwrap_or(uri);
    let slash = trimmed.rfind('/')?;
    (slash >= "file://".len()).then(|| &uri[..=slash])
}

/// The local path of a `file:` URI, `None` for any other URI or a path that isn't UTF-8.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (authority, path) = rest.split_at(rest.find('/')?);
    if !(authority.is_empty() || authority.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    let decoded = String::from_utf8(percent_decode(path)?).ok()?;
    if cfg!(windows) {
        // `/c:/x` is `c:\x`.
        let drive = decoded
            .strip_prefix('/')
            .filter(|p| p.get(1..2) == Some(":"));
        return Some(PathBuf::from(drive.unwrap_or(&decoded).replace('/', "\\")));
    }
    Some(PathBuf::from(decoded))
}

/// The `file:` URI of an absolute path, every byte but unreserved ones and `/` percent-encoded.
pub fn path_to_uri(path: &std::path::Path) -> Option<Uri> {
    let text = path.to_str()?;
    let text = if cfg!(windows) {
        format!("/{}", text.replace('\\', "/"))
    } else {
        text.to_owned()
    };
    let mut uri = String::from("file://");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric()
            || b"-._~/".contains(&byte)
            || (cfg!(windows) && byte == b':')
        {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.parse().ok()
}

/// `%XX` escapes decoded; `None` for a broken one.
fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = tail.get(2..)?;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn uris_and_paths() {
        assert_eq!(
            uri_to_path("file:///etc/nginx/a%20b.conf"),
            Some(PathBuf::from("/etc/nginx/a b.conf"))
        );
        assert_eq!(uri_to_path("file://localhost/etc/x"), Some(PathBuf::from("/etc/x")));
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
        assert_eq!(uri_to_path("file://server/share/x"), None);
        assert_eq!(uri_to_path("file:///bad%zz"), None);
        let path = std::path::Path::new("/etc/nginx/a b%.conf");
        let uri = path_to_uri(path).unwrap();
        assert_eq!(uri.as_str(), "file:///etc/nginx/a%20b%25.conf");
        assert_eq!(uri_to_path(uri.as_str()).as_deref(), Some(path));
        assert_eq!(parent_uri("file:///etc/nginx/x.conf"), Some("file:///etc/nginx/"));
        assert_eq!(parent_uri("file:///etc/nginx/"), Some("file:///etc/"));
        assert_eq!(parent_uri("file:///etc/"), Some("file:///"));
        assert_eq!(parent_uri("file:///"), None);
        assert_eq!(dir_uri("file:///w"), "file:///w/");
    }

    fn uri(path: &std::path::Path) -> Uri { format!("file://{}", path.display()).parse().unwrap() }

    #[test]
    fn folders_and_walking_up() {
        let root = tempfile::tempdir().unwrap();
        let at = |p: &str| root.path().join(p);
        for dir in ["ws/sub", "outside/a/b", "other"] {
            fs::create_dir_all(at(dir)).unwrap();
        }
        // Nested files in a folder are not read; one above a folder is not either.
        fs::write(at("ws/sub/nginx-conf.json"), r#"{ "version": "1.20" }"#).unwrap();
        fs::write(at("outside/nginx-conf.json"), r#"{ "version": "1.22" }"#).unwrap();
        fs::write(at("nginx-conf.json"), r#"{ "version": "1.24" }"#).unwrap();

        let mut projects = Projects::new(&[uri(&at("ws"))]);
        let in_folder = uri(&at("ws/sub/x.conf"));
        let outside = uri(&at("outside/a/b/y.conf"));
        let other = uri(&at("other/z.conf"));
        let docs = [in_folder.clone(), outside.clone(), other.clone()];
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert!(refreshed.diagnostics.is_empty());
        assert!(
            refreshed
                .watch
                .contains(&format!("{}/", uri(&at("ws")).as_str()))
        );
        assert!(
            refreshed
                .watch
                .contains(&format!("{}/", uri(&at("outside/a")).as_str()))
        );

        assert_eq!(projects.settings(&in_folder), None);
        assert_eq!(projects.status(&in_folder).file, None);
        let version = |projects: &Projects, doc| projects.settings(doc).and_then(|s| s.version);
        assert_eq!(version(&projects, &outside).unwrap().minor, 22);
        assert_eq!(version(&projects, &other).unwrap().minor, 24);
        assert_eq!(
            projects.status(&outside).file,
            Some(uri(&at("outside/nginx-conf.json")))
        );
        // A file that isn't open, outside the folders: the nearest file a walk up found.
        let closed = |p: &str| projects.settings_for_path(&at(p)).and_then(|s| s.version);
        assert_eq!(closed("outside/a/closed.conf").unwrap().minor, 22);
        assert_eq!(closed("other/sub/closed.conf").unwrap().minor, 24);
        assert_eq!(closed("ws/sub/closed.conf"), None);

        // A file at the folder's top is created with an error, then fixed.
        fs::write(at("ws/nginx-conf.json"), r#"{ "version": 1 }"#).unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        assert_eq!(refreshed.diagnostics[0].uri, uri(&at("ws/nginx-conf.json")));
        assert!(refreshed.watch.is_empty(), "watched already");
        let status = projects.status(&in_folder);
        assert_eq!(status.health, Health::Error);
        assert_eq!(projects.settings(&in_folder), None);

        fs::write(at("ws/nginx-conf.json"), r#"{ "version": "1.26", "inlayHints": {} }"#).unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        let warning = &refreshed.diagnostics[0].diagnostics;
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(projects.status(&in_folder).health, Health::Warning);
        assert_eq!(version(&projects, &in_folder).unwrap().minor, 26);

        // Deleted: back to no settings, and the diagnostics are cleared.
        fs::remove_file(at("ws/nginx-conf.json")).unwrap();
        let refreshed = projects.refresh(docs.iter(), Encoding::Utf16);
        assert_eq!(refreshed.diagnostics.len(), 1);
        assert!(refreshed.diagnostics[0].diagnostics.is_empty());
        assert_eq!(projects.settings(&in_folder), None);
        assert_eq!(projects.status(&in_folder).health, Health::Ok);
    }
}
