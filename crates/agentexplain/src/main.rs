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
use schema_checker::shape::{RawShape, Shape, read_log};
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
    let shape = read_log(open(path)?)?.shape(&Names::AsWritten);
    timing.end_step("read the logs");
    print!("{}", report::shape_report(&shape));
    timing.end_step("print the report");

    let log = LogRead {
        agent: AGENT,
        path: &fs::canonicalize(path)?,
        file: &file,
        shape: &shape,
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
        store.unchanged(&approved.agent, &logs)?
    };
    timing.end_step("look for unchanged logs");

    let results = read_changed(&logs, saved, &approved, &mut timing)?;
    let mut shapes = Vec::new();
    let mut was_read = Vec::new();
    for (shape, read) in results {
        shapes.push(shape);
        was_read.push(read);
    }

    let draft = draft_schema(&approved, &shapes);
    let changes = describe_changes(&approved, &draft);
    timing.end_step("compare with schema");

    let mut logs_read = Vec::new();
    let mut shapes_read = Vec::new();
    for (((path, file), shape), read) in logs.iter().zip(&shapes).zip(was_read) {
        if read {
            shapes_read.push(shape);
            logs_read.push(LogRead {
                agent: &approved.agent,
                path,
                file,
                shape,
            });
        }
    }
    let skipped = logs.len() - logs_read.len();
    print!("{}", report::draft_report(&shapes_read, skipped, &changes));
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

/// Reads each log that has nothing saved. Returns every log's shape, and
/// whether the log was read.
fn read_changed(
    logs: &[(PathBuf, FileDetails)],
    mut saved: Vec<Option<Shape>>,
    approved: &Schema,
    timing: &mut Timing,
) -> io::Result<Vec<(Shape, bool)>> {
    let mut raw_shapes: Vec<Option<RawShape>> = logs.iter().map(|_| None).collect();
    let names = loop {
        for (((path, _), saved), raw) in logs.iter().zip(&saved).zip(&mut raw_shapes) {
            if saved.is_none() && raw.is_none() {
                *raw = Some(read_log(open(path)?)?);
            }
        }
        timing.end_step("read the logs");

        let mut places = approved_data_names(approved);
        for shape in saved.iter().flatten() {
            places.extend(shape.data_places());
        }
        let read: Vec<&RawShape> = raw_shapes.iter().flatten().collect();
        find_data_names(&read, &mut places);

        // A log just read can show that names saved from another log are data.
        // That log has to be read again, so its names are written as `*`.
        let mut outdated = false;
        for shape in &mut saved {
            if shape
                .as_ref()
                .is_some_and(|shape| shape.has_ungrouped_names(&places))
            {
                *shape = None;
                outdated = true;
            }
        }
        if !outdated {
            break Names::Grouped(places);
        }
    };

    let mut results = Vec::new();
    for (saved, raw) in saved.into_iter().zip(raw_shapes) {
        match (saved, raw) {
            (Some(shape), _) => results.push((shape, false)),
            (None, Some(raw)) => results.push((raw.shape(&names), true)),
            (None, None) => {}
        }
    }
    timing.end_step("group data names");
    Ok(results)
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

fn open(path: &Path) -> io::Result<BufReader<File>> {
    Ok(BufReader::new(File::open(path)?))
}
