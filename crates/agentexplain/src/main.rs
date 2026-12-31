//! The `agentexplain` command.

mod report;

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use schema_checker::draft::{approved_data_names, describe_changes, draft_schema};
use schema_checker::names::{Names, find_data_names};
use schema_checker::schema;
use schema_checker::shape::{Shape, read_shape};
use schema_checker::versions::read_versions;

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
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Shape { path } => show_shape(&path),
        Command::DraftSchema { folder, out } => show_draft(&folder, out.as_deref()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::from(2)
        }
    }
}

fn show_shape(path: &Path) -> Result<(), Box<dyn Error>> {
    let shape = read_log(path, &Names::AsWritten)?;
    print!("{}", report::shape_report(&shape));
    Ok(())
}

fn show_draft(folder: &Path, out: Option<&Path>) -> Result<(), Box<dyn Error>> {
    let approved = schema::claude_code()?;
    let logs = find_logs(folder)?;

    let mut places = approved_data_names(&approved);
    for log in &logs {
        find_data_names(open(log)?, &mut places)?;
    }
    let names = Names::Grouped(places);

    let mut shapes = Vec::new();
    for log in &logs {
        shapes.push(read_log(log, &names)?);
    }

    let draft = draft_schema(&approved, &shapes);
    let changes = describe_changes(&approved, &draft);
    print!("{}", report::draft_report(&shapes, &changes));

    if let Some(out) = out {
        let mut file = File::create_new(out)?;
        file.write_all(schema::to_text(&draft).as_bytes())?;
        println!("Saved the draft. The approved schema hasn't changed.");
    }
    Ok(())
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

fn read_log(path: &Path, names: &Names) -> io::Result<Shape> {
    let versions = read_versions(open(path)?)?;
    read_shape(open(path)?, &versions, names)
}

fn open(path: &Path) -> io::Result<BufReader<File>> {
    Ok(BufReader::new(File::open(path)?))
}
