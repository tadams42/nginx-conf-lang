//! `nginx-conf fmt`: the formatter's command line (`formatter.md`, "Command line"). The
//! formatting itself is [`nginx_conf_lang::fmt::format()`]. No flag changes the output: every flag
//! is about which files to touch and how to report.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use nginx_conf_lang::fmt::{FormatError, format};
use nginx_conf_lang::syntax::SyntaxError;
use nginx_conf_lang::text::{Lines, Position};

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
    /// The name used for stdin in messages.
    #[arg(long, value_name = "PATH")]
    stdin_filepath: Option<PathBuf>,
    /// When to color the diff and the error messages.
    #[arg(long, value_enum, default_value_t = Color::Auto, value_name = "WHEN")]
    color:          Color,
    /// Only print errors (and what --diff and stdin mode print as their output).
    #[arg(short, long)]
    quiet:          bool,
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
    for input in &inputs {
        let result = match input {
            Input::Stdin => {
                let name = args
                    .stdin_filepath
                    .as_ref()
                    .map_or_else(|| "<stdin>".to_owned(), |path| path.display().to_string());
                format_stdin(args, &name, &reporter)
            }
            Input::File { shown, real } => format_file(args, shown, real, &reporter),
        };
        outcome = outcome.max(result);
    }
    outcome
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

fn format_stdin(args: &FmtArgs, name: &str, reporter: &Reporter) -> Outcome {
    let mut bytes = Vec::new();
    if let Err(error) = io::stdin().read_to_end(&mut bytes) {
        reporter.error(name, &error.to_string());
        return Outcome::Failed;
    }
    let (_, output) = match format_bytes(args, name, bytes, reporter) {
        ControlFlow::Continue(formatted) => formatted,
        ControlFlow::Break(outcome) => return outcome,
    };
    if let Err(error) = io::stdout().write_all(output.as_bytes()) {
        reporter.error(name, &error.to_string());
        return Outcome::Failed;
    }
    Outcome::Done
}

fn format_file(args: &FmtArgs, shown: &Path, real: &Path, reporter: &Reporter) -> Outcome {
    let name = shown.display().to_string();
    let bytes = match std::fs::read(real) {
        Ok(bytes) => bytes,
        Err(error) => {
            reporter.error(&name, &error.to_string());
            return Outcome::Failed;
        }
    };
    let (input, output) = match format_bytes(args, &name, bytes, reporter) {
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
    args: &FmtArgs, name: &str, bytes: Vec<u8>, reporter: &Reporter,
) -> ControlFlow<Outcome, (String, String)> {
    let Ok(input) = String::from_utf8(bytes) else {
        reporter.error(name, "not valid UTF-8, left unchanged");
        return ControlFlow::Break(Outcome::Failed);
    };
    let output = match format(&input) {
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

struct Reporter {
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
    /// `error`, in bold red if stderr gets color.
    fn error_label(&self) -> String {
        if self.color_stderr {
            format!("{BOLD}{RED}error{RESET}")
        } else {
            "error".to_owned()
        }
    }

    fn error(&self, name: &str, message: &str) {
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
