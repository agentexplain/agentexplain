//! Tells names that belong to the log's format from names that are data, such
//! as a file path used as a key.

use std::collections::BTreeSet;
use std::io::{self, BufRead};

use serde_json::{Map, Value};

use crate::claude_code;
use crate::lines::{Line, read_lines};
use crate::shape::join;

/// How to write the names found in a log.
pub enum Names {
    /// Every name, exactly as it appears.
    AsWritten,
    /// `*` in place of names that are data. Holds the paths of the objects
    /// where that happens.
    Grouped(BTreeSet<String>),
}

/// Adds the path of every object in the log whose names are data.
pub fn find_data_names(log: impl BufRead, places: &mut BTreeSet<String>) -> io::Result<()> {
    read_lines(log, |line| {
        if let Line::Record(record) = line {
            search_object("", &record, places);
        }
    })
}

fn search_object(path: &str, object: &Map<String, Value>, places: &mut BTreeSet<String>) {
    if claude_code::holds_tool_settings(path) {
        return;
    }
    // One name that is clearly data is enough: a file called LICENSE looks
    // like an ordinary name, but not when it sits beside README.md.
    if object.keys().any(|name| looks_like_data(name)) {
        places.insert(path.to_string());
    }
    let is_data = places.contains(path);
    for (name, value) in object {
        let name = if is_data { "*" } else { name };
        search_value(&join(path, name), value, places);
    }
}

fn search_value(path: &str, value: &Value, places: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => search_object(path, object, places),
        Value::Array(items) => {
            let item_path = format!("{path}[]");
            for item in items {
                search_value(&item_path, item, places);
            }
        }
        _ => {}
    }
}

fn looks_like_data(name: &str) -> bool {
    let has_unusual_character = name.contains(['/', '\\', '.', ':', '@', ' ']);
    has_unusual_character || claude_code::is_generated_name(name)
}
