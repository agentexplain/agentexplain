//! Everything specific to Claude Code's log format.

use serde_json::{Map, Value};

pub fn record_type(record: &Map<String, Value>) -> Option<String> {
    text_field(record, "type")
}

pub fn version(record: &Map<String, Value>) -> Option<String> {
    text_field(record, "version")
}

fn text_field(record: &Map<String, Value>, name: &str) -> Option<String> {
    let text = record.get(name)?.as_str()?;
    Some(text.to_string())
}
