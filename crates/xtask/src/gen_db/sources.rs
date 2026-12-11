//! The git repositories `gen-db` reads, kept as bare clones in a cache directory.
//!
//! Everything is read straight from git objects (`git ls-tree`, `git cat-file --batch`), so no
//! checkout is needed and every release tag of nginx can be read without switching branches.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{Context as _, Result, bail, ensure};

/// A bare clone of a remote repository.
pub struct Repo {
    git_dir: PathBuf,
    reader:  Option<BlobReader>,
}

impl Repo {
    /// Opens the clone of `url` at `cache/name`, cloning it first if it is missing. With `fetch`,
    /// an existing clone is brought up to date. `shallow` clones and fetches only the newest commit
    /// of the default branch.
    pub fn open(
        cache: &Path, name: &str, url: &'static str, shallow: bool, fetch: bool,
    ) -> Result<Self> {
        let git_dir = cache.join(name);
        if git_dir.exists() {
            if fetch {
                eprintln!("fetching {url}");
                let mut args = vec!["fetch", "--quiet", "--prune", "--force"];
                if shallow {
                    args.extend(["--depth", "1", "origin", "+HEAD:refs/heads/fetched"]);
                } else {
                    args.extend(["--tags", "origin", "+refs/heads/*:refs/heads/*"]);
                }
                git(&git_dir, &args)?;
                if shallow {
                    // A bare clone's HEAD names the default branch. Point it at what was fetched.
                    let head = git(&git_dir, &["symbolic-ref", "HEAD"])?;
                    git(&git_dir, &["update-ref", head.trim(), "refs/heads/fetched"])?;
                }
            }
        } else {
            eprintln!("cloning {url}");
            std::fs::create_dir_all(cache)
                .with_context(|| format!("creating {}", cache.display()))?;
            let target = git_dir.to_string_lossy().into_owned();
            let mut args = vec!["clone", "--quiet", "--bare"];
            if shallow {
                args.extend(["--depth", "1"]);
            }
            args.extend([url, target.as_str()]);
            git(cache, &args)?;
        }
        Ok(Self {
            git_dir,
            reader: None,
        })
    }

    /// Full object id of `rev`.
    pub fn rev_parse(&self, rev: &str) -> Result<String> {
        Ok(git(&self.git_dir, &["rev-parse", &format!("{rev}^{{commit}}")])?
            .trim()
            .to_owned())
    }

    /// Every tag name.
    pub fn tags(&self) -> Result<Vec<String>> {
        Ok(git(&self.git_dir, &["tag", "--list"])?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// `(blob id, path)` of every file under `dir` in `rev`.
    pub fn files(&self, rev: &str, dir: &str) -> Result<Vec<(String, String)>> {
        let out = git(&self.git_dir, &["ls-tree", "-r", "--full-tree", rev, "--", dir])?;
        let mut files = Vec::new();
        for line in out.lines() {
            // "<mode> blob <id>\t<path>"
            let Some((meta, path)) = line.split_once('\t') else {
                continue;
            };
            let mut meta = meta.split_whitespace();
            if let (Some(_), Some("blob"), Some(id)) = (meta.next(), meta.next(), meta.next()) {
                files.push((id.to_owned(), path.to_owned()));
            }
        }
        Ok(files)
    }

    /// Contents of the blob `id`, decoded lossily as UTF-8.
    pub fn blob(&mut self, id: &str) -> Result<String> {
        let reader = match &mut self.reader {
            Some(reader) => reader,
            None => self.reader.insert(BlobReader::spawn(&self.git_dir)?),
        };
        reader.read(id)
    }
}

/// A running `git cat-file --batch`.
struct BlobReader {
    child:  Child,
    stdin:  ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl BlobReader {
    fn spawn(git_dir: &Path) -> Result<Self> {
        let mut child = Command::new("git")
            .arg("--git-dir")
            .arg(git_dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("starting git cat-file")?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            bail!("git cat-file has no pipes");
        };
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    fn read(&mut self, id: &str) -> Result<String> {
        writeln!(self.stdin, "{id}")?;
        self.stdin.flush()?;
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        // "<id> blob <size>"
        let size: usize = header
            .split_whitespace()
            .nth(2)
            .and_then(|s| s.parse().ok())
            .with_context(|| format!("git cat-file: unexpected reply {header:?} for {id}"))?;
        let mut buf = vec![0_u8; size + 1];
        self.stdout.read_exact(&mut buf)?;
        buf.pop(); // the newline after the contents
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

impl Drop for BlobReader {
    fn drop(&mut self) {
        // Closing stdin ends the process; its exit status doesn't matter.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// Runs `git` in `dir` (a git directory or any directory) and returns its stdout.
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}
