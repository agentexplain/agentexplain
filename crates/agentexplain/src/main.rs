//! The `agentexplain` command.

mod report;

use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use schema_checker::shape::{Shape, read_shape};

#[derive(Parser)]
#[command(version, about = "Local-first cost profiler for AI coding agents.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List a log's record types, fields and value types, but not its contents
    Shape {
        /// The session log to read (a .jsonl file)
        path: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Shape { path } => show_shape(&path),
    }
}

fn show_shape(path: &Path) -> ExitCode {
    match read_log(path) {
        Ok(shape) => {
            print!("{}", report::shape_report(&shape));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Can't read the log: {}", error.kind());
            ExitCode::from(2)
        }
    }
}

fn read_log(path: &Path) -> io::Result<Shape> {
    let file = File::open(path)?;
    read_shape(BufReader::new(file))
}
