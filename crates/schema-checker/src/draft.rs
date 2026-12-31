//! Drafts an updated schema from what was found in some logs.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{Checked, Key, Schema};
use crate::shape::{Fields, Shape};
use crate::versions::{Versions, label};

/// What the logs showed about one record type.
#[derive(Default)]
struct Found {
    record_count: usize,
    fields: Fields,
    /// For each path, the versions of every group of records that had it.
    versions: BTreeMap<String, Vec<Versions>>,
}

/// The objects whose names the approved schema already writes as `*`.
pub fn approved_data_names(schema: &Schema) -> BTreeSet<String> {
    let paths = schema.record_types.values().flat_map(|keys| keys.keys());
    paths
        .filter_map(|path| path.strip_suffix(".*"))
        .map(|place| place.to_string())
        .collect()
}

/// Starts from the approved schema, so keys these logs don't use are
/// kept. The counts of what was checked come from these logs only.
pub fn draft_schema(approved: &Schema, shapes: &[Shape]) -> Schema {
    let mut draft = approved.clone();
    draft.checked = count_checked(shapes);
    for (record_type, found) in combine(shapes) {
        let keys = draft.record_types.entry(record_type).or_default();
        for (path, types) in &found.fields {
            let new = Key {
                types: types.keys().map(|name| name.to_string()).collect(),
                required: is_required(path, &found),
                first_seen: earliest(&found.versions[path]),
                last_seen: None,
            };
            let key = match keys.get(path) {
                Some(old) => update(old, new),
                None => new,
            };
            keys.insert(path.clone(), key);
        }
        for (path, key) in keys.iter_mut() {
            // The object it belongs in was there, but the key wasn't.
            if !found.fields.contains_key(path) && times_possible(path, &found) > 0 {
                key.required = key.required.map(|_| false);
            }
        }
    }
    let newest = shapes
        .iter()
        .flat_map(|shape| shape.groups.keys())
        .flat_map(|group| &group.versions)
        .max_by_key(|version| version_number(version));
    if let Some(newest) = newest
        && version_number(newest) > version_number(&draft.checked_through)
    {
        draft.checked_through = newest.clone();
    }
    draft
}

/// Describes each difference in one line. Empty if nothing changed.
pub fn describe_changes(approved: &Schema, draft: &Schema) -> Vec<String> {
    let mut changes = Vec::new();
    for (record_type, keys) in &draft.record_types {
        let old_keys = approved.record_types.get(record_type);
        if old_keys.is_none() {
            changes.push(format!("new record type: {record_type}"));
        }
        for (path, key) in keys {
            let Some(old) = old_keys.and_then(|keys| keys.get(path)) else {
                let types: Vec<&str> = key.types.iter().map(|name| name.as_str()).collect();
                changes.push(format!(
                    "new key: {record_type} {path} ({})",
                    types.join(", ")
                ));
                continue;
            };
            for new_type in key.types.difference(&old.types) {
                changes.push(format!("new type: {record_type} {path} can be {new_type}"));
            }
            if old.required == Some(true) && key.required == Some(false) {
                changes.push(format!("not always there: {record_type} {path}"));
            }
            if old.first_seen != key.first_seen {
                changes.push(format!(
                    "first seen: {record_type} {path}, {} -> {}",
                    label(&old.first_seen),
                    label(&key.first_seen)
                ));
            }
        }
    }
    changes
}

fn combine(shapes: &[Shape]) -> BTreeMap<String, Found> {
    let mut all: BTreeMap<String, Found> = BTreeMap::new();
    for (key, group) in shapes.iter().flat_map(|shape| &shape.groups) {
        let found = all.entry(type_label(&key.record_type)).or_default();
        found.record_count += group.record_count;
        for (path, types) in &group.fields {
            let versions = found.versions.entry(path.clone()).or_default();
            versions.push(key.versions.clone());
            let totals = found.fields.entry(path.clone()).or_default();
            for (type_name, count) in types {
                *totals.entry(type_name).or_default() += count;
            }
        }
    }
    all
}

fn count_checked(shapes: &[Shape]) -> BTreeMap<String, Checked> {
    let mut all: BTreeMap<String, Checked> = BTreeMap::new();
    for shape in shapes {
        let mut versions_in_log = BTreeSet::new();
        for (key, group) in &shape.groups {
            let version = label(&key.versions);
            let checked = all.entry(version.clone()).or_default();
            let records = checked.records.entry(type_label(&key.record_type));
            *records.or_default() += group.record_count;
            if versions_in_log.insert(version) {
                checked.logs += 1;
            }
        }
    }
    all
}

fn type_label(record_type: &Option<String>) -> String {
    record_type.clone().unwrap_or("(no type)".to_string())
}

/// Required means it was there every time it could have been. That question
/// makes no sense for list items and `*`.
fn is_required(path: &str, found: &Found) -> Option<bool> {
    if path.ends_with("[]") || path.ends_with('*') {
        return None;
    }
    let times_seen: usize = found.fields[path].values().sum();
    Some(times_seen == times_possible(path, found))
}

/// How many times the object that holds this key appeared.
fn times_possible(path: &str, found: &Found) -> usize {
    match path.rsplit_once('.') {
        None => found.record_count,
        Some((object_path, _)) => {
            let types = found.fields.get(object_path);
            types
                .and_then(|types| types.get("object"))
                .copied()
                .unwrap_or(0)
        }
    }
}

fn update(old: &Key, new: Key) -> Key {
    Key {
        types: old.types.union(&new.types).cloned().collect(),
        required: match (old.required, new.required) {
            (Some(old), Some(new)) => Some(old && new),
            (old, _) => old,
        },
        first_seen: earliest(&[old.first_seen.clone(), new.first_seen]),
        last_seen: old.last_seen.clone(),
    }
}

/// Prefers the oldest version we are sure of. Falls back to a pair of possible
/// versions only if there is nothing better.
fn earliest(all: &[Versions]) -> Versions {
    let known = all.iter().filter(|versions| versions.len() == 1);
    let oldest = known.min_by_key(|versions| version_number(&versions[0]));
    let fallback = all.iter().find(|versions| !versions.is_empty());
    oldest.or(fallback).cloned().unwrap_or_default()
}

/// Turns "2.1.99" into numbers, so that it sorts before "2.1.100".
fn version_number(version: &str) -> Vec<u32> {
    version
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}
