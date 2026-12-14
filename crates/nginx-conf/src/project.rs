//! Finding and loading the project settings file, `nginx-conf-lang.toml` or `nginx-conf-lang.json`
//! (`language-server.md`, "Project settings file"). The library reads the file's text and says
//! which of several in one directory wins; where the file is, and reading it from disk, is decided
//! here.
//!
//! - The language server reads it at the top of each workspace folder, and for a file outside every
//!   folder walks up from the file's directory to the filesystem root (`lsp::project`, which walks
//!   the path and the URI together through [`walk_up`]).
//! - The command line walks up from each file's directory to the enclosing git repository root or
//!   the filesystem root, whichever comes first (D56), caching the answer per directory
//!   ([`Lookup`]).
//!
//! What the settings found make of a directory is the library's
//! [`Scope::new`](nginx_conf_lang::workspace::Scope::new).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use nginx_conf_lang::settings::project::{self, FILE_NAMES, Format, ProjectFile};

/// A settings file read from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub text: String,
    pub file: ProjectFile,
}

/// Reads and checks the settings file at `path`, in the format its extension names. A file that
/// isn't UTF-8 is an I/O error of kind [`io::ErrorKind::InvalidData`], one whose name ends in
/// neither `.toml` nor `.json` one of kind [`io::ErrorKind::InvalidInput`].
pub fn load(path: &Path) -> io::Result<Loaded> {
    let format = Format::of(path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a settings file's name ends in .toml or .json",
        )
    })?;
    let text = std::fs::read_to_string(path)?;
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let file = project::read(&text, dir, format);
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

/// The names of the settings files directory `dir` holds (files, not directories of that name),
/// in the order of [`FILE_NAMES`]: the first is used, every other one is ignored with a warning.
pub fn in_dir(dir: &Path) -> Vec<&'static str> {
    FILE_NAMES
        .into_iter()
        .filter(|name| dir.join(name).is_file())
        .collect()
}

/// The settings file nearest directory `dir`: walking up its ancestors, nearest first, the one
/// used in the first that holds any ([`in_dir`]). `visit` is told of each
/// directory before it is looked in, and says how to go on. Both the command line and the
/// server's walk for files outside every folder go this way.
pub fn walk_up(dir: &Path, mut visit: impl FnMut(&Path) -> Visit) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        let last = match visit(ancestor) {
            Visit::Known(answer) => return answer,
            Visit::Look => false,
            Visit::LookLast => true,
        };
        if let Some(name) = in_dir(ancestor).first() {
            return Some(ancestor.join(name));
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
    fn the_nearest_file_is_found() {
        let root = tree(&[
            (".git/HEAD", ""),
            ("nginx-conf-lang.json", "{}"),
            ("a/nginx-conf-lang.json", "{}"),
            ("a/b/c/site.conf", ""),
            ("d/e/site.conf", ""),
            // A directory named like the file is not it.
            ("f/nginx-conf-lang.json/x", ""),
        ]);
        let at = |p: &str| Some(root.path().join(p));
        let mut lookup = Lookup::default();
        assert_eq!(found(&mut lookup, root.path(), "a/b/c"), at("a/nginx-conf-lang.json"));
        assert_eq!(found(&mut lookup, root.path(), "a"), at("a/nginx-conf-lang.json"));
        assert_eq!(found(&mut lookup, root.path(), "d/e"), at("nginx-conf-lang.json"));
        assert_eq!(found(&mut lookup, root.path(), "f"), at("nginx-conf-lang.json"));
    }

    #[test]
    fn the_walk_stops_at_the_git_root() {
        // A file above the repository is not used; one in the repository's root is.
        let root = tree(&[
            ("nginx-conf-lang.json", "{}"),
            ("repo/.git/HEAD", ""),
            ("repo/conf/site.conf", ""),
            ("repo2/.git/HEAD", ""),
            ("repo2/nginx-conf-lang.json", "{}"),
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
            Some(root.path().join("repo2/nginx-conf-lang.json"))
        );
    }

    #[test]
    fn lookup_caches_directories_and_files() {
        let root = tree(&[
            (".git/HEAD", ""),
            (
                "nginx-conf-lang.json",
                r#"{ "version": "1.26", "roots": ["nginx.conf"] }"#,
            ),
            ("sites/a/x.conf", ""),
            ("sites/b/y.conf", ""),
        ]);
        let at = |p: &str| root.path().join(p);
        let mut lookup = Lookup::default();
        let (path, loaded) = lookup.settings_for(&at("sites/a")).unwrap();
        assert_eq!(path, at("nginx-conf-lang.json"));
        let settings = loaded.as_ref().unwrap().file.settings.clone().unwrap();
        assert_eq!(settings.version, Some(Version::new(1, 26, 0)));
        // Relative paths resolve against the file's directory.
        let expected = at("nginx.conf").to_string_lossy().into_owned();
        assert_eq!(settings.roots, Some(vec![expected]));

        // Every directory on the way up is cached, so a change on disk is not seen again.
        assert!(lookup.dirs.contains_key(&at("sites")));
        assert!(lookup.dirs.contains_key(root.path()));
        fs::write(at("sites/nginx-conf-lang.json"), "{}").unwrap();
        fs::write(at("nginx-conf-lang.json"), "not json").unwrap();
        let (path, loaded) = lookup.settings_for(&at("sites/b")).unwrap();
        assert_eq!(path, at("nginx-conf-lang.json"));
        assert!(loaded.as_ref().unwrap().file.settings.is_some());
    }

    #[test]
    fn lookup_reports_invalid_and_unreadable_files() {
        let root = tree(&[
            ("bad/.git/HEAD", ""),
            ("bad/nginx-conf-lang.json", r#"{ "roots": "nginx.conf" }"#),
            ("binary/.git/HEAD", ""),
            ("binary/nginx-conf-lang.json", ""),
        ]);
        fs::write(root.path().join("binary/nginx-conf-lang.json"), [0xff_u8, 0xfe]).unwrap();
        let mut lookup = Lookup::default();
        let (_, bad) = lookup.settings_for(&root.path().join("bad")).unwrap();
        let bad = bad.as_ref().unwrap();
        assert_eq!(bad.file.settings, None);
        assert_eq!(bad.file.problems.len(), 1);
        let (_, binary) = lookup.settings_for(&root.path().join("binary")).unwrap();
        assert!(binary.as_ref().unwrap_err().contains("can't read"));
    }

    /// In one directory TOML wins over JSON, and the hidden name over the plain one.
    #[test]
    fn the_first_name_in_order_wins() {
        let root = tree(&[
            (".git/HEAD", ""),
            ("nginx-conf-lang.json", r#"{ "version": "1.20" }"#),
            ("nginx-conf-lang.toml", "version = \"1.22\""),
            ("a/nginx-conf-lang.toml", "version = \"1.24\""),
            ("a/.nginx-conf-lang.toml", "version = \"1.26\""),
            ("a/.nginx-conf-lang.json", "{}"),
        ]);
        assert_eq!(in_dir(root.path()), ["nginx-conf-lang.toml", "nginx-conf-lang.json"]);
        assert_eq!(
            in_dir(&root.path().join("a")),
            [
                ".nginx-conf-lang.toml",
                "nginx-conf-lang.toml",
                ".nginx-conf-lang.json"
            ]
        );
        let mut lookup = Lookup::default();
        let (path, loaded) = lookup.settings_for(root.path()).unwrap();
        assert_eq!(path, root.path().join("nginx-conf-lang.toml"));
        let settings = loaded.as_ref().unwrap().file.settings.as_ref().unwrap();
        assert_eq!(settings.version, Some(Version::new(1, 22, 0)));
        let (path, _) = lookup.settings_for(&root.path().join("a")).unwrap();
        assert_eq!(path, root.path().join("a/.nginx-conf-lang.toml"));
    }

    #[test]
    fn load_needs_a_known_extension() {
        let root = tree(&[("settings.yaml", "")]);
        let error = load(&root.path().join("settings.yaml")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
