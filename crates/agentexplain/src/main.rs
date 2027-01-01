//! The `agentexplain` command.

mod report;
mod store;
mod timing;

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use schema_checker::draft::{approved_data_names, describe_changes, draft_schema};
use schema_checker::names::{Names, find_data_names};
use schema_checker::schema::{self, Schema};
use schema_checker::shape::{Shape, read_shape};
use schema_checker::versions::read_versions;
use store::{FileDetails, LogRead, Store};
use timing::Timing;

/// The only agent whose logs we can read so far.
const AGENT: &str = "claude-code";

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
    /// Compare a folder of logs with the approved schema and draft an update
    DraftSchema {
        /// The folder of session logs to read (.jsonl files)
        folder: PathBuf,
        /// Save the draft to a new file. An existing file is never replaced
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let timing = Timing::start();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Shape { path } => show_shape(&path, timing),
        Command::DraftSchema { folder, out } => show_draft(&folder, out.as_deref(), timing),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::from(2)
        }
    }
}

fn show_shape(path: &Path, mut timing: Timing) -> Result<(), Box<dyn Error>> {
    let file = FileDetails::of(path)?;
    timing.end_step("get ready");
    let shape = read_log(path, &Names::AsWritten, &mut timing)?;
    print!("{}", report::shape_report(&shape));
    timing.end_step("print the report");

    let log = LogRead {
        agent: AGENT,
        path: &fs::canonicalize(path)?,
        file: &file,
        shape: &shape,
    };
    save_run("shape", &[log], None, timing)
}

fn show_draft(folder: &Path, out: Option<&Path>, mut timing: Timing) -> Result<(), Box<dyn Error>> {
    let approved = schema::claude_code()?;
    // The full path, so a log is recognized however the folder was typed.
    let folder = fs::canonicalize(folder)?;
    let logs = find_logs(&folder)?;
    let mut files = Vec::new();
    for log in &logs {
        files.push(FileDetails::of(log)?);
    }
    timing.end_step("get ready");

    let mut places = approved_data_names(&approved);
    for log in &logs {
        find_data_names(open(log)?, &mut places)?;
    }
    let names = Names::Grouped(places);
    timing.end_step("find data names");

    let mut shapes = Vec::new();
    for log in &logs {
        shapes.push(read_log(log, &names, &mut timing)?);
    }

    let draft = draft_schema(&approved, &shapes);
    let changes = describe_changes(&approved, &draft);
    timing.end_step("compare with schema");

    print!("{}", report::draft_report(&shapes, &changes));
    if let Some(out) = out {
        let mut file = File::create_new(out)?;
        file.write_all(schema::to_text(&draft).as_bytes())?;
        println!("Saved the draft. The approved schema hasn't changed.");
    }
    timing.end_step("print the report");

    let mut logs_read = Vec::new();
    for ((path, file), shape) in logs.iter().zip(&files).zip(&shapes) {
        logs_read.push(LogRead {
            agent: &approved.agent,
            path,
            file,
            shape,
        });
    }
    save_run("draft-schema", &logs_read, Some(&approved), timing)
}

fn find_logs(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut logs = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ending| ending == "jsonl") {
            logs.push(path);
        }
    }
    logs.sort();
    Ok(logs)
}

fn read_log(path: &Path, names: &Names, timing: &mut Timing) -> io::Result<Shape> {
    let versions = read_versions(open(path)?)?;
    timing.end_step("work out versions");
    let shape = read_shape(open(path)?, &versions, names)?;
    timing.end_step("count records and keys");
    Ok(shape)
}

/// Saves the run, then how long each step took, including the saving.
fn save_run(
    command: &str,
    logs: &[LogRead],
    approved: Option<&Schema>,
    mut timing: Timing,
) -> Result<(), Box<dyn Error>> {
    let mut store = Store::open()?;
    let run_id = store.save(command, timing.started_at, logs, approved)?;
    timing.end_step("save to database");
    store.save_timing(run_id, &timing)
}

fn open(path: &Path) -> io::Result<BufReader<File>> {
    Ok(BufReader::new(File::open(path)?))
}
