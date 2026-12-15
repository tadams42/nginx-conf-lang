//! `nginx-conf check` (`cli.md`): the language server's diagnostics without an editor, for CI.
//!
//! The roots are the `--root`s, each a main configuration whatever its name (A113), or else what
//! the editor would find in the current directory: the `roots` setting, then the scan for
//! `nginx.conf` files, in the current directory's scope and in that of each settings file below
//! it (A133). Without `PATH`, every file the roots reach is checked, and nothing else
//! (A112); a `PATH` is checked as the editor checks the file once opened (A122). The
//! diagnostics are the library's ([`Checked::diagnostics`]), so they are the editor's. Errors and
//! warnings are printed, info and hints only when `--deny` asks for them (A111), except what says
//! a root isn't seen whole, which is always printed with the files no root reaches (A121).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use nginx_conf_lang::analysis::context::Place;
use nginx_conf_lang::code::Code;
use nginx_conf_lang::config::checked::Checked;
use nginx_conf_lang::config::diagnostics::Diagnostic;
use nginx_conf_lang::db::{Context, ContextSet, Version, database};
use nginx_conf_lang::settings::{Settings, Severity};
use nginx_conf_lang::text::Lines;
use nginx_conf_lang::workspace::fs::FileSystem as _;
use nginx_conf_lang::workspace::{
    Cache, ContextSource, Origin, ProblemKind, Root, Scope, ScopeKind, Sources as _, Workspace,
    editor_claims, innermost,
};
use serde::Serialize;

use crate::disk::{self, Disk};
use crate::fmt::{Reporter, report_settings_file};
use crate::project::{self, Lookup};

/// Nothing at or above the `--deny` severity.
const EXIT_CLEAN: u8 = 0;
/// Diagnostics at or above the `--deny` severity.
const EXIT_FOUND: u8 = 1;
/// Usage or I/O error.
const EXIT_USAGE: u8 = 2;

/// The options of `nginx-conf check`.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Files to check, each in the context a root reaching it gives, else in its own. Without
    /// any, every file the roots reach is checked.
    #[arg(value_name = "PATH")]
    paths:         Vec<PathBuf>,
    /// A main config file, whatever it holds; roots are then not discovered. Repeatable.
    #[arg(long = "root", value_name = "FILE")]
    roots:         Vec<PathBuf>,
    /// The target nginx version (the `version` setting).
    #[arg(long, value_name = "V")]
    nginx_version: Option<Version>,
    /// A deployed directory and the local one it maps to (the `pathMappings` setting).
    /// Repeatable.
    #[arg(long, value_name = "DEPLOYED=LOCAL")]
    path_mapping:  Vec<String>,
    /// Use this settings file (TOML) instead of looking for .nginx-conf-lang.toml.
    #[arg(long, value_name = "FILE", conflicts_with = "no_config")]
    config:        Option<PathBuf>,
    /// Ignore any settings file.
    #[arg(long)]
    no_config:     bool,
    /// How to print the diagnostics.
    #[arg(long, value_enum, default_value_t = Format::Human)]
    format:        Format,
    /// The lowest severity that fails the run.
    #[arg(long, value_enum, default_value_t = Level::Error, value_name = "SEVERITY")]
    deny:          Level,
}

/// `--format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    /// `PATH:LINE:COLUMN: severity[code]: message`, one per line.
    Human,
    /// One JSON object: the diagnostics, and the files not checked.
    Json,
    /// GitHub Actions workflow commands, which annotate the lines.
    Github,
}

/// `--deny`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Level {
    Error,
    Warning,
    Info,
    Hint,
}

impl Level {
    const fn severity(self) -> Severity {
        match self {
            Self::Error => Severity::Error,
            Self::Warning => Severity::Warning,
            Self::Info => Severity::Info,
            Self::Hint => Severity::Hint,
        }
    }
}

/// How serious `severity` is, higher for worse. (`Severity` itself has no order.)
const fn rank(severity: Severity) -> u8 {
    match severity {
        Severity::Hint => 0,
        Severity::Info => 1,
        Severity::Warning => 2,
        Severity::Error => 3,
    }
}

/// The word for `severity` in the human and JSON output.
const fn word(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

/// Whether a diagnostic with `code` is printed whatever `--deny` is: one saying the configuration
/// isn't seen whole, or how it was guessed, which says why other checks are quiet (A121).
const fn always_shown(code: Code) -> bool {
    matches!(code, Code::RootUnmapped | Code::MappingAssumed)
}

/// Whether a diagnostic with `code` comes from a root's include graph: what says that the root
/// isn't seen whole, and so which checks it goes without, or how its includes were found.
const fn from_graph(code: Code) -> bool {
    matches!(
        code,
        Code::IncludeNotFound | Code::RootUnmapped | Code::MappingAssumed
    )
}

/// The files to check, by canonical path: `true` for all of a file's diagnostics, `false` for
/// only those of the include graph, in a root reaching a `PATH` (A122).
type Files = BTreeMap<PathBuf, bool>;

/// A usage or I/O error, already worded.
struct Usage(String, String);

/// Runs `nginx-conf check` and returns its exit code.
pub fn run(args: &CheckArgs) -> u8 {
    let reporter = Reporter::for_errors();
    match check(args, &reporter) {
        Ok(code) => code,
        Err(Usage(name, message)) => {
            reporter.error(&name, &message);
            EXIT_USAGE
        }
    }
}

fn check(args: &CheckArgs, reporter: &Reporter) -> Result<u8, Usage> {
    let cwd = std::env::current_dir()
        .map_err(|error| Usage("check".to_owned(), format!("no current directory: {error}")))?;
    let Some(scopes) = scopes(args, &cwd, reporter)? else {
        return Ok(EXIT_USAGE);
    };

    let db = database();
    let disk = Disk::default();
    let mut cache = Cache::default();
    let (workspace, files) = workspace(args, &cwd, &scopes, &disk, &mut cache)?;
    // A root is checked under its scope's settings, a file's diagnostics under its own scope's.
    let settings_for = |path: &Path| settings_of(&scopes, &disk.canonicalize(path)).clone();
    let checked = Checked::build(&workspace, &mut cache.sources(&disk), db, &settings_for);

    // Files are known by their resolved paths, so they are shown relative to the resolved
    // current directory; GitHub's annotations relative to the workspace it checked out.
    let base = match std::env::var_os("GITHUB_WORKSPACE") {
        Some(workspace) if args.format == Format::Github => PathBuf::from(workspace),
        _ => cwd.clone(),
    };
    let base = std::fs::canonicalize(&base).unwrap_or(base);
    let threshold = rank(args.deny.severity()).min(rank(Severity::Warning));
    let mut report = Report::new(&base);
    let unreadable = unreadable_roots(&workspace);
    for (path, all) in &files {
        let Some(parse) = cache.get(path) else {
            continue;
        };
        if workspace.file_context(db, path, parse).source == ContextSource::Foreign {
            report.skip(path, Reason::Foreign);
            continue;
        }
        let settings = settings_of(&scopes, path);
        let found: Vec<Diagnostic> = checked
            .diagnostics(&workspace, db, path, parse, settings)
            .into_iter()
            .filter(|d| *all || from_graph(d.code))
            .filter(|d| rank(d.severity) >= threshold || always_shown(d.code))
            .collect();
        if !found.is_empty() {
            report.add(path, &parse.syntax().to_string(), found, &cache);
        }
    }
    if args.paths.is_empty() && args.roots.is_empty() {
        for path in skipped(&workspace, &disk, &mut cache, &cwd) {
            report.skip(&path, Reason::Unreached);
        }
    }

    let failed = report
        .shown
        .iter()
        .any(|d| rank(d.severity) >= rank(args.deny.severity()));
    report.print(args.format);
    for (path, error) in &unreadable {
        reporter.error(&report.name(path), &format!("can't read: {error}"));
    }
    Ok(if !unreadable.is_empty() {
        EXIT_USAGE
    } else if failed {
        EXIT_FOUND
    } else {
        EXIT_CLEAN
    })
}

/// The roots of the run, and the files to check in them.
///
/// `--root`s are roots, whatever their name and contents (A113), and else the roots are what the
/// editor would find from the current directory: the `roots` setting, the scan for `nginx.conf`
/// files, and the walk up from each `PATH`. Without `PATH`, every file the roots reach is checked
/// (A112). A `PATH` is checked as the editor would check it once opened (A122): a root reaching it
/// gives its context, and what the root's include graph found is shown with the file's own, since
/// it says which checks the root goes without; a `PATH` that is a root, or whose own top level is
/// `main`, has everything it reaches checked; one no root reaches is checked alone, in the context
/// of its pragma, its template suffix or its contents.
fn workspace(
    args: &CheckArgs, cwd: &Path, scopes: &[Scope], disk: &Disk, cache: &mut Cache,
) -> Result<(Workspace, Files), Usage> {
    let missing = |path: &Path| {
        let why = if path.is_dir() {
            "a directory, not a file"
        } else {
            "no such file"
        };
        Usage(path.display().to_string(), why.to_owned())
    };
    let paths: Vec<PathBuf> = args.paths.iter().map(|p| cwd.join(p)).collect();
    if let Some(path) = paths.iter().find(|p| !p.is_file()) {
        return Err(missing(path));
    }
    let db = database();
    let open: Vec<PathBuf> = paths.iter().map(|p| disk.canonicalize(p)).collect();
    let mut workspace = Workspace::build(disk, &mut cache.sources(disk), db, scopes, &open);
    if let Some(path) = workspace.missing_roots().first() {
        return Err(missing(path));
    }
    if paths.is_empty() && workspace.graphs().is_empty() {
        let message = format!(
            "no {} found under {}; name the files to check as PATH",
            nginx_conf_lang::workspace::fs::ROOT_NAME,
            cwd.display()
        );
        return Err(Usage("check".to_owned(), message));
    }
    if paths.is_empty() {
        let files = workspace
            .reachable()
            .into_iter()
            .map(|path| (path.to_path_buf(), true))
            .collect();
        return Ok((workspace, files));
    }

    let mut files = Files::new();
    for given in &args.roots {
        let canonical = disk.canonicalize(&cwd.join(given));
        let graph = workspace
            .graphs()
            .iter()
            .find(|g| disk.canonicalize(&g.root.path) == canonical);
        files.extend(
            graph
                .into_iter()
                .flat_map(|g| g.files.iter().map(|f| (f.clone(), true))),
        );
    }
    for (path, canonical) in paths.iter().zip(&open) {
        let parse = cache
            .sources(disk)
            .parse(canonical)
            .map_err(|error| Usage(path.display().to_string(), format!("can't read: {error}")))?;
        let context = workspace.file_context(db, canonical, &parse);
        let main = Place::Directives(ContextSet::EMPTY.with(Context::Main));
        if context.roots.is_empty() && context.top == main {
            let scope = innermost(scopes, canonical).unwrap_or(&scopes[0]);
            let root = Root {
                path:     path.clone(),
                origin:   Origin::Given,
                mappings: scope.mappings.clone(),
            };
            workspace.add_root(&root, disk, &mut cache.sources(disk), db);
        }
        if let Some(graph) = workspace
            .graphs()
            .iter()
            .find(|g| disk.canonicalize(&g.root.path) == *canonical)
        {
            files.extend(graph.files.iter().map(|f| (f.clone(), true)));
            continue;
        }
        // What the include graphs of the roots reaching it found, where they found it.
        for graph in workspace
            .graphs()
            .iter()
            .filter(|g| g.files.contains(canonical))
        {
            for problem in &graph.problems {
                files.entry(problem.file.clone()).or_insert(false);
            }
        }
        files.insert(canonical.clone(), true);
    }
    Ok((workspace, files))
}

/// The roots that can't be read, or aren't UTF-8, with why. Such a root has no include site to
/// report it at: the graph keeps it as a problem of a file it never reached.
fn unreadable_roots(workspace: &Workspace) -> Vec<(&Path, String)> {
    let mut unreadable = Vec::new();
    for graph in workspace.graphs() {
        for problem in &graph.problems {
            if let ProblemKind::Unreadable { error, .. } = &problem.kind
                && !graph.files.contains(&problem.file)
            {
                unreadable.push((problem.file.as_path(), error.clone()));
            }
        }
    }
    unreadable
}

/// The files under `cwd` the editor would check alone, since no root reaches them, by canonical
/// path, but for those that aren't nginx configuration: they aren't checked here, only named
/// (A121).
fn skipped(workspace: &Workspace, disk: &Disk, cache: &mut Cache, cwd: &Path) -> Vec<PathBuf> {
    // A root is reached even when it can't be read, which is reported apart.
    let mut reached = workspace.reachable();
    let roots: Vec<PathBuf> = workspace
        .graphs()
        .iter()
        .map(|g| disk.canonicalize(&g.root.path))
        .collect();
    reached.extend(roots.iter().map(PathBuf::as_path));
    disk::files(cwd)
        .into_iter()
        .filter(|path| editor_claims(path))
        .map(|path| disk.canonicalize(&path))
        .filter(|path| !reached.contains(path.as_path()))
        // One that isn't nginx configuration is none of `check`'s business (A125).
        .filter(|path| {
            cache.sources(disk).parse(path).is_ok_and(|parse| {
                workspace.file_context(database(), path, &parse).source != ContextSource::Foreign
            })
        })
        .collect()
}

/// The scopes of the run, their directories resolved, the current directory's first: its own,
/// under [`settings`], with the `--root`s for its `roots` when there are any; then, unless a flag
/// describes the one configuration (`--root`, `--path-mapping`) or names the settings
/// (`--config`, `--no-config`), one for each settings file below it, under that file's settings
/// with `--nginx-version` over them (A133). `None` when a settings file can't be used, after
/// reporting why.
fn scopes(args: &CheckArgs, cwd: &Path, reporter: &Reporter) -> Result<Option<Vec<Scope>>, Usage> {
    let Some(settings) = settings(args, cwd, reporter)? else {
        return Ok(None);
    };
    let resolved =
        |dir: &Path| std::fs::canonicalize(dir).unwrap_or_else(|_gone| dir.to_path_buf());
    let roots: Vec<PathBuf> = args.roots.iter().map(|p| cwd.join(p)).collect();
    let scope = Scope::new(cwd, ScopeKind::Folder, &settings);
    // `--root`s replace the `roots` setting; without any, the setting stands.
    let scope = Scope {
        dir: resolved(cwd),
        roots: if roots.is_empty() {
            scope.roots
        } else {
            Some(roots)
        },
        ..scope
    };
    let mut scopes = vec![scope];
    let one_configuration = !args.roots.is_empty() || !args.path_mapping.is_empty();
    if one_configuration || args.config.is_some() || args.no_config {
        return Ok(Some(scopes));
    }
    let flags = Settings {
        version: args.nginx_version,
        ..Settings::default()
    };
    for path in project::find_all(cwd) {
        let Some(dir) = path.parent().filter(|dir| *dir != cwd) else {
            continue;
        };
        let loaded = project::load(&path).map_err(|error| format!("can't read: {error}"));
        let Some(file) = loaded.as_ref().ok().and_then(|l| l.file.settings.clone()) else {
            report_settings_file(&path, &loaded, reporter);
            return Ok(None);
        };
        let scope = Scope::new(dir, ScopeKind::Nested, &file.merge(flags.clone()));
        scopes.push(Scope {
            dir: resolved(dir),
            ..scope
        });
    }
    Ok(Some(scopes))
}

/// The settings of the file or root at canonical path `path`: its innermost scope's, else the
/// current directory's.
fn settings_of<'a>(scopes: &'a [Scope], path: &Path) -> &'a Settings {
    &innermost(scopes, path).unwrap_or(&scopes[0]).settings
}

/// The settings of the current directory: the settings file's, if one is used, with the flags
/// over them. `None` when the settings file can't be used, after reporting why.
fn settings(args: &CheckArgs, cwd: &Path, reporter: &Reporter) -> Result<Option<Settings>, Usage> {
    let mut lookup = Lookup::default();
    let loaded = if args.no_config {
        None
    } else if let Some(path) = &args.config {
        let path = cwd.join(path);
        let loaded = project::load(&path).map_err(|error| format!("can't read: {error}"));
        Some((path, loaded))
    } else {
        lookup
            .settings_for(cwd)
            .map(|(path, loaded)| (path.to_path_buf(), loaded.clone()))
    };
    let file = match &loaded {
        None => Settings::default(),
        Some((path, loaded)) => {
            let settings = loaded
                .as_ref()
                .ok()
                .and_then(|loaded| loaded.file.settings.clone());
            let Some(settings) = settings else {
                report_settings_file(path, loaded, reporter);
                return Ok(None);
            };
            settings
        }
    };

    let mut mappings = BTreeMap::new();
    for pair in &args.path_mapping {
        let Some((deployed, local)) = pair.split_once('=') else {
            let message = "a path mapping is DEPLOYED=LOCAL".to_owned();
            return Err(Usage(format!("--path-mapping {pair}"), message));
        };
        if !Path::new(deployed).is_absolute() {
            let message = "the deployed directory must be absolute".to_owned();
            return Err(Usage(format!("--path-mapping {pair}"), message));
        }
        let local = cwd.join(local).to_string_lossy().into_owned();
        mappings.insert(deployed.to_owned(), local);
    }
    let flags = Settings {
        version: args.nginx_version,
        path_mappings: (!mappings.is_empty()).then_some(mappings),
        ..Settings::default()
    };
    Ok(Some(file.merge(flags)))
}

/// A diagnostic as printed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    file:       String,
    line:       u32,
    column:     u32,
    end_line:   u32,
    end_column: u32,
    #[serde(serialize_with = "severity_word")]
    severity:   Severity,
    code:       &'static str,
    message:    String,
    /// The message with what the related places add, for formats without them.
    #[serde(skip)]
    folded:     String,
    related:    Vec<ShownRelated>,
}

/// A related place as printed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShownRelated {
    file:       String,
    line:       u32,
    column:     u32,
    end_line:   u32,
    end_column: u32,
    message:    String,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde asks for"
)]
fn severity_word<S: serde::Serializer>(severity: &Severity, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(word(*severity))
}

/// The diagnostics to print, in order of file and position.
struct Report<'a> {
    base:    &'a Path,
    shown:   Vec<Shown>,
    /// The files no root reaches, as shown, which weren't checked.
    skipped: Vec<Skipped>,
}

/// A file not checked, as printed.
#[derive(Debug, Serialize)]
struct Skipped {
    file:   String,
    reason: Reason,
}

/// Why a file wasn't checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Reason {
    /// No root reaches it (A121).
    Unreached,
    /// It doesn't look like nginx configuration (A125).
    Foreign,
}

impl Reason {
    const fn why(self) -> &'static str {
        match self {
            Self::Unreached => "no root reaches it",
            Self::Foreign => "doesn't look like nginx configuration",
        }
    }
}

/// The `--format json` output.
#[derive(Debug, Serialize)]
struct JsonReport<'a> {
    diagnostics: &'a [Shown],
    skipped:     &'a [Skipped],
}

impl<'a> Report<'a> {
    const fn new(base: &'a Path) -> Self {
        Self {
            base,
            shown: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// `path` as shown: relative to the current directory when it is under it.
    fn name(&self, path: &Path) -> String {
        path.strip_prefix(self.base)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// Adds the diagnostics `found` in the file at `path`, whose text is `text`. The places they
    /// relate to are looked up in `cache`.
    fn add(&mut self, path: &Path, text: &str, found: Vec<Diagnostic>, cache: &Cache) {
        let lines = Lines::new(text);
        let span = |lines: &Lines<'_>, range: &Range<usize>| {
            (lines.position(range.start), lines.position(range.end))
        };
        for d in found {
            let (start, end) = span(&lines, &d.range);
            let related = d
                .related
                .iter()
                .filter_map(|r| {
                    let (start, end) = if r.file == path {
                        span(&lines, &r.range)
                    } else {
                        let other = cache.get(&r.file)?.syntax().to_string();
                        span(&Lines::new(&other), &r.range)
                    };
                    Some(ShownRelated {
                        file:       self.name(&r.file),
                        line:       start.line,
                        column:     start.column,
                        end_line:   end.line,
                        end_column: end.column,
                        message:    r.message.clone(),
                    })
                })
                .collect();
            self.shown.push(Shown {
                file: self.name(path),
                line: start.line,
                column: start.column,
                end_line: end.line,
                end_column: end.column,
                severity: d.severity,
                code: d.code.name(),
                folded: d.message_with_related(),
                message: d.message,
                related,
            });
        }
    }

    /// Prints the report in `format`: the diagnostics on stdout, and in the human format the
    /// files not checked and the count on stderr.
    fn print(&self, format: Format) {
        match format {
            Format::Human => {
                print!("{}", self.human());
                if let Some(skipped) = self.skipped_line() {
                    eprintln!("{skipped}");
                }
                if let Some(summary) = self.summary() {
                    eprintln!("{summary}");
                }
            }
            Format::Json => println!("{}", self.json()),
            Format::Github => print!("{}", self.github()),
        }
    }

    /// `PATH:LINE:COLUMN: severity[code]: message` lines.
    fn human(&self) -> String {
        let mut out = String::new();
        for d in &self.shown {
            let _ = writeln!(
                out,
                "{}:{}:{}: {}[{}]: {}",
                d.file,
                d.line,
                d.column,
                word(d.severity),
                d.code,
                d.folded
            );
        }
        out
    }

    /// How many of each severity were printed, `None` when nothing was.
    fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            (Severity::Error, "error", "errors"),
            (Severity::Warning, "warning", "warnings"),
            (Severity::Info, "info", "info"),
            (Severity::Hint, "hint", "hints"),
        ]
        .into_iter()
        .filter_map(|(severity, one, many)| {
            let count = self.shown.iter().filter(|d| d.severity == severity).count();
            match count {
                0 => None,
                1 => Some(format!("1 {one}")),
                n => Some(format!("{n} {many}")),
            }
        })
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// Notes the file at `path` as not checked, for `reason`.
    fn skip(&mut self, path: &Path, reason: Reason) {
        let file = self.name(path);
        self.skipped.push(Skipped { file, reason });
    }

    /// The line naming the files not checked, `None` when there are none.
    fn skipped_line(&self) -> Option<String> {
        let count = match self.skipped.len() {
            0 => return None,
            1 => "1 file was".to_owned(),
            n => format!("{n} files were"),
        };
        let files: Vec<String> = self
            .skipped
            .iter()
            .map(|s| format!("{} ({})", s.file, s.reason.why()))
            .collect();
        Some(format!("{count} not checked: {}", files.join(", ")))
    }

    fn json(&self) -> String {
        let report = JsonReport {
            diagnostics: &self.shown,
            skipped:     &self.skipped,
        };
        serde_json::to_string_pretty(&report).unwrap_or_default()
    }

    /// `::error file=...,line=...::message` workflow commands. Info and hints are notices.
    fn github(&self) -> String {
        let mut out = String::new();
        for d in &self.shown {
            let command = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info | Severity::Hint => "notice",
            };
            let _ = writeln!(
                out,
                "::{command} file={},line={},col={},endLine={},endColumn={},title={}::{}",
                escape_property(&d.file),
                d.line,
                d.column,
                d.end_line,
                d.end_column,
                escape_property(&format!("nginx-conf {}", d.code)),
                escape_data(&d.folded)
            );
        }
        if let Some(skipped) = self.skipped_line() {
            let _ = writeln!(out, "::notice title=nginx-conf::{}", escape_data(&skipped));
        }
        out
    }
}

/// A workflow command's message, escaped as the runner unescapes it.
fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// A workflow command's property value, escaped as the runner unescapes it.
fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_commands_are_escaped() {
        assert_eq!(escape_data("100% a\r\nb: c, d"), "100%25 a%0D%0Ab: c, d");
        assert_eq!(escape_property("a:b,c%\n"), "a%3Ab%2Cc%25%0A");
    }

    #[test]
    fn severities_rank_from_hint_to_error() {
        let ranks: Vec<u8> = [Level::Hint, Level::Info, Level::Warning, Level::Error]
            .into_iter()
            .map(|level| rank(level.severity()))
            .collect();
        assert!(ranks.is_sorted() && ranks.windows(2).all(|w| w[0] != w[1]));
    }
}
