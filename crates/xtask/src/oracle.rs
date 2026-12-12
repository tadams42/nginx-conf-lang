//! `cargo xtask oracle`: checks oracle cases against a real `nginx -t`.
//!
//! The case file format is described in `tests/oracle/README.md`. The offline reader of the same
//! files is `crates/nginx-conf-lang/tests/oracle.rs`, and the two must agree on the format and on
//! [`input_hash`].

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{fs, thread};

use anyhow::{Context as _, Result, bail, ensure};
use toml_edit::{Array, DocumentMut, Item, Table, value};

/// Where the configs are written inside the container. Messages mentioning it are normalised.
const CONTAINER_DIR: &str = "/oracle";
/// Heredoc delimiter used to feed configs to the container's shell.
const HEREDOC_END: &str = "__NGINX_CONF_ORACLE_END__";

/// Runs every case in `files` (default: all of `tests/oracle/*.toml`) and records the results.
///
/// Returns `Ok(false)` if any recorded result disagrees with its case's `expect`.
pub fn run(root: &Path, files: &[PathBuf]) -> Result<bool> {
    let files = if files.is_empty() {
        case_files(&root.join("tests/oracle"))?
    } else {
        files.to_vec()
    };
    ensure!(!files.is_empty(), "no oracle case files found");

    let mut docs = Vec::new();
    let mut jobs = Vec::new();
    for (file_idx, path) in files.iter().enumerate() {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let doc: DocumentMut = text
            .parse()
            .with_context(|| format!("parsing {}", path.display()))?;
        for (case_idx, case) in read_cases(&doc)
            .with_context(|| path.display().to_string())?
            .into_iter()
            .enumerate()
        {
            jobs.push(Job {
                file_idx,
                case_idx,
                case,
            });
        }
        docs.push(doc);
    }

    let mut by_image: BTreeMap<String, Vec<&Job>> = BTreeMap::new();
    for job in &jobs {
        by_image
            .entry(job.case.image.clone())
            .or_default()
            .push(job);
    }

    let mut agree = true;
    for (image, jobs) in by_image {
        eprintln!("{image}: {} case(s)", jobs.len());
        let batch = run_batch(&image, &jobs)?;
        for (job, outcome) in jobs.iter().zip(batch.outcomes) {
            let status = if outcome.exit_code == 0_i32 {
                "ok"
            } else {
                "error"
            };
            if status != job.case.expect {
                agree = false;
                eprintln!(
                    "MISMATCH {}: {:?} expects {}, nginx says {status}: {:?}",
                    files[job.file_idx].display(),
                    job.case.name,
                    job.case.expect,
                    outcome.messages,
                );
            }
            let recorded = recorded_table(&job.case, &batch.version, status, &outcome.messages);
            let cases = docs[job.file_idx]["case"]
                .as_array_of_tables_mut()
                .context("`case` is not an array of tables")?;
            let table = cases
                .get_mut(job.case_idx)
                .context("case index out of range")?;
            table.insert("recorded", Item::Table(recorded));
        }
    }

    for (path, doc) in files.iter().zip(&docs) {
        fs::write(path, doc.to_string()).with_context(|| format!("writing {}", path.display()))?;
    }
    eprintln!("recorded {} case(s) in {} file(s)", jobs.len(), files.len());
    Ok(agree)
}

/// One case, with its defaults resolved.
#[derive(Debug)]
struct Case {
    name:    String,
    context: String,
    snippet: String,
    expect:  String,
    image:   String,
    /// More files next to the config, by path relative to its directory (the prefix).
    files:   BTreeMap<String, String>,
}

#[derive(Debug)]
struct Job {
    file_idx: usize,
    case_idx: usize,
    case:     Case,
}

#[derive(Debug)]
struct Outcome {
    exit_code: i32,
    messages:  Vec<String>,
}

#[derive(Debug)]
struct Batch {
    /// `nginx -v` of the image, e.g. `nginx/1.30.9`.
    version:  String,
    outcomes: Vec<Outcome>,
}

fn case_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_cases(doc: &DocumentMut) -> Result<Vec<Case>> {
    let default_image = image(doc.as_table())?;
    let Some(cases) = doc.get("case") else {
        return Ok(Vec::new());
    };
    let cases = cases
        .as_array_of_tables()
        .context("`case` must be an array of tables")?;
    let mut out = Vec::new();
    for table in cases {
        let name = string(table, "name")?.context("case without `name`")?;
        let read = || -> Result<Case> {
            let context = string(table, "context")?.context("missing `context`")?;
            wrapper(&context)?;
            let snippet = string(table, "snippet")?.context("missing `snippet`")?;
            ensure!(
                !snippet.lines().any(|line| line == HEREDOC_END),
                "snippet contains the line {HEREDOC_END}"
            );
            let expect = string(table, "expect")?.context("missing `expect`")?;
            ensure!(
                expect == "ok" || expect == "error",
                "`expect` must be \"ok\" or \"error\""
            );
            let image = image(table)?
                .or_else(|| default_image.clone())
                .context("no `nginx` or `openresty` version, neither in the case nor at the top")?;
            let files = files(table)?;
            for (path, text) in &files {
                ensure!(
                    !path.is_empty()
                        && !path.starts_with('/')
                        && path
                            .split('/')
                            .all(|part| !part.is_empty() && part != "." && part != ".."),
                    "`files` path {path:?} must be relative, without `.` or `..`"
                );
                ensure!(
                    !text.lines().any(|line| line == HEREDOC_END),
                    "file {path:?} contains the line {HEREDOC_END}"
                );
            }
            Ok(Case {
                name: name.clone(),
                context,
                snippet,
                expect,
                image,
                files,
            })
        };
        out.push(read().with_context(|| format!("case {name:?}"))?);
    }
    Ok(out)
}

fn string(table: &Table, key: &str) -> Result<Option<String>> {
    table
        .get(key)
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .with_context(|| format!("`{key}` must be a string"))
        })
        .transpose()
}

/// A case's `files` table: path relative to the config's directory → text.
fn files(table: &Table) -> Result<BTreeMap<String, String>> {
    let Some(item) = table.get("files") else {
        return Ok(BTreeMap::new());
    };
    let files = item
        .as_table_like()
        .context("`files` must be a table of path = text")?;
    files
        .iter()
        .map(|(path, text)| {
            let text = text
                .as_str()
                .with_context(|| format!("`files.{path}` must be a string"))?;
            Ok((path.to_owned(), text.to_owned()))
        })
        .collect()
}

/// The Docker image named by a table's `nginx` or `openresty` key.
fn image(table: &Table) -> Result<Option<String>> {
    match (string(table, "nginx")?, string(table, "openresty")?) {
        (Some(_), Some(_)) => bail!("give `nginx` or `openresty`, not both"),
        (Some(version), None) => Ok(Some(format!("nginx:{version}-alpine"))),
        (None, Some(version)) => Ok(Some(format!("openresty/openresty:{version}-alpine"))),
        (None, None) => Ok(None),
    }
}

/// The lines put before and after a snippet so it lands in `context`.
///
/// The prefix is always exactly one line, so snippet line `n` is config line `n + 1`.
fn wrapper(context: &str) -> Result<(&'static str, &'static str)> {
    Ok(match context {
        "main" => ("events {}", ""),
        "events" => ("events {", "}"),
        "http" => ("events {} http {", "}"),
        "server" => ("events {} http { server {", "} }"),
        "location" => ("events {} http { server { location / {", "} } }"),
        "if" => ("events {} http { server { location / { if ($uri) {", "} } } }"),
        "if-in-server" => ("events {} http { server { if ($uri) {", "} } }"),
        "limit-except" => ("events {} http { server { location / { limit_except GET {", "} } } }"),
        "upstream" => ("events {} http { upstream oracle { server 127.0.0.1:9;", "} }"),
        "stream" => ("events {} stream {", "}"),
        "stream-server" => ("events {} stream { server { listen 127.0.0.1:9;", "} }"),
        "mail" => ("events {} mail {", "}"),
        "js-main" => {
            (
                "load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {}",
                "",
            )
        }
        "js-http" => {
            (
                "load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {} http {",
                "}",
            )
        }
        "js-stream" => {
            (
                "load_module modules/ngx_http_js_module.so; load_module modules/ngx_stream_js_module.so; events {} stream {",
                "}",
            )
        }
        "acme-issuer" => {
            (
                "load_module modules/ngx_http_acme_module.so; events {} http { resolver 127.0.0.1; \
                 acme_issuer oracle { uri https://127.0.0.1/;",
                "} }",
            )
        }
        "mail-server" => {
            (
                "events {} mail { server { listen 127.0.0.1:9; protocol smtp; auth_http 127.0.0.1:9;",
                "} }",
            )
        }
        other => bail!("unknown context {other:?}"),
    })
}

/// The full config for a case. The snippet always sits on lines of its own, so a trailing comment
/// in it can't swallow the wrapper's closing braces.
fn config(case: &Case) -> Result<String> {
    let (prefix, suffix) = wrapper(&case.context)?;
    let snippet = case.snippet.strip_suffix('\n').unwrap_or(&case.snippet);
    Ok(format!("{prefix}\n{snippet}\n{suffix}\n"))
}

/// Runs all jobs for one image in a single container.
fn run_batch(image: &str, jobs: &[&Job]) -> Result<Batch> {
    let mut script = format!("set -u\nmkdir -p {CONTAINER_DIR}\n");
    for (i, job) in jobs.iter().enumerate() {
        let config = config(&job.case)?;
        let path = config_path(i, &job.case);
        if !job.case.files.is_empty() {
            writeln!(script, "mkdir -p {CONTAINER_DIR}/{i}")?;
        }
        for (file, text) in &job.case.files {
            let file = format!("{CONTAINER_DIR}/{i}/{file}");
            if let Some((dir, _)) = file.rsplit_once('/') {
                writeln!(script, "mkdir -p '{dir}'")?;
            }
            write!(script, "cat > '{file}' <<'{HEREDOC_END}'\n{text}")?;
            if !text.ends_with('\n') {
                script.push('\n');
            }
            writeln!(script, "{HEREDOC_END}")?;
        }
        write!(script, "cat > {path} <<'{HEREDOC_END}'\n{config}{HEREDOC_END}\n")?;
    }
    script.push_str("printf '@@@version %s\\n' \"$(nginx -v 2>&1)\"\n");
    writeln!(script, "for i in $(seq 0 {}); do", jobs.len().saturating_sub(1))?;
    writeln!(script, "  printf '@@@case %s\\n' \"$i\"")?;
    writeln!(
        script,
        "  conf={CONTAINER_DIR}/\"$i\".conf; [ -d {CONTAINER_DIR}/\"$i\" ] && \
         conf={CONTAINER_DIR}/\"$i\"/nginx.conf"
    )?;
    writeln!(script, "  nginx -t -q -e /dev/null -c \"$conf\" 2>&1")?;
    script.push_str("  printf '@@@exit %s\\n' \"$?\"\ndone\n");

    let mut child = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-i",
            "--network",
            "none",
            "--entrypoint",
            "sh",
            image,
            "-s",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("starting `docker run` (is Docker installed and running?)")?;
    let mut stdin = child.stdin.take().context("no stdin for docker")?;
    let writer = thread::spawn(move || stdin.write_all(script.as_bytes()));
    let output = child.wait_with_output().context("waiting for docker")?;
    writer
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .context("writing the script to docker")?;
    ensure!(
        output.status.success(),
        "`docker run {image}` failed: {}",
        output.status
    );

    let batch = parse_output(&String::from_utf8_lossy(&output.stdout), jobs)?;
    ensure!(
        batch.outcomes.len() == jobs.len(),
        "{image}: expected {} results, got {}",
        jobs.len(),
        batch.outcomes.len()
    );
    Ok(batch)
}

fn parse_output(stdout: &str, jobs: &[&Job]) -> Result<Batch> {
    let mut version = None;
    let mut outcomes = Vec::new();
    let mut messages = Vec::new();
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("@@@version ") {
            version = Some(v.strip_prefix("nginx version: ").unwrap_or(v).to_owned());
        } else if line.starts_with("@@@case ") {
            messages.clear();
        } else if let Some(code) = line.strip_prefix("@@@exit ") {
            let exit_code = code
                .parse()
                .with_context(|| format!("bad exit code {code:?}"))?;
            outcomes.push(Outcome {
                exit_code,
                messages: std::mem::take(&mut messages),
            });
        } else {
            let i = outcomes.len();
            let job = jobs.get(i).context("more results than cases")?;
            if let Some(message) = normalise(line, i, &job.case) {
                messages.push(message);
            }
        }
    }
    Ok(Batch {
        version: version.context("no nginx version in the output")?,
        outcomes,
    })
}

/// Where case `index`'s config is written: `/oracle/3.conf`, or `/oracle/3/nginx.conf` for a
/// case with more files, so the directory holding them is the config's own.
fn config_path(index: usize, case: &Case) -> String {
    if case.files.is_empty() {
        format!("{CONTAINER_DIR}/{index}.conf")
    } else {
        format!("{CONTAINER_DIR}/{index}/nginx.conf")
    }
}

/// Turns `nginx: [emerg] unexpected "b" in /oracle/3.conf:2` into
/// `[emerg] unexpected "b" at snippet line 1`. Drops the summary lines of `nginx -t`. In a case
/// with more files, their directory becomes `<prefix>`: `open() "<prefix>/b.conf" failed ... in
/// <prefix>/conf.d/a.conf:1`.
fn normalise(line: &str, index: usize, case: &Case) -> Option<String> {
    let line = line.strip_prefix("nginx: ").unwrap_or(line);
    if line.starts_with("configuration file ") {
        return None;
    }
    let path = format!(" in {}:", config_path(index, case));
    let Some((message, line_no)) = line.split_once(&path) else {
        if case.files.is_empty() {
            return Some(line.to_owned());
        }
        return Some(line.replace(&format!("{CONTAINER_DIR}/{index}/"), "<prefix>/"));
    };
    let message = if case.files.is_empty() {
        message.to_owned()
    } else {
        message.replace(&format!("{CONTAINER_DIR}/{index}/"), "<prefix>/")
    };
    let snippet = &case.snippet;
    let Ok(line_no) = line_no.trim().parse::<usize>() else {
        return Some(line.to_owned());
    };
    let snippet_lines = snippet.lines().count().max(1);
    let at = match line_no.checked_sub(1) {
        Some(n) if (1..=snippet_lines).contains(&n) => format!("at snippet line {n}"),
        Some(0) | None => "in the wrapper before the snippet".to_owned(),
        Some(_) => "in the wrapper after the snippet".to_owned(),
    };
    Some(format!("{message} {at}"))
}

fn recorded_table(case: &Case, version: &str, status: &str, messages: &[String]) -> Table {
    let mut table = Table::new();
    table.insert(
        "input",
        value(input_hash(
            &case.image,
            &case.context,
            &hashed_input(&case.snippet, &case.files),
        )),
    );
    table.insert("version", value(version));
    table.insert("status", value(status));
    let mut list = Array::new();
    for message in messages {
        list.push(message.as_str());
    }
    table.insert("messages", value(list));
    table
}

/// The snippet, followed by the case's other files if it has any. Without files it is the snippet
/// alone, so cases without them keep their fingerprints. Must match the copy in
/// `crates/nginx-conf-lang/tests/oracle.rs`.
fn hashed_input(snippet: &str, files: &BTreeMap<String, String>) -> String {
    let mut input = snippet.to_owned();
    for (path, text) in files {
        input.push_str("\n\0file ");
        input.push_str(path);
        input.push('\n');
        input.push_str(text);
    }
    input
}

/// Fingerprint of what a recorded result depends on, so the offline test can tell a stale
/// recording from a current one. FNV-1a, 64 bit: stable across Rust versions, unlike
/// `DefaultHasher`. Must match the copy in `crates/nginx-conf-lang/tests/oracle.rs`.
fn input_hash(image: &str, context: &str, snippet: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in [image, context, snippet].join("\n").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(context: &str, snippet: &str) -> Case {
        Case {
            name:    "t".to_owned(),
            context: context.to_owned(),
            snippet: snippet.to_owned(),
            expect:  "ok".to_owned(),
            image:   "nginx:1.30-alpine".to_owned(),
            files:   BTreeMap::new(),
        }
    }

    #[test]
    fn config_puts_snippet_on_its_own_lines() {
        let http = config(&case("http", "a 1; # comment")).unwrap();
        assert_eq!(http, "events {} http {\na 1; # comment\n}\n");
        let main = config(&case("main", "a 1;\nb 2;\n")).unwrap();
        assert_eq!(main, "events {}\na 1;\nb 2;\n\n");
    }

    #[test]
    fn unknown_context_is_an_error() {
        assert!(config(&case("nope", "")).is_err());
    }

    #[test]
    fn normalise_rebases_line_numbers() {
        let case = case("http", "a\nb");
        let n = |line| normalise(line, 3, &case);
        assert_eq!(
            n("nginx: [emerg] unexpected \"b\" in /oracle/3.conf:3").as_deref(),
            Some("[emerg] unexpected \"b\" at snippet line 2")
        );
        assert_eq!(
            n("nginx: [emerg] unexpected end of file in /oracle/3.conf:4").as_deref(),
            Some("[emerg] unexpected end of file in the wrapper after the snippet")
        );
        assert_eq!(n("nginx: configuration file /oracle/3.conf test failed"), None);
    }

    #[test]
    fn normalise_names_other_files_by_the_prefix() {
        let mut case = case("http", "include a.conf;");
        case.files
            .insert("a.conf".to_owned(), "include b.conf;".to_owned());
        assert_eq!(
            normalise(
                "nginx: [emerg] open() \"/oracle/3/b.conf\" failed (2: No such file or directory) \
                 in /oracle/3/a.conf:1",
                3,
                &case
            )
            .as_deref(),
            Some(
                "[emerg] open() \"<prefix>/b.conf\" failed (2: No such file or directory) in <prefix>/a.conf:1"
            )
        );
        assert_eq!(
            normalise("nginx: [emerg] x in /oracle/3/nginx.conf:2", 3, &case).as_deref(),
            Some("[emerg] x at snippet line 1")
        );
    }

    #[test]
    fn files_change_the_fingerprint_only_when_there_are_some() {
        assert_eq!(hashed_input("a;", &BTreeMap::new()), "a;");
        let files = BTreeMap::from([("b".to_owned(), "c;".to_owned())]);
        assert_eq!(hashed_input("a;", &files), "a;\n\0file b\nc;");
    }

    #[test]
    fn input_hash_is_stable() {
        // A change here invalidates every committed recording.
        assert_eq!(input_hash("nginx:1.30-alpine", "http", "a;"), "9be7d4657a206d8d");
    }
}
