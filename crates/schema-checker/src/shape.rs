//! Reads a log one line at a time and counts what it is made of.

use std::collections::BTreeMap;
use std::io::{self, BufRead};

use serde_json::{Map, Value};

use crate::claude_code;

const HIDDEN_NAME: &str = "(name hidden)";

/// The shape of one log.
#[derive(Default)]
pub struct Shape {
    pub groups: BTreeMap<GroupKey, Group>,
    pub unreadable_lines: Vec<UnreadableLine>,
    pub line_count: usize,
}

/// Records are grouped by type and by the version that wrote them, because
/// one log can hold several versions.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct GroupKey {
    pub record_type: Option<String>,
    pub version: Option<String>,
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

/// Fails only if the file itself can't be read. A bad line is noted, and
/// reading continues.
pub fn read_shape(log: impl BufRead) -> io::Result<Shape> {
    let mut shape = Shape::default();
    for line in log.split(b'\n') {
        let line = line?;
        shape.line_count += 1;
        if !line.trim_ascii().is_empty() {
            add_line(&mut shape, &line);
        }
    }
    Ok(shape)
}

fn add_line(shape: &mut Shape, line: &[u8]) {
    // The parser's own error is dropped because it can quote the line.
    let problem = match serde_json::from_slice(line) {
        Ok(Value::Object(record)) => {
            add_record(shape, &record);
            return;
        }
        Ok(_) => "not a JSON object",
        Err(_) => "not valid JSON",
    };
    shape.unreadable_lines.push(UnreadableLine {
        line_number: shape.line_count,
        problem,
    });
}

fn add_record(shape: &mut Shape, record: &Map<String, Value>) {
    let key = GroupKey {
        record_type: claude_code::record_type(record),
        version: claude_code::version(record),
    };
    let group = shape.groups.entry(key).or_default();
    group.record_count += 1;
    add_object(&mut group.fields, "", record);
}

fn add_object(fields: &mut Fields, object_path: &str, object: &Map<String, Value>) {
    for (name, value) in object {
        if claude_code::has_fixed_names(object_path) && looks_like_a_field_name(name) {
            add_value(fields, &join(object_path, name), value);
        } else {
            // Stop here: anything deeper could be private too.
            count(fields, &join(object_path, HIDDEN_NAME), value);
        }
    }
}

fn add_value(fields: &mut Fields, path: &str, value: &Value) {
    count(fields, path, value);
    match value {
        Value::Object(object) => add_object(fields, path, object),
        Value::Array(items) => {
            let item_path = format!("{path}[]");
            for item in items {
                add_value(fields, &item_path, item);
            }
        }
        _ => {}
    }
}

fn count(fields: &mut Fields, path: &str, value: &Value) {
    let types = fields.entry(path.to_string()).or_default();
    *types.entry(type_name(value)).or_default() += 1;
}

fn join(object_path: &str, name: &str) -> String {
    if object_path.is_empty() {
        name.to_string()
    } else {
        format!("{object_path}.{name}")
    }
}

fn looks_like_a_field_name(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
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
