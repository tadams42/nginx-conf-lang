//! `nginx-conf fmt`: the formatter's command line (`formatter.md`, "Command line"). The
//! formatting itself is [`nginx_conf_lang::fmt::format()`]. Only the three option flags change the
//! output, laid over the `format` keys of each file's settings file (A78). Every other flag is
//! about which files to touch and how to report.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use nginx_conf_lang::fmt::{FormatError, IndentStyle, Options, format};
use nginx_conf_lang::settings::FormatSettings;
use nginx_conf_lang::settings::project::Level;
use nginx_conf_lang::syntax::SyntaxError;
use nginx_conf_lang::text::{Lines, Position};

use crate::project::{self, Loaded, Lookup};

/// The options of `nginx-conf fmt`.
#[derive(Debug, Args)]
pub struct FmtArgs {
    /// Files or directories. Directories are searched recursively for nginx files, respecting
    /// .gitignore. No PATH, or `-`, reads stdin and writes stdout.
    #[arg(value_name = "PATH")]
    paths:          Vec<PathBuf>,
    /// Don't write; list the files that would change, and exit 1 if any would.
    #[arg(long)]
    check:          bool,
    /// Don't write; print a unified diff, and exit 1 if any file would change.
    #[arg(long)]
    diff:           bool,
    /// The name used for stdin in messages, and where its settings file is looked for.
    #[arg(long, value_name = "PATH")]
    stdin_filepath: Option<PathBuf>,
    /// What one level of indentation is made of. Overrides the settings file.
    #[arg(long, value_enum, value_name = "STYLE")]
    indent_style:   Option<Style>,
    /// Spaces per level, or the columns a tab counts as (1 to 8). Overrides the settings
    /// file.
    #[arg(long, value_name = "N", value_parser = width_parser(&Options::INDENT_WIDTHS))]
    indent_width:   Option<u64>,
    /// The width to wrap directives and reflow comments to (40 to 320). Overrides
    /// the settings file.
    #[arg(long, value_name = "N", value_parser = width_parser(&Options::LINE_WIDTHS))]
    line_width:     Option<u64>,
    /// Use this settings file (.toml or .json) for every input instead of looking for
    /// nginx-conf-lang.toml or nginx-conf-lang.json.
    #[arg(long, value_name = "FILE", conflicts_with = "no_config")]
    config:         Option<PathBuf>,
    /// Ignore every settings file.
    #[arg(long)]
    no_config:      bool,
    /// When to color the diff and the error messages.
    #[arg(long, value_enum, default_value_t = Color::Auto, value_name = "WHEN")]
    color:          Color,
    /// Only print errors (and what --diff and stdin mode print as their output).
    #[arg(short, long)]
    quiet:          bool,
    // Not clap's own version flag, which would print a version line of its own.
    /// Print version, as `nginx-conf --version` does.
    #[arg(short = 'V', long)]
    pub version:    bool,
}

/// `--indent-style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Style {
    Space,
    Tab,
}

/// A parser for a width flag that accepts `range`.
fn width_parser(range: &std::ops::RangeInclusive<usize>) -> clap::builder::RangedU64ValueParser {
    let bound = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    clap::value_parser!(u64).range(bound(*range.start())..=bound(*range.end()))
}

impl FmtArgs {
    /// The `format` settings the flags set.
    fn format_settings(&self) -> FormatSettings {
        let width = |n: Option<u64>| n.and_then(|n| usize::try_from(n).ok());
        FormatSettings {
            indent_style: self.indent_style.map(|style| {
                match style {
                    Style::Space => IndentStyle::Space,
                    Style::Tab => IndentStyle::Tab,
                }
            }),
            indent_width: width(self.indent_width),
            line_width:   width(self.line_width),
        }
    }
}

/// Where the inputs' settings come from (`formatter.md`, "Command line").
enum Source {
    /// `--no-config`.
    None,
    /// `--config`: one file for every input.
    File(PathBuf, Result<Loaded, String>),
    /// Each input's nearest settings file, walking up to the git root (D56).
    Lookup(Lookup),
}

/// The formatter options of each input: built-in defaults, then the `format` keys of its settings
/// file, then the flags.
struct Settings {
    source:   Source,
    flags:    FormatSettings,
    /// The settings files whose problems have been reported, so each is reported once.
    reported: HashSet<PathBuf>,
}

impl Settings {
    fn new(args: &FmtArgs) -> Self {
        let source = if args.no_config {
            Source::None
        } else if let Some(path) = &args.config {
            let loaded = project::load(path).map_err(|error| format!("can't read: {error}"));
            Source::File(path.clone(), loaded)
        } else {
            Source::Lookup(Lookup::default())
        };
        Self {
            source,
            flags: args.format_settings(),
            reported: HashSet::new(),
        }
    }

    /// The options for an input in directory `dir`, or, when its settings file can't be read or
    /// has errors, `None` after reporting why, for `name`.
    fn options(&mut self, dir: &Path, name: &str, reporter: &Reporter) -> Option<Options> {
        let found = match &mut self.source {
            Source::None => None,
            Source::File(path, loaded) => Some((path.as_path(), &*loaded)),
            Source::Lookup(lookup) => lookup.settings_for(dir),
        };
        let file = match found {
            None => FormatSettings::default(),
            Some((path, loaded)) => {
                let settings = loaded
                    .as_ref()
                    .ok()
                    .and_then(|loaded| loaded.file.settings.as_ref());
                if let Some(settings) = settings {
                    settings.format
                } else {
                    if self.reported.insert(path.to_path_buf()) {
                        report_settings_file(path, loaded, reporter);
                    }
                    reporter.error(name, &format!("not formatted, {} has errors", path.display()));
                    return None;
                }
            }
        };
        Some(file.merge(self.flags).options())
    }
}

/// The errors of a settings file that can't be used, each as `PATH:LINE:COLUMN: error: message`.
pub fn report_settings_file(path: &Path, loaded: &Result<Loaded, String>, reporter: &Reporter) {
    let name = path.display().to_string();
    match loaded {
        Err(message) => reporter.error(&name, message),
        Ok(loaded) => {
            let lines = Lines::new(&loaded.text);
            for problem in &loaded.file.problems {
                if problem.level == Level::Error {
                    let Position { line, column } = lines.position(problem.range.start);
                    reporter.error(&format!("{name}:{line}:{column}"), &problem.message);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Color {
    Auto,
    Always,
    Never,
}

/// The result of one input, ordered so that the highest is the exit code (`formatter.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    /// Formatted, or nothing to change.
    Done,
    /// `--check` or `--diff` found a change.
    WouldChange,
    /// The input could not be formatted: an I/O error, invalid UTF-8, a syntax error, or a
    /// refusal.
    Failed,
}

impl Outcome {
    /// The exit code.
    pub const fn code(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::WouldChange => 1,
            Self::Failed => 2,
        }
    }
}

/// One input to format.
enum Input {
    Stdin,
    /// A file: the path to show, and the path to read and write, symbolic links resolved, so a
    /// link (as in `sites-enabled/`) stays a link and its target is formatted.
    File {
        shown: PathBuf,
        real:  PathBuf,
    },
}

/// Runs `nginx-conf fmt` and returns the highest outcome of its inputs.
pub fn run(args: &FmtArgs) -> Outcome {
    let reporter = Reporter {
        quiet:        args.quiet,
        color_stdout: use_color(args.color, io::stdout().is_terminal()),
        color_stderr: use_color(args.color, io::stderr().is_terminal()),
    };
    let (inputs, mut outcome) = collect_inputs(&args.paths, &reporter);
    let mut settings = Settings::new(args);
    for input in &inputs {
        let result = match input {
            Input::Stdin => {
                let name = args
                    .stdin_filepath
                    .as_ref()
                    .map_or_else(|| "<stdin>".to_owned(), |path| path.display().to_string());
                let dir = args
                    .stdin_filepath
                    .as_deref()
                    .map_or_else(|| PathBuf::from("."), stdin_dir);
                settings
                    .options(&dir, &name, &reporter)
                    .map_or(Outcome::Failed, |options| {
                        format_stdin(args, &options, &name, &reporter)
                    })
            }
            Input::File { shown, real } => {
                // The real file's directory: a link (`sites-enabled/x`) gets the settings of the
                // file it leads to, as when that file is formatted under its own name.
                let dir = real.parent().unwrap_or_else(|| Path::new("."));
                let name = shown.display().to_string();
                settings
                    .options(dir, &name, &reporter)
                    .map_or(Outcome::Failed, |options| {
                        format_file(args, &options, shown, real, &reporter)
                    })
            }
        };
        outcome = outcome.max(result);
    }
    outcome
}

/// The directory stdin's settings are looked up from: that of the file `--stdin-filepath` leads
/// to, links resolved, as for a file formatted under that name (A86). A file not written yet gets
/// its directory's real path; one in a directory that doesn't exist either, the path as given.
fn stdin_dir(path: &Path) -> PathBuf {
    if let Some(dir) = path
        .canonicalize()
        .ok()
        .and_then(|real| real.parent().map(Path::to_path_buf))
    {
        return dir;
    }
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    dir.canonicalize()
        .unwrap_or_else(|_missing| dir.to_path_buf())
}

fn use_color(choice: Color, terminal: bool) -> bool {
    match choice {
        Color::Always => true,
        Color::Never => false,
        Color::Auto => {
            terminal && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        }
    }
}

/// The inputs named by `paths`, each file once, in order. Reports the paths that don't exist.
fn collect_inputs(paths: &[PathBuf], reporter: &Reporter) -> (Vec<Input>, Outcome) {
    let mut inputs = Vec::new();
    let mut outcome = Outcome::Done;
    let mut seen = HashSet::new();
    let mut stdin = false;
    let mut add_file = |shown: PathBuf, inputs: &mut Vec<Input>| {
        match shown.canonicalize() {
            Ok(real) => {
                if seen.insert(real.clone()) {
                    inputs.push(Input::File { shown, real });
                }
                Outcome::Done
            }
            Err(error) => {
                reporter.error(&shown.display().to_string(), &error.to_string());
                Outcome::Failed
            }
        }
    };
    for path in paths {
        if path.as_os_str() == "-" {
            if !stdin {
                stdin = true;
                inputs.push(Input::Stdin);
            }
            continue;
        }
        if path.is_dir() {
            for entry in ignore::WalkBuilder::new(path)
                .follow_links(true)
                .sort_by_file_name(Ord::cmp)
                .build()
            {
                match entry {
                    Ok(entry) if entry.path().is_file() && is_nginx_file(entry.path()) => {
                        outcome = outcome.max(add_file(entry.into_path(), &mut inputs));
                    }
                    Ok(_) => {}
                    Err(error) => {
                        reporter.error(&path.display().to_string(), &error.to_string());
                        outcome = Outcome::Failed;
                    }
                }
            }
        } else {
            outcome = outcome.max(add_file(path.clone(), &mut inputs));
        }
    }
    if paths.is_empty() {
        inputs.push(Input::Stdin);
    }
    (inputs, outcome)
}

/// Whether a directory search picks up the file: `nginx.conf`, `*.conf`, `*.nginx`,
/// `*.conf.template`, and every file in the directories of the standard nginx layouts.
fn is_nginx_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let directory = path
        .parent()
        .and_then(Path::file_name)
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    [".conf", ".nginx", ".conf.template"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || matches!(
            directory.as_str(),
            "sites-available" | "sites-enabled" | "conf.d" | "snippets"
        )
}

fn format_stdin(args: &FmtArgs, options: &Options, name: &str, reporter: &Reporter) -> Outcome {
    let mut bytes = Vec::new();
    if let Err(error) = io::stdin().read_to_end(&mut bytes) {
        reporter.error(name, &error.to_string());
        return Outcome::Failed;
    }
    let (_, output) = match format_bytes(args, options, name, bytes, reporter) {
        ControlFlow::Continue(formatted) => formatted,
        ControlFlow::Break(outcome) => return outcome,
    };
    if let Err(error) = io::stdout().write_all(output.as_bytes()) {
        reporter.error(name, &error.to_string());
        return Outcome::Failed;
    }
    Outcome::Done
}

fn format_file(
    args: &FmtArgs, options: &Options, shown: &Path, real: &Path, reporter: &Reporter,
) -> Outcome {
    let name = shown.display().to_string();
    let bytes = match std::fs::read(real) {
        Ok(bytes) => bytes,
        Err(error) => {
            reporter.error(&name, &error.to_string());
            return Outcome::Failed;
        }
    };
    let (input, output) = match format_bytes(args, options, &name, bytes, reporter) {
        ControlFlow::Continue(formatted) => formatted,
        ControlFlow::Break(outcome) => return outcome,
    };
    if input == output {
        return Outcome::Done;
    }
    if let Err(error) = write_atomically(real, &output) {
        reporter.error(&name, &format!("can't write: {error}"));
        return Outcome::Failed;
    }
    reporter.info(&format!("formatted {name}"));
    Outcome::Done
}

/// The input as text and its formatted output, for the caller to write. Or, when there is nothing
/// to write, the outcome: after an error, or after `--check` or `--diff` reported the change.
fn format_bytes(
    args: &FmtArgs, options: &Options, name: &str, bytes: Vec<u8>, reporter: &Reporter,
) -> ControlFlow<Outcome, (String, String)> {
    let Ok(input) = String::from_utf8(bytes) else {
        reporter.error(name, "not valid UTF-8, left unchanged");
        return ControlFlow::Break(Outcome::Failed);
    };
    let output = match format(&input, options) {
        Ok(output) => output,
        Err(FormatError::Syntax(errors)) => {
            for error in &errors {
                reporter.syntax_error(name, &input, error);
            }
            return ControlFlow::Break(Outcome::Failed);
        }
        Err(error) => {
            reporter.error(name, &error.to_string());
            return ControlFlow::Break(Outcome::Failed);
        }
    };
    if args.check || args.diff {
        return ControlFlow::Break(report_change(args, name, &input, &output, reporter));
    }
    ControlFlow::Continue((input, output))
}

/// `--check` and `--diff`: reports a change, if there is one.
fn report_change(
    args: &FmtArgs, name: &str, input: &str, output: &str, reporter: &Reporter,
) -> Outcome {
    if input == output {
        return Outcome::Done;
    }
    if args.diff {
        reporter.diff(name, input, output);
    } else if !reporter.quiet {
        println!("{name}");
    }
    Outcome::WouldChange
}

/// Replaces the file by writing a temporary file next to it and renaming that over it, so the
/// file is never half written. The file keeps its permissions.
fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let permissions = std::fs::metadata(path)?.permissions();
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(text.as_bytes())?;
    temporary.as_file().set_permissions(permissions)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub struct Reporter {
    quiet:        bool,
    color_stdout: bool,
    color_stderr: bool,
}

const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";

impl Reporter {
    /// A reporter of errors on stderr, for other commands: colored on a terminal unless
    /// `NO_COLOR` is set.
    pub fn for_errors() -> Self {
        Self {
            quiet:        false,
            color_stdout: false,
            color_stderr: use_color(Color::Auto, io::stderr().is_terminal()),
        }
    }

    /// `error`, in bold red if stderr gets color.
    fn error_label(&self) -> String {
        if self.color_stderr {
            format!("{BOLD}{RED}error{RESET}")
        } else {
            "error".to_owned()
        }
    }

    pub fn error(&self, name: &str, message: &str) {
        let label = self.error_label();
        eprintln!("{name}: {label}: {message}");
    }

    fn syntax_error(&self, name: &str, input: &str, error: &SyntaxError) {
        let label = self.error_label();
        let lines = Lines::new(input);
        let Position { line, column } = lines.position(error.range.start);
        eprintln!("{name}:{line}:{column}: {label}: {}", error.message);
        if let Some(hint) = &error.hint {
            let Position { line, column } = lines.position(hint.range.start);
            eprintln!("{name}:{line}:{column}: note: {}", hint.message);
        }
    }

    fn info(&self, message: &str) {
        if !self.quiet {
            eprintln!("{message}");
        }
    }

    fn diff(&self, name: &str, input: &str, output: &str) {
        let diff = similar::TextDiff::from_lines(input, output);
        let text = diff.unified_diff().header(name, name).to_string();
        let mut painted = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let style = if line.starts_with("---") || line.starts_with("+++") {
                BOLD
            } else if line.starts_with("@@") {
                CYAN
            } else if line.starts_with('+') {
                GREEN
            } else if line.starts_with('-') {
                RED
            } else {
                ""
            };
            if style.is_empty() || !self.color_stdout {
                painted.push_str(line);
            } else {
                let body = line.trim_end_matches(['\n', '\r']);
                let _ = write!(painted, "{style}{body}{RESET}{}", &line[body.len()..]);
            }
        }
        print!("{painted}");
    }
}
