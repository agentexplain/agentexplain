//! Everything specific to Claude Code's log format.

use serde_json::{Map, Value};

/// Objects whose field names are set by Claude Code or the Claude API.
/// Anywhere else, a field name could be private (a file path, for example),
/// so it is hidden. The empty path is the record itself.
const OBJECTS_WITH_FIXED_NAMES: [&str; 6] = [
    "",
    "message",
    "message.content[]",
    "message.usage",
    "message.usage.cache_creation",
    "message.usage.server_tool_use",
];

pub fn has_fixed_names(object_path: &str) -> bool {
    OBJECTS_WITH_FIXED_NAMES.contains(&object_path)
}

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
