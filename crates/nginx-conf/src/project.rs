//! Finding and loading `nginx-conf.json` (`language-server.md`, "Project settings file"). The
//! library reads the file's text; where the file is, and reading it from disk, is decided here.
//!
//! - The language server reads it at the top of each workspace folder, and for a file outside every
//!   folder walks up from the file's directory to the filesystem root (`lsp::project`, which walks
//!   the path and the URI together through [`walk_up`]).
//! - The command line walks up from each file's directory to the enclosing git repository root or
//!   the filesystem root, whichever comes first (D56), caching the answer per directory
//!   ([`Lookup`]).
//!
//! [`scope`] turns a directory and its settings into the library's [`Scope`], for the server's
//! folders and for `check`.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use nginx_conf_lang::settings::Settings;
use nginx_conf_lang::settings::project::{self, FILE_NAME, ProjectFile};
use nginx_conf_lang::workspace::{PathMappings, Scope};

/// A settings file read from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub text: String,
    pub file: ProjectFile,
}

/// Reads and checks the settings file at `path`. A file that isn't UTF-8 is an I/O error of kind
/// [`io::ErrorKind::InvalidData`].
pub fn load(path: &Path) -> io::Result<Loaded> {
    let text = std::fs::read_to_string(path)?;
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let file = project::read(&text, dir);
    Ok(Loaded { text, file })
}

/// How [`walk_up`] treats a directory before looking in it.
pub enum Visit {
    /// Look in it, then go on up.
    Look,
    /// Look in it, and stop there (the git root, for the command line).
    LookLast,
    /// Don't look: the answer for it is known (a cache, or the end of the walk).
    Known(Option<PathBuf>),
}

/// The settings file nearest directory `dir`: walking up its ancestors, nearest first, the first
/// that holds `nginx-conf.json` (a file, not a directory of that name). `visit` is told of each
/// directory before it is looked in, and says how to go on. Both the command line and the
/// server's walk for files outside every folder go this way.
pub fn walk_up(dir: &Path, mut visit: impl FnMut(&Path) -> Visit) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        let last = match visit(ancestor) {
            Visit::Known(answer) => return answer,
            Visit::Look => false,
            Visit::LookLast => true,
        };
        let candidate = ancestor.join(FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        if last {
            break;
        }
    }
    None
}

/// The command line's lookup: the settings file of each directory, walking up to the git root
/// (D56), each directory and each file looked at once.
#[derive(Debug, Default)]
pub struct Lookup {
    /// Directory → its settings file, `None` when it has none.
    dirs:  HashMap<PathBuf, Option<PathBuf>>,
    /// Settings file → what it holds, or why it couldn't be read.
    files: HashMap<PathBuf, Result<Loaded, String>>,
}

impl Lookup {
    /// The settings file that covers directory `dir`, made absolute against the current
    /// directory, and what it holds. `None` when no file covers it.
    pub fn settings_for(&mut self, dir: &Path) -> Option<(&Path, &Result<Loaded, String>)> {
        let dir = std::path::absolute(dir).unwrap_or_else(|_unknown| dir.to_path_buf());
        let path = self.find(&dir)?;
        self.files
            .entry(path.clone())
            .or_insert_with(|| load(&path).map_err(|error| format!("can't read: {error}")));
        let (path, loaded) = self.files.get_key_value(&path)?;
        Some((path.as_path(), loaded))
    }

    /// The settings file of absolute directory `dir`, filling the cache for each directory on
    /// the way up.
    fn find(&mut self, dir: &Path) -> Option<PathBuf> {
        let mut walked = Vec::new();
        let found = walk_up(dir, |ancestor| {
            if let Some(cached) = self.dirs.get(ancestor) {
                return Visit::Known(cached.clone());
            }
            walked.push(ancestor.to_path_buf());
            if ancestor.join(".git").exists() {
                Visit::LookLast
            } else {
                Visit::Look
            }
        });
        for dir in walked {
            self.dirs.insert(dir, found.clone());
        }
        found
    }
}

/// The library's scope for a directory and its settings: relative `roots` and `pathMappings`
/// values resolve against `dir`, and a leading `${workspaceFolder}` is `dir` too.
/// (`nginx-conf.json` already resolved its own against its directory.)
pub fn scope(dir: &Path, folder: bool, settings: &Settings) -> Scope {
    let resolve = |path: &str| {
        let path = path.strip_prefix("${workspaceFolder}").map_or_else(
            || PathBuf::from(path),
            |rest| dir.join(rest.trim_start_matches(['/', '\\'])),
        );
        dir.join(path)
    };
    Scope {
        dir: dir.to_path_buf(),
        roots: settings
            .roots
            .as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| r.iter().map(|p| resolve(p)).collect()),
        mappings: PathMappings::new(
            settings
                .path_mappings
                .iter()
                .flatten()
                .map(|(deployed, local)| (PathBuf::from(deployed), resolve(local))),
        ),
        folder,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use nginx_conf_lang::db::Version;

    use super::*;

    /// A temporary tree with the given files, each `(relative path, contents)`.
    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    /// The settings file `lookup` finds for directory `dir` of the tree at `root`.
    fn found(lookup: &mut Lookup, root: &Path, dir: &str) -> Option<PathBuf> {
        lookup
            .settings_for(&root.join(dir))
            .map(|(path, _)| path.to_path_buf())
    }

    #[test]
    fn editor_paths_resolve_against_the_folder() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "roots": ["deploy/nginx.conf", "${workspaceFolder}/b/nginx.conf", "/abs/nginx.conf"],
            "pathMappings": { "/etc/nginx": "${workspaceFolder}/deploy" },
        }))
        .unwrap();
        let found = scope(Path::new("/w"), true, &settings);
        assert_eq!(
            found.roots.unwrap(),
            [
                PathBuf::from("/w/deploy/nginx.conf"),
                PathBuf::from("/w/b/nginx.conf"),
                PathBuf::from("/abs/nginx.conf"),
            ]
        );
        assert_eq!(
            found.mappings.apply(Path::new("/etc/nginx/a.conf")),
            (PathBuf::from("/w/deploy/a.conf"), true)
        );
        // An empty list discovers, like an unset one.
        let empty: Settings = serde_json::from_value(serde_json::json!({ "roots": [] })).unwrap();
        assert!(scope(Path::new("/w"), true, &empty).roots.is_none());
    }

    #[test]
    fn the_nearest_file_is_found() {
        let root = tree(&[
            (".git/HEAD", ""),
            ("nginx-conf.json", "{}"),
            ("a/nginx-conf.json", "{}"),
            ("a/b/c/site.conf", ""),
            ("d/e/site.conf", ""),
            // A directory named like the file is not it.
            ("f/nginx-conf.json/x", ""),
        ]);
        let at = |p: &str| Some(root.path().join(p));
        let mut lookup = Lookup::default();
        assert_eq!(found(&mut lookup, root.path(), "a/b/c"), at("a/nginx-conf.json"));
        assert_eq!(found(&mut lookup, root.path(), "a"), at("a/nginx-conf.json"));
        assert_eq!(found(&mut lookup, root.path(), "d/e"), at("nginx-conf.json"));
        assert_eq!(found(&mut lookup, root.path(), "f"), at("nginx-conf.json"));
    }

    #[test]
    fn the_walk_stops_at_the_git_root() {
        // A file above the repository is not used; one in the repository's root is.
        let root = tree(&[
            ("nginx-conf.json", "{}"),
            ("repo/.git/HEAD", ""),
            ("repo/conf/site.conf", ""),
            ("repo2/.git/HEAD", ""),
            ("repo2/nginx-conf.json", "{}"),
            ("repo2/conf/site.conf", ""),
            // A worktree: `.git` is a file.
            ("worktree/.git", "gitdir: elsewhere"),
            ("worktree/conf/site.conf", ""),
        ]);
        let mut lookup = Lookup::default();
        assert_eq!(found(&mut lookup, root.path(), "repo/conf"), None);
        assert_eq!(found(&mut lookup, root.path(), "worktree/conf"), None);
        assert_eq!(
            found(&mut lookup, root.path(), "repo2/conf"),
            Some(root.path().join("repo2/nginx-conf.json"))
        );
    }

    #[test]
    fn lookup_caches_directories_and_files() {
        let root = tree(&[
            (".git/HEAD", ""),
            ("nginx-conf.json", r#"{ "version": "1.26", "roots": ["nginx.conf"] }"#),
            ("sites/a/x.conf", ""),
            ("sites/b/y.conf", ""),
        ]);
        let at = |p: &str| root.path().join(p);
        let mut lookup = Lookup::default();
        let (path, loaded) = lookup.settings_for(&at("sites/a")).unwrap();
        assert_eq!(path, at("nginx-conf.json"));
        let settings = loaded.as_ref().unwrap().file.settings.clone().unwrap();
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
        // Relative paths resolve against the file's directory.
        let expected = at("nginx.conf").to_string_lossy().into_owned();
        assert_eq!(settings.roots, Some(vec![expected]));

        // Every directory on the way up is cached, so a change on disk is not seen again.
        assert!(lookup.dirs.contains_key(&at("sites")));
        assert!(lookup.dirs.contains_key(root.path()));
        fs::write(at("sites/nginx-conf.json"), "{}").unwrap();
        fs::write(at("nginx-conf.json"), "not json").unwrap();
        let (path, loaded) = lookup.settings_for(&at("sites/b")).unwrap();
        assert_eq!(path, at("nginx-conf.json"));
        assert!(loaded.as_ref().unwrap().file.settings.is_some());
    }

    #[test]
    fn lookup_reports_invalid_and_unreadable_files() {
        let root = tree(&[
            ("bad/.git/HEAD", ""),
            ("bad/nginx-conf.json", r#"{ "roots": "nginx.conf" }"#),
            ("binary/.git/HEAD", ""),
            ("binary/nginx-conf.json", ""),
        ]);
        fs::write(root.path().join("binary/nginx-conf.json"), [0xff_u8, 0xfe]).unwrap();
        let mut lookup = Lookup::default();
        let (_, bad) = lookup.settings_for(&root.path().join("bad")).unwrap();
        let bad = bad.as_ref().unwrap();
        assert_eq!(bad.file.settings, None);
        assert_eq!(bad.file.problems.len(), 1);
        let (_, binary) = lookup.settings_for(&root.path().join("binary")).unwrap();
        assert!(binary.as_ref().unwrap_err().contains("can't read"));
    }
}
