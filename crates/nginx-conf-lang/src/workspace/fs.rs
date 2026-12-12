//! The file system the workspace model reads, behind a trait so tests run on in-memory trees.
//!
//! The binary implements [`FileSystem`] on the real disk (with the `ignore` crate for the scan);
//! [`MemoryFs`] is the in-memory tree the tests use.

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

/// What a path names, links followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

/// What the workspace model reads from disk. Paths are absolute.
pub trait FileSystem {
    /// The text of a file. Not UTF-8 is an [`io::ErrorKind::InvalidData`] error.
    ///
    /// # Errors
    ///
    /// When the file can't be read.
    fn read(&self, path: &Path) -> io::Result<String>;

    /// What `path` is, or `None` if nothing is there.
    fn kind(&self, path: &Path) -> Option<Kind>;

    /// The names in a directory, in no particular order.
    ///
    /// # Errors
    ///
    /// When the directory can't be listed.
    fn list(&self, dir: &Path) -> io::Result<Vec<String>>;

    /// The path with links resolved, or `path` itself when that fails. Files are known by it, so
    /// `sites-enabled/site`, a link into `sites-available/`, is one file under both names.
    fn canonicalize(&self, path: &Path) -> PathBuf;

    /// Every file named `nginx.conf` under `folder`, skipping what `.gitignore` files ignore and
    /// any `node_modules`, `target` or `.git` directory (`workspace-model.md`, "Roots").
    fn scan(&self, folder: &Path) -> Vec<PathBuf>;
}

/// Directories the scan for roots never enters.
pub const SKIPPED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// The name of a root found by the scan or the walk up.
pub const ROOT_NAME: &str = "nginx.conf";

/// `path` with `.` dropped and `..` applied, without touching any file system.
#[must_use]
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    out.push(component);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// An in-memory tree of files and links, for tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryFs {
    files: BTreeMap<PathBuf, String>,
    links: BTreeMap<PathBuf, PathBuf>,
}

impl MemoryFs {
    #[must_use]
    pub fn new() -> Self { Self::default() }

    /// Adds a file, and with it its directories.
    pub fn file(&mut self, path: impl AsRef<Path>, text: impl Into<String>) -> &mut Self {
        self.files.insert(normalize(path.as_ref()), text.into());
        self
    }

    /// Removes a file.
    pub fn remove(&mut self, path: impl AsRef<Path>) -> &mut Self {
        self.files.remove(&normalize(path.as_ref()));
        self
    }

    /// Adds a link at `path` to `target` (absolute, or relative to the link's directory).
    pub fn link(&mut self, path: impl AsRef<Path>, target: impl AsRef<Path>) -> &mut Self {
        let path = normalize(path.as_ref());
        let target = match path.parent() {
            Some(dir) => normalize(&dir.join(target)),
            None => normalize(target.as_ref()),
        };
        self.links.insert(path, target);
        self
    }

    /// `path` with every link in it resolved, at most 40 deep like the kernel.
    fn resolve(&self, path: &Path) -> PathBuf {
        let mut path = normalize(path);
        for _ in 0..40_u8 {
            let mut out = PathBuf::new();
            let mut changed = false;
            let mut components = path.components();
            for component in components.by_ref() {
                out.push(component);
                if let Some(target) = self.links.get(&out) {
                    out.clone_from(target);
                    changed = true;
                    break;
                }
            }
            if !changed {
                return out;
            }
            out.extend(components);
            path = normalize(&out);
        }
        path
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.files.keys().any(|f| f.starts_with(path) && f != path)
            || self.links.keys().any(|l| l.starts_with(path) && l != path)
    }
}

impl FileSystem for MemoryFs {
    fn read(&self, path: &Path) -> io::Result<String> {
        let path = self.resolve(path);
        self.files.get(&path).cloned().ok_or_else(|| {
            if self.is_dir(&path) {
                io::Error::other("Is a directory")
            } else {
                io::Error::from(io::ErrorKind::NotFound)
            }
        })
    }

    fn kind(&self, path: &Path) -> Option<Kind> {
        let path = self.resolve(path);
        if self.files.contains_key(&path) {
            Some(Kind::File)
        } else if self.is_dir(&path) {
            Some(Kind::Dir)
        } else {
            None
        }
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        let dir = self.resolve(dir);
        if !self.is_dir(&dir) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let mut names: Vec<String> = self
            .files
            .keys()
            .chain(self.links.keys())
            .filter_map(|path| path.strip_prefix(&dir).ok())
            .filter_map(|rest| rest.components().next())
            .map(|first| first.as_os_str().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn canonicalize(&self, path: &Path) -> PathBuf { self.resolve(path) }

    /// No `.gitignore` support: the tree has only the files a test puts in it.
    fn scan(&self, folder: &Path) -> Vec<PathBuf> {
        let folder = normalize(folder);
        self.files
            .keys()
            .filter(|path| path.starts_with(&folder))
            .filter(|path| path.file_name().is_some_and(|n| n == ROOT_NAME))
            .filter(|path| {
                !path
                    .strip_prefix(&folder)
                    .unwrap_or(path)
                    .components()
                    .any(|c| SKIPPED_DIRS.iter().any(|s| c.as_os_str() == *s))
            })
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_fs_files_dirs_and_links() {
        let mut fs = MemoryFs::new();
        fs.file("/etc/nginx/nginx.conf", "events {}")
            .file("/etc/nginx/sites-available/site", "server {}")
            .link("/etc/nginx/sites-enabled/site", "../sites-available/site")
            .file("/etc/nginx/node_modules/nginx.conf", "")
            .file("/etc/nginx/sub/nginx.conf", "");
        assert_eq!(fs.kind(Path::new("/etc/nginx")), Some(Kind::Dir));
        assert_eq!(fs.kind(Path::new("/etc/nginx/sites-enabled/site")), Some(Kind::File));
        assert_eq!(fs.kind(Path::new("/etc/nope")), None);
        assert_eq!(
            fs.read(Path::new("/etc/nginx/sites-enabled/site")).unwrap(),
            "server {}"
        );
        assert_eq!(
            fs.canonicalize(Path::new("/etc/nginx/sites-enabled/./site")),
            Path::new("/etc/nginx/sites-available/site")
        );
        assert_eq!(
            fs.list(Path::new("/etc/nginx")).unwrap(),
            [
                "nginx.conf",
                "node_modules",
                "sites-available",
                "sites-enabled",
                "sub"
            ]
        );
        assert_eq!(
            fs.scan(Path::new("/etc")),
            [
                Path::new("/etc/nginx/nginx.conf"),
                Path::new("/etc/nginx/sub/nginx.conf")
            ]
        );
    }

    #[test]
    fn normalize_is_lexical() {
        assert_eq!(normalize(Path::new("/a/./b/../c")), Path::new("/a/c"));
        assert_eq!(normalize(Path::new("/../a")), Path::new("/a"));
    }
}
