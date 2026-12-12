//! `nginx-conf`: language server, formatter and checks for Nginx configuration files.
//!
//! The subcommands are described in `docs/design/cli.md`. `fmt` and `lsp` are implemented.

mod disk;
mod fmt;
mod lsp;
mod project;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// The version and the commit built from, set by `build.rs`: `0.1.0 (1e14a26b3c4d)`.
const VERSION: &str = env!("NGINX_CONF_VERSION");

/// Exit code for usage errors, I/O errors and commands that can't run (see `docs/design/cli.md`).
const EXIT_USAGE: u8 = 2;

/// Language server, formatter and checks for Nginx configuration files.
#[derive(Debug, Parser)]
#[command(name = "nginx-conf", version = VERSION, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Language server over stdio (what editors start).
    Lsp {
        /// Write the log here instead of to stderr.
        #[arg(long, value_name = "PATH")]
        log_file: Option<PathBuf>,
    },
    /// Format files, or stdin to stdout.
    #[command(version = VERSION)]
    Fmt(fmt::FmtArgs),
    /// Report diagnostics, for CI.
    Check {
        /// Root config files. Without any, roots are discovered from the current directory.
        paths: Vec<PathBuf>,
    },
    /// Show which server and location handle a request.
    Simulate {
        /// The request URL, e.g. `https://api.example.com/v1/users/42?x=1`.
        url: String,
    },
}

impl Command {
    const fn name(&self) -> &'static str {
        match self {
            Self::Lsp { .. } => "lsp",
            Self::Fmt(_) => "fmt",
            Self::Check { .. } => "check",
            Self::Simulate { .. } => "simulate",
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match &cli.command {
        Command::Fmt(args) => return ExitCode::from(fmt::run(args).code()),
        Command::Lsp { log_file } => return lsp::run(log_file.as_deref()),
        Command::Check { .. } | Command::Simulate { .. } => {}
    }
    eprintln!("nginx-conf {}: not implemented yet", cli.command.name());
    ExitCode::from(EXIT_USAGE)
}
