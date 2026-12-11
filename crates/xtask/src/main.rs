//! Repository tasks, run with `cargo xtask <task>`.
//!
//! This crate is never a dependency of anything. It is the only crate in the workspace that may
//! need Docker, the network or heavy dependencies.

mod gen_db;
mod oracle;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "cargo xtask", arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Debug, Subcommand)]
enum Task {
    /// Run the oracle cases through `nginx -t` in Docker and record the results.
    ///
    /// Writes each case's `[case.recorded]` table back into its file. Exits with 1 if a recorded
    /// result disagrees with the case's `expect`.
    Oracle {
        /// Case files to run. Default: every `tests/oracle/*.toml`.
        files: Vec<PathBuf>,
    },
    /// Generate the directive database from the nginx.org docs and the nginx C sources.
    ///
    /// Clones nginx, nginx.org and njs into `target/xtask/sources/` (or updates the clones), then
    /// writes `crates/nginx-conf-lang/data/nginx.json` and the cross-check report
    /// `crates/nginx-conf-lang/data/nginx-cross-check.txt`.
    GenDb {
        /// Use the existing clones as they are, without fetching.
        #[arg(long)]
        offline: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.task {
        Task::Oracle { files } => oracle::run(&workspace_root(), &files),
        Task::GenDb { offline } => gen_db::run(&workspace_root(), !offline),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}
