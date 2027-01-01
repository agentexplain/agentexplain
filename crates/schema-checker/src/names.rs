//! Tells names that belong to the log's format from names that are data, such
//! as a file path used as a key.

use std::collections::{BTreeMap, BTreeSet};

use crate::claude_code;
use crate::shape::{Node, RawShape, join};

/// How to write the names found in a log.
pub enum Names {
    /// Every name, exactly as it appears.
    AsWritten,
    /// `*` in place of names that are data. Holds the paths of the objects
    /// where that happens.
    Grouped(BTreeSet<String>),
}

/// The objects whose names are already written as `*` in these paths.
pub fn places_in<'a>(paths: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    paths
        .filter_map(|path| path.strip_suffix(".*"))
        .map(|place| place.to_string())
        .collect()
}

/// Adds the path of every object in the logs whose names are data.
pub fn find_data_names(logs: &[&RawShape], places: &mut BTreeSet<String>) {
    let records: Vec<&Node> = logs.iter().flat_map(|log| log.records()).collect();
    search("", &records, places);
}

/// `nodes` is everything found at this path, in every record type and log.
fn search(path: &str, nodes: &[&Node], places: &mut BTreeSet<String>) {
    if claude_code::holds_tool_settings(path) {
        return;
    }
    // One name that is clearly data is enough: a file called LICENSE looks
    // like an ordinary name, but not when it sits beside README.md.
    let mut names = nodes.iter().flat_map(|node| node.names.keys());
    if names.any(|name| looks_like_data(name)) {
        places.insert(path.to_string());
    }
    let is_data = places.contains(path);

    let mut inside: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
    for (name, child) in nodes.iter().flat_map(|node| &node.names) {
        let name = if is_data { "*" } else { name };
        inside.entry(name).or_default().push(child);
    }
    for (name, children) in inside {
        search(&join(path, name), &children, places);
    }

    let items: Vec<&Node> = nodes
        .iter()
        .filter_map(|node| node.items.as_deref())
        .collect();
    if !items.is_empty() {
        search(&format!("{path}[]"), &items, places);
    }
}

fn looks_like_data(name: &str) -> bool {
    let has_unusual_character = name.contains(['/', '\\', '.', ':', '@', ' ']);
    has_unusual_character || claude_code::is_generated_name(name)
}
