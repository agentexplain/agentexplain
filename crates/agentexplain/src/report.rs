//! Turns results into the text that gets printed.

use std::path::Path;

use schema_checker::shape::{Group, GroupKey, Shape};
use schema_checker::versions::label;

use crate::reading::Reading;
use crate::store::BUILD;

pub fn shape_report(shape: &Shape) -> String {
    let mut report = String::new();
    if shape.groups.is_empty() {
        report.push_str("No records found\n");
    }
    for (key, group) in &shape.groups {
        report.push_str(&group_report(key, group));
    }
    for line in &shape.unreadable_lines {
        let note = if line.line_number == shape.line_count {
            " (last line, may still be being written)"
        } else {
            ""
        };
        report.push_str(&format!(
            "Line {}: {}{note}\n",
            line.line_number, line.problem
        ));
    }
    report
}

/// What `draft-schema` did and found.
pub struct DraftRun<'a> {
    pub read: &'a [&'a Reading],
    pub skipped: usize,
    /// Every difference from the approved schema.
    pub changes: &'a [String],
    /// The ones that weren't there last time.
    pub new_changes: &'a [String],
}

/// Lists the changes first, so the summary is what stays on screen.
pub fn draft_report(run: &DraftRun, list_all: bool) -> String {
    let (title, listed) = if list_all {
        ("All changes waiting for approval:", run.changes)
    } else {
        ("New since the last run:", run.new_changes)
    };
    let mut report = String::new();
    if !listed.is_empty() {
        report.push_str(&format!("{title}\n"));
        for change in listed {
            report.push_str(&format!("  {change}\n"));
        }
        report.push('\n');
    }

    let records: usize = run.read.iter().map(|log| log.raw.record_count()).sum();
    let unreadable: usize = run.read.iter().map(|log| log.raw.unreadable_count()).sum();
    let continued = run.read.iter().filter(|log| log.place.from > 0).count();
    report.push_str(&format!(
        "Read {} logs, {records} records\n",
        run.read.len()
    ));
    if continued > 0 {
        report.push_str(&format!("Read only the new part of {continued} logs\n"));
    }
    if run.skipped > 0 {
        report.push_str(&format!(
            "Skipped {} logs that haven't changed\n",
            run.skipped
        ));
    }
    if unreadable > 0 {
        report.push_str(&format!("Skipped {unreadable} unreadable lines\n"));
    }
    let new = match run.new_changes.len() {
        0 => "none".to_string(),
        count => count.to_string(),
    };
    match run.changes.len() {
        0 => report.push_str("No changes waiting for approval\n"),
        count => report.push_str(&format!(
            "{count} changes waiting for approval, {new} of them new\n"
        )),
    }
    report
}

/// The commands for seeing and approving changes. They are run from the source
/// code, because that is where the approved schema is.
pub fn next_commands(folder: &Path, schema_file: &str) -> String {
    let release = if BUILD == "optimized" {
        "--release "
    } else {
        ""
    };
    let command = format!(
        "cargo run {release}--bin agentexplain -- draft-schema \"{}\"",
        folder.display()
    );
    format!(
        "\nTo see them all:\n  {command} --all\n\nTo approve them all:\n  {command} --approve {schema_file}\n"
    )
}

fn group_report(key: &GroupKey, group: &Group) -> String {
    let record_type = key.type_label();
    let version = label(&key.versions);
    let mut report = format!(
        "{record_type}, version {version}: {} records\n",
        group.record_count
    );
    for (path, types) in &group.fields {
        let counts: Vec<String> = types
            .iter()
            .map(|(type_name, count)| format!("{type_name} x{count}"))
            .collect();
        report.push_str(&format!("  {path}: {}\n", counts.join(", ")));
    }
    report.push('\n');
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use schema_checker::draft::{describe_changes, draft_schema};
    use schema_checker::names::{Names, find_data_names};
    use schema_checker::schema;
    use schema_checker::shape::read_log;

    #[test]
    fn private_text_never_appears() {
        // SECRET stands in for a prompt, a file path, a tool input, and a
        // broken line. Field names are always shown, so none are planted there.
        let log = r#"{"type":"user","message":{"content":"SECRET prompt"}}
{"type":"user","cwd":"C:/SECRET/file.txt"}
{"type":"assistant","message":{"content":[{"type":"tool_use","input":{"command":"SECRET"}}]}}
{"type":"user","message":"SECRET
"#;
        let shape = read_log(log.as_bytes()).unwrap().shape(&Names::AsWritten);
        let report = shape_report(&shape);

        assert!(!report.contains("SECRET"), "{report}");
        // Proves the log really was read, so the check above means something.
        assert!(report.contains("message.content[].input.command"));
        assert!(report.contains("Line 4: not valid JSON"));
    }

    #[test]
    fn a_draft_lists_new_keys_and_leaves_out_file_names() {
        let log = r#"{"type":"assistant","version":"9.0.0","message":{"usage":{"input_tokens":1,"new_tokens":2}}}
{"type":"file-history-snapshot","brandNew":{"SECRET.md":{"size":1},"SECRET":{"size":2}}}"#;
        let approved = schema::claude_code().unwrap();
        let mut places = BTreeSet::new();
        let raw = read_log(log.as_bytes()).unwrap();
        find_data_names(&[&raw], &mut places);
        let shape = raw.shape(&Names::Grouped(places));

        let draft = draft_schema(&approved, &[shape]);
        let changes = describe_changes(&approved, &draft).join("\n");
        let text = schema::to_text(&draft);

        assert!(changes.contains("new key: assistant message.usage.new_tokens (number)"));
        assert!(changes.contains("new key: file-history-snapshot brandNew.*.size (number)"));
        assert!(!text.contains("SECRET") && !changes.contains("SECRET"));
    }

    #[test]
    fn writing_the_approved_schema_gives_back_the_same_file() {
        let approved = schema::claude_code().unwrap();
        let file = include_str!("../../schema-checker/definitions/claude-code/log-schema.json");
        let written = schema::to_text(&approved);

        for (written, original) in written.lines().zip(file.lines()) {
            assert_eq!(written, original);
        }
        assert_eq!(written.lines().count(), file.lines().count());
    }
}
