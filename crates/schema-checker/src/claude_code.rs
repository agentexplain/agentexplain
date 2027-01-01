//! Everything specific to Claude Code's log format.

use serde_json::{Map, Value};

pub fn record_type(record: &Map<String, Value>) -> Option<String> {
    text_field(record, "type")
}

pub fn version(record: &Map<String, Value>) -> Option<String> {
    text_field(record, "version")
}

pub fn session_id(record: &Map<String, Value>) -> Option<String> {
    text_field(record, "sessionId")
}

/// The names inside these objects were chosen by whoever wrote each tool, so
/// they change with the tools a person has. They aren't part of the log format.
pub fn holds_tool_settings(path: &str) -> bool {
    let is_tool_input = matches!(
        path,
        "message.content[].input" | "input" | "call.input" | "wireToolInputs.*"
    );
    is_tool_input || path == "input_schema" || path.ends_with(".input_schema")
}

/// Tool call IDs and model names.
pub fn is_generated_name(name: &str) -> bool {
    name.starts_with("toolu_") || name.starts_with("claude-")
}

fn text_field(record: &Map<String, Value>, name: &str) -> Option<String> {
    let text = record.get(name)?.as_str()?;
    Some(text.to_string())
}
