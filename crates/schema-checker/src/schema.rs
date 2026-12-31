//! The file that describes a log format we know.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

const CLAUDE_CODE: &str = include_str!("../definitions/claude-code/log-schema.json");

#[derive(Clone, Deserialize)]
pub struct Schema {
    pub agent: String,
    /// The newest version we have looked at.
    pub checked_through: String,
    /// How much we have looked at for each version.
    pub checked: BTreeMap<String, Checked>,
    pub record_types: BTreeMap<String, Keys>,
}

/// Every key in one record type, by its path.
pub type Keys = BTreeMap<String, Key>;

#[derive(Clone, Default, Deserialize)]
pub struct Checked {
    pub logs: usize,
    pub records: BTreeMap<String, usize>,
}

#[derive(Clone, Deserialize)]
pub struct Key {
    pub types: BTreeSet<String>,
    /// Left out for list items and `*`, where it has no meaning.
    pub required: Option<bool>,
    pub first_seen: Vec<String>,
    pub last_seen: Option<Vec<String>>,
}

/// The approved schema for Claude Code, built into the program.
pub fn claude_code() -> Result<Schema, serde_json::Error> {
    serde_json::from_str(CLAUDE_CODE)
}

/// Writes one key per line, so git shows exactly which keys changed.
pub fn to_text(schema: &Schema) -> String {
    let checked: Vec<String> = schema
        .checked
        .iter()
        .map(|(version, checked)| format!("    {}: {}", quote(version), checked_text(checked)))
        .collect();
    let record_types: Vec<String> = schema
        .record_types
        .iter()
        .map(|(name, keys)| format!("    {}: {{\n{}\n    }}", quote(name), keys_text(keys)))
        .collect();
    format!(
        "{{\n  \"agent\": {},\n  \"checked_through\": {},\n  \"checked\": {{\n{}\n  }},\n  \"record_types\": {{\n{}\n  }}\n}}\n",
        quote(&schema.agent),
        quote(&schema.checked_through),
        checked.join(",\n"),
        record_types.join(",\n"),
    )
}

fn checked_text(checked: &Checked) -> String {
    let records: Vec<String> = checked
        .records
        .iter()
        .map(|(record_type, count)| format!("{}: {count}", quote(record_type)))
        .collect();
    format!(
        "{{ \"logs\": {}, \"records\": {{ {} }} }}",
        checked.logs,
        records.join(", ")
    )
}

fn keys_text(keys: &Keys) -> String {
    let lines: Vec<String> = keys
        .iter()
        .map(|(path, key)| format!("      {}: {{ {} }}", quote(path), key_text(key)))
        .collect();
    lines.join(",\n")
}

fn key_text(key: &Key) -> String {
    let mut parts = vec![format!("\"types\": {}", list_text(&key.types))];
    if let Some(required) = key.required {
        parts.push(format!("\"required\": {required}"));
    }
    parts.push(format!("\"first_seen\": {}", list_text(&key.first_seen)));
    if let Some(last_seen) = &key.last_seen {
        parts.push(format!("\"last_seen\": {}", list_text(last_seen)));
    }
    parts.join(", ")
}

fn list_text<'a>(items: impl IntoIterator<Item = &'a String>) -> String {
    let quoted: Vec<String> = items.into_iter().map(|item| quote(item)).collect();
    format!("[{}]", quoted.join(", "))
}

/// Adds quotes, and escapes any character JSON needs escaped.
fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}
