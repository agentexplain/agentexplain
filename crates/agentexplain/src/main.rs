//! The `agentexplain` command.

mod reading;
mod report;
mod store;
mod timing;

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use reading::{Reading, SavedLog, read_all, read_rest};
use schema_checker::draft::{approved_data_names, describe_changes, draft_schema};
use schema_checker::names::{Names, find_data_names};
use schema_checker::schema::{self, Schema};
use schema_checker::shape::{RawShape, Shape};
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
        /// Read every log again, even those that haven't changed
        #[arg(long)]
        reread: bool,
    },
}

fn main() -> ExitCode {
    let timing = Timing::start();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Shape { path } => show_shape(&path, timing),
        Command::DraftSchema {
            folder,
            out,
            reread,
        } => show_draft(&folder, out.as_deref(), reread, timing),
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
    let reading = read_all(File::open(path)?)?;
    let shape = reading.raw.shape(&Names::AsWritten);
    timing.end_step("read the logs");
    print!("{}", report::shape_report(&shape));
    timing.end_step("print the report");

    let log = LogRead {
        agent: AGENT,
        path: &fs::canonicalize(path)?,
        file: &file,
        shape: &shape,
        lines_read: reading.raw.line_count(),
        place: &reading.place,
    };
    save_run(&mut Store::open()?, "shape", &[log], None, timing)
}

fn show_draft(
    folder: &Path,
    out: Option<&Path>,
    reread: bool,
    mut timing: Timing,
) -> Result<(), Box<dyn Error>> {
    let approved = schema::claude_code()?;
    // The full path, so a log is recognized however the folder was typed.
    let folder = fs::canonicalize(folder)?;
    let mut logs = Vec::new();
    for path in find_logs(&folder)? {
        let file = FileDetails::of(&path)?;
        logs.push((path, file));
    }
    timing.end_step("get ready");

    let mut store = Store::open()?;
    let saved = if reread {
        logs.iter().map(|_| None).collect()
    } else {
        store.saved(&approved.agent, &logs)?
    };
    timing.end_step("look up saved logs");

    let (shapes, readings) = read_changed(&logs, saved, &approved, &mut timing)?;

    let draft = draft_schema(&approved, &shapes);
    let changes = describe_changes(&approved, &draft);
    timing.end_step("compare with schema");

    let mut logs_read = Vec::new();
    for (((path, file), shape), reading) in logs.iter().zip(&shapes).zip(&readings) {
        if let Some(reading) = reading {
            logs_read.push(LogRead {
                agent: &approved.agent,
                path,
                file,
                shape,
                lines_read: reading.raw.line_count(),
                place: &reading.place,
            });
        }
    }
    let skipped = logs.len() - logs_read.len();
    let read: Vec<&Reading> = readings.iter().flatten().collect();
    print!("{}", report::draft_report(&read, skipped, &changes));
    if let Some(out) = out {
        let mut file = File::create_new(out)?;
        file.write_all(schema::to_text(&draft).as_bytes())?;
        println!("Saved the draft. The approved schema hasn't changed.");
    }
    timing.end_step("print the report");

    save_run(
        &mut store,
        "draft-schema",
        &logs_read,
        Some(&approved),
        timing,
    )
}

/// What was read of each log, if anything was.
type Readings = Vec<Option<Reading>>;

/// Reads what isn't saved yet. Returns the shape of every log.
fn read_changed(
    logs: &[(PathBuf, FileDetails)],
    mut saved: Vec<Option<SavedLog>>,
    approved: &Schema,
    timing: &mut Timing,
) -> Result<(Vec<Shape>, Readings), Box<dyn Error>> {
    let mut readings: Readings = logs.iter().map(|_| None).collect();
    let names = loop {
        for (((path, _), saved), reading) in logs.iter().zip(&mut saved).zip(&mut readings) {
            if reading.is_some() || saved.as_ref().is_some_and(|log| log.is_unchanged) {
                continue;
            }
            if let Some(log) = saved {
                *reading = read_rest(File::open(path)?, &log.place)?;
            }
            if reading.is_none() {
                *saved = None;
                *reading = Some(read_all(File::open(path)?)?);
            }
        }
        timing.end_step("read the logs");

        let mut places = approved_data_names(approved);
        for log in saved.iter().flatten() {
            places.extend(log.shape.data_places());
        }
        let read: Vec<&RawShape> = readings.iter().flatten().map(|log| &log.raw).collect();
        find_data_names(&read, &mut places);

        // What was just read can show that names saved earlier are data. Those
        // logs have to be read in full, so the names are written as `*`.
        let mut outdated = false;
        for (saved, reading) in saved.iter_mut().zip(&mut readings) {
            if saved
                .as_ref()
                .is_some_and(|log| log.shape.has_ungrouped_names(&places))
            {
                *saved = None;
                *reading = None;
                outdated = true;
            }
        }
        if !outdated {
            break Names::Grouped(places);
        }
    };

    let mut shapes = Vec::new();
    for (saved, reading) in saved.into_iter().zip(&readings) {
        let mut shape = saved.map(|log| log.shape).unwrap_or_default();
        if let Some(reading) = reading {
            if let Some(part) = &reading.already_saved
                && !shape.subtract(&part.shape(&names))
            {
                return Err(
                    "the saved counts don't match a log. Run this again with --reread".into(),
                );
            }
            shape.add(&reading.raw.shape(&names));
        }
        shapes.push(shape);
    }
    timing.end_step("group data names");
    Ok((shapes, readings))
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

/// Saves the run, then how long each step took, including the saving.
fn save_run(
    store: &mut Store,
    command: &str,
    logs: &[LogRead],
    approved: Option<&Schema>,
    mut timing: Timing,
) -> Result<(), Box<dyn Error>> {
    let run_id = store.save(command, timing.started_at, logs, approved)?;
    timing.end_step("save to database");
    store.save_timing(run_id, &timing)
}
