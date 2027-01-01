//! The `agentexplain` command.

mod claude_code;
mod cost_report;
mod local_time;
mod pricing;
mod reading;
mod report;
mod session;
mod store;
mod timeline;
mod timing;
mod updates;

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use cost_report::Extras;
use reading::{HashingReader, Reading, SavedLog, WaitingLog, read_all, read_together};
use report::DraftRun;
use schema_checker::draft::{approved_data_names, describe_changes, draft_schema};
use schema_checker::names::{Names, find_data_names};
use schema_checker::schema::{self, Schema};
use schema_checker::semantic;
use schema_checker::shape::{RawShape, Shape};
use store::{Approved, FileDetails, LogRead, Store};
use timing::Timing;

/// Where the approved schema is in the source code.
const SCHEMA_FILE: &str = "crates/schema-checker/definitions/claude-code/log-schema.json";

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
    /// Show what a session would have cost at API rates, and how long its responses took
    Analyze {
        /// The session to read (a .jsonl file)
        path: PathBuf,
        /// Also list every prompt, with its time and cost
        #[arg(long)]
        details: bool,
        /// Also compare with the cost and time Claude Code saved, where it saved them
        #[arg(long)]
        compare: bool,
    },
    /// Compare a folder of logs with the approved schema and draft an update
    DraftSchema {
        /// The folder of session logs to read (.jsonl files)
        folder: PathBuf,
        #[command(flatten)]
        options: DraftOptions,
    },
}

#[derive(Args)]
struct DraftOptions {
    /// Save the draft to a new file. An existing file is never replaced
    #[arg(long)]
    out: Option<PathBuf>,
    /// List every change waiting for approval, not only the new ones
    #[arg(long)]
    all: bool,
    /// Write every change into the approved schema file
    #[arg(long, value_name = "SCHEMA FILE", conflicts_with = "out")]
    approve: Option<PathBuf>,
    /// Read every log again, even those that haven't changed
    #[arg(long)]
    reread: bool,
}

fn main() -> ExitCode {
    let timing = Timing::start();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Shape { path } => show_shape(&path, timing),
        Command::Analyze {
            path,
            details,
            compare,
        } => show_cost(&path, &Extras { details, compare }, timing),
        Command::DraftSchema { folder, options } => show_draft(&folder, &options, timing),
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

fn show_cost(path: &Path, extras: &Extras, mut timing: Timing) -> Result<(), Box<dyn Error>> {
    let prices = pricing::anthropic()?;
    let inputs = semantic::claude_code(&claude_code::METRICS)?;
    let path = fs::canonicalize(path)?;
    let subagents = claude_code::subagent_folder(&path);
    let mut logs = vec![path];
    if subagents.is_dir() {
        logs.extend(find_logs(&subagents)?);
    }
    timing.end_step("get ready");

    let mut usages = Vec::new();
    let mut details = Vec::new();
    for (position, path) in logs.iter().enumerate() {
        let file = FileDetails::of(path)?;
        let mut log = HashingReader::new(File::open(path)?);
        let mut usage = claude_code::read_usage(BufReader::new(&mut log), &inputs)?;
        if position > 0 {
            usage.started_by = claude_code::started_by(path);
        }
        // The database keeps which log was read, but no keys or costs from it.
        let shape = Shape {
            session_id: usage.session_id.clone(),
            ..Shape::default()
        };
        details.push((file, shape, log.place(0, None)));
        usages.push(usage);
    }
    session::link_subagents(&mut usages);
    timing.end_step("read the logs");
    let sent_at: Vec<u64> = usages[0]
        .prompts
        .iter()
        .map(|prompt| prompt.sent_at)
        .collect();
    let sent = local_time::local_times(&sent_at)?;
    print!(
        "{}",
        cost_report::cost_report(&usages, &sent, &prices, extras)
    );
    timing.end_step("print the report");

    let mut logs_read = Vec::new();
    for ((path, usage), (file, shape, place)) in logs.iter().zip(&usages).zip(&details) {
        logs_read.push(LogRead {
            agent: AGENT,
            path,
            file,
            shape,
            lines_read: usage.line_count,
            place,
        });
    }
    save_run(&mut Store::open()?, "analyze", &logs_read, None, timing)
}

fn show_draft(
    typed_folder: &Path,
    options: &DraftOptions,
    mut timing: Timing,
) -> Result<(), Box<dyn Error>> {
    let approved = schema::claude_code()?;
    // The full path, so a log is recognized however the folder was typed.
    let folder = fs::canonicalize(typed_folder)?;
    let mut logs = Vec::new();
    for path in find_logs(&folder)? {
        let file = FileDetails::of(&path)?;
        logs.push((path, file));
    }
    timing.end_step("get ready");

    let mut store = Store::open()?;
    let mut saved = store.saved(&approved.agent, &logs)?;
    let mut shapes_before = Vec::new();
    for log in &mut saved {
        if let Some(found) = log {
            shapes_before.push(found.shape.clone());
            if options.reread || !found.is_current {
                *log = None;
            }
        }
    }
    timing.end_step("look up saved logs");

    let (shapes, readings) = read_changed(&logs, saved, &approved, &mut timing)?;

    let draft = draft_schema(&approved, &shapes);
    let changes = describe_changes(&approved, &draft);
    let draft_before = draft_schema(&approved, &shapes_before);
    let changes_before = describe_changes(&approved, &draft_before);
    let mut new_changes = changes.clone();
    new_changes.retain(|change| !changes_before.contains(change));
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
    let draft_run = DraftRun {
        read: &read,
        skipped,
        changes: &changes,
        new_changes: &new_changes,
    };
    print!("{}", report::draft_report(&draft_run, options.all));
    if let Some(out) = &options.out {
        let mut file = File::create_new(out)?;
        file.write_all(schema::to_text(&draft).as_bytes())?;
        println!("Saved the draft. The approved schema hasn't changed.");
    }
    let mut now_approved = &approved;
    if let Some(file) = &options.approve {
        approve(file, &approved, &draft)?;
        now_approved = &draft;
        println!(
            "Approved {} changes. To review them, run: git diff",
            changes.len()
        );
    } else if !changes.is_empty() {
        print!("{}", report::next_commands(typed_folder, SCHEMA_FILE));
    }
    timing.end_step("print the report");

    save_run(
        &mut store,
        "draft-schema",
        &logs_read,
        Some(&Approved {
            before: &approved,
            now: now_approved,
        }),
        timing,
    )
}

/// Writes the draft over the approved schema. Refuses if the file isn't the one
/// this program was built with, because it could have edits the draft lacks.
fn approve(file: &Path, approved: &Schema, draft: &Schema) -> Result<(), Box<dyn Error>> {
    let current = fs::read_to_string(file)?;
    if current.replace("\r\n", "\n") != schema::to_text(approved) {
        return Err(
            "that file isn't the schema this program was built with. Nothing was approved".into(),
        );
    }
    let mut text = schema::to_text(draft);
    if current.contains("\r\n") {
        text = text.replace('\n', "\r\n");
    }
    fs::write(file, text)?;
    Ok(())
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
        let mut waiting = Vec::new();
        for (((path, _), saved), reading) in logs.iter().zip(&mut saved).zip(&mut readings) {
            let is_unchanged = saved.as_ref().is_some_and(|log| log.is_unchanged);
            if reading.is_none() && !is_unchanged {
                waiting.push(WaitingLog {
                    path,
                    saved,
                    reading,
                });
            }
        }
        read_together(waiting)?;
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
    approved: Option<&Approved>,
    mut timing: Timing,
) -> Result<(), Box<dyn Error>> {
    let is_first = store.has_no_runs()?;
    let run_id = store.save(command, timing.started_at, logs, approved)?;
    timing.end_step("save to database");
    store.save_timing(run_id, &timing)?;
    if is_first {
        eprint!("{}", store.welcome());
    }
    Ok(())
}
