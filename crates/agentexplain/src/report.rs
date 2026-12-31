//! Turns results into the text that gets printed.

use schema_checker::shape::{Group, GroupKey, Shape};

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

fn group_report(key: &GroupKey, group: &Group) -> String {
    let record_type = key.record_type.as_deref().unwrap_or("(no type)");
    let version = key.version.as_deref().unwrap_or("unknown");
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
    use schema_checker::shape::read_shape;

    #[test]
    fn private_text_never_appears() {
        // SECRET stands in for a prompt, a file path used as a field name,
        // a tool input, and a broken line.
        let log = r#"{"type":"user","message":{"content":"SECRET prompt"}}
{"type":"user","C:/SECRET/file.txt":1,"files":{"SECRET_file":{"SECRET":1}}}
{"type":"assistant","message":{"content":[{"type":"tool_use","input":{"SECRET":"SECRET"}}]}}
{"type":"user","message":"SECRET
"#;
        let shape = read_shape(log.as_bytes()).unwrap();
        let report = shape_report(&shape);

        assert!(!report.contains("SECRET"), "{report}");
        // Proves the log really was read, so the check above means something.
        assert!(report.contains("message.content[].input.(name hidden)"));
        assert!(report.contains("Line 4: not valid JSON"));
    }
}
