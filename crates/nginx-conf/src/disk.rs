//! The real disk behind the library's [`FileSystem`]. The scan for roots walks with the `ignore`
//! crate, and its results are cached per folder until [`Disk::forget_scans`], since it is the one
//! slow call and the workspace is rebuilt after every edit.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use nginx_conf_lang::workspace::fs::{FileSystem, Kind, ROOT_NAME, SKIPPED_DIRS};

#[derive(Debug, Default)]
pub struct Disk {
    scans: RefCell<HashMap<PathBuf, Vec<PathBuf>>>,
}

impl Disk {
    /// Scans every folder again when it is next asked for.
    pub fn forget_scans(&self) { self.scans.borrow_mut().clear(); }
}

impl FileSystem for Disk {
    fn read(&self, path: &Path) -> io::Result<String> {
        let bytes = std::fs::read(path)?;
        String::from_utf8(bytes)
            .map_err(|_not_utf8| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
    }

    fn kind(&self, path: &Path) -> Option<Kind> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(if metadata.is_dir() {
            Kind::Dir
        } else {
            Kind::File
        })
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        std::fs::read_dir(dir)?
            .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    fn canonicalize(&self, path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_missing| path.to_path_buf())
    }

    /// `.gitignore` files count whether or not the folder is a git repository; hidden files and
    /// directories are looked in, except `.git`. A link to a file counts, a link to a directory is
    /// not followed.
    fn scan(&self, folder: &Path) -> Vec<PathBuf> {
        if let Some(found) = self.scans.borrow().get(folder) {
            return found.clone();
        }
        let found: Vec<PathBuf> = files(folder)
            .into_iter()
            .filter(|path| path.file_name().is_some_and(|name| name == ROOT_NAME))
            .collect();
        self.scans
            .borrow_mut()
            .insert(folder.to_path_buf(), found.clone());
        found
    }
}

/// Every file under `folder` the scan for roots looks at, sorted: `.gitignore` files count
/// whether or not the folder is a git repository; hidden files and directories are looked in,
/// except `.git`. A link to a file counts, a link to a directory is not followed.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let walk = WalkBuilder::new(folder)
        .hidden(false)
        .require_git(false)
        .git_global(false)
        .filter_entry(|entry| {
            !(entry.file_type().is_some_and(|t| t.is_dir())
                && SKIPPED_DIRS.iter().any(|s| entry.file_name() == *s))
        })
        .build();
    let mut found: Vec<PathBuf> = walk
        .filter_map(Result::ok)
        // A link counts when it leads to a file (D69 knows the file by its resolved path, a
        // root's prefix by the link's); links to directories aren't followed, so the walk can't
        // loop.
        .filter(|e| {
            e.file_type()
                .is_some_and(|t| t.is_file() || (t.is_symlink() && e.path().is_file()))
        })
        .map(ignore::DirEntry::into_path)
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_scan_respects_gitignore_and_skips_build_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "nginx.conf",
            "deploy/nginx.conf",
            "ignored/nginx.conf",
            "node_modules/x/nginx.conf",
            "target/nginx.conf",
            ".devcontainer/nginx.conf",
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "events {}\n").unwrap();
        }
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        let found: Vec<PathBuf> = Disk::default()
            .scan(root)
            .into_iter()
            .map(|p| p.strip_prefix(root).unwrap().to_path_buf())
            .collect();
        assert_eq!(
            found,
            [
                PathBuf::from(".devcontainer/nginx.conf"),
                PathBuf::from("deploy/nginx.conf"),
                PathBuf::from("nginx.conf"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_scan_counts_links_to_files_but_follows_no_directory_links() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("deploy")).unwrap();
        fs::write(root.join("deploy/main.conf"), "events {}\n").unwrap();
        fs::create_dir_all(root.join("linked")).unwrap();
        symlink(root.join("deploy/main.conf"), root.join("linked/nginx.conf")).unwrap();
        fs::create_dir_all(root.join("broken")).unwrap();
        symlink(root.join("missing.conf"), root.join("broken/nginx.conf")).unwrap();
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/nginx.conf"), "events {}\n").unwrap();
        symlink(root.join("real"), root.join("dirlink")).unwrap();
        let found: Vec<PathBuf> = Disk::default()
            .scan(root)
            .into_iter()
            .map(|p| p.strip_prefix(root).unwrap().to_path_buf())
            .collect();
        // The root keeps the link's path: its directory is the prefix.
        assert_eq!(
            found,
            [
                PathBuf::from("linked/nginx.conf"),
                PathBuf::from("real/nginx.conf")
            ]
        );
    }
}
