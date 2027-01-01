//! Counts what a log is made of: its record types, fields and value types.

use std::collections::BTreeMap;
use std::io::{self, BufRead};

use serde_json::{Map, Value};

use crate::claude_code;
use crate::lines::{Line, read_lines};
use crate::names::Names;
use crate::versions::Versions;

/// The shape of one log.
#[derive(Default)]
pub struct Shape {
    pub groups: BTreeMap<GroupKey, Group>,
    pub unreadable_lines: Vec<UnreadableLine>,
    pub line_count: usize,
    /// The agent's own ID for the session, if any record gives it.
    pub session_id: Option<String>,
}

/// Records are grouped by type and by the version that wrote them, because
/// one log can hold several versions.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct GroupKey {
    pub record_type: Option<String>,
    pub versions: Versions,
}

impl GroupKey {
    pub fn type_label(&self) -> String {
        self.record_type.clone().unwrap_or("(no type)".to_string())
    }
}

#[derive(Default)]
pub struct Group {
    pub record_count: usize,
    pub fields: Fields,
}

/// For each field path, how often each value type was seen there.
pub type Fields = BTreeMap<String, BTreeMap<&'static str, usize>>;

/// Holds no text from the line, so it is always safe to print.
pub struct UnreadableLine {
    pub line_number: usize,
    pub problem: &'static str,
}

/// `versions` comes from `read_versions` on the same log. Fails only if the
/// file itself can't be read. A bad line is noted, and reading continues.
pub fn read_shape(log: impl BufRead, versions: &[Versions], names: &Names) -> io::Result<Shape> {
    let mut shape = Shape::default();
    read_lines(log, |line| {
        // A log still being written can have grown since its versions were
        // read. New lines come from the latest version.
        let line_versions = versions.get(shape.line_count).or(versions.last());
        shape.line_count += 1;
        match line {
            Line::Record(record) => {
                if shape.session_id.is_none() {
                    shape.session_id = claude_code::session_id(&record);
                }
                let line_versions = line_versions.cloned().unwrap_or_default();
                add_record(&mut shape, &record, line_versions, names);
            }
            Line::Unreadable(problem) => shape.unreadable_lines.push(UnreadableLine {
                line_number: shape.line_count,
                problem,
            }),
            Line::Blank => {}
        }
    })?;
    Ok(shape)
}

fn add_record(shape: &mut Shape, record: &Map<String, Value>, versions: Versions, names: &Names) {
    let key = GroupKey {
        record_type: claude_code::record_type(record),
        versions,
    };
    let group = shape.groups.entry(key).or_default();
    group.record_count += 1;
    add_object(&mut group.fields, "", record, names);
}

fn add_object(fields: &mut Fields, path: &str, object: &Map<String, Value>, names: &Names) {
    for (name, value) in object {
        match names {
            Names::Grouped(_) if claude_code::holds_tool_settings(path) => {
                // Stop here: anything deeper belongs to the tool as well.
                count(fields, &join(path, "*"), value);
            }
            Names::Grouped(places) if places.contains(path) => {
                add_value(fields, &join(path, "*"), value, names);
            }
            _ => add_value(fields, &join(path, name), value, names),
        }
    }
}

fn add_value(fields: &mut Fields, path: &str, value: &Value, names: &Names) {
    count(fields, path, value);
    match value {
        Value::Object(object) => add_object(fields, path, object, names),
        Value::Array(items) => {
            let item_path = format!("{path}[]");
            for item in items {
                add_value(fields, &item_path, item, names);
            }
        }
        _ => {}
    }
}

fn count(fields: &mut Fields, path: &str, value: &Value) {
    let types = fields.entry(path.to_string()).or_default();
    *types.entry(type_name(value)).or_default() += 1;
}

pub fn join(object_path: &str, name: &str) -> String {
    if object_path.is_empty() {
        name.to_string()
    } else {
        format!("{object_path}.{name}")
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true/false",
        Value::Number(_) => "number",
        Value::String(_) => "text",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    }
}
