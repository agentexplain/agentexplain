//! Counts what a log is made of: its record types, fields and value types.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead};

use serde_json::{Map, Value};

use crate::claude_code;
use crate::lines::{Line, read_lines};
use crate::names::{Names, places_in};
use crate::versions::{Versions, between, from_label};

/// How a record that names no type is shown.
const NO_TYPE: &str = "(no type)";

const VALUE_TYPES: [&str; 6] = ["null", "true/false", "number", "text", "list", "object"];

/// The shape of one log.
#[derive(Clone, Default)]
pub struct Shape {
    pub groups: BTreeMap<GroupKey, Group>,
    pub unreadable_lines: Vec<UnreadableLine>,
    pub line_count: usize,
    /// The agent's own ID for the session, if any record gives it.
    pub session_id: Option<String>,
}

/// Records are grouped by type and by the version that wrote them, because
/// one log can hold several versions.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GroupKey {
    pub record_type: Option<String>,
    pub versions: Versions,
}

impl Shape {
    /// The objects whose names were written as `*`.
    pub fn data_places(&self) -> BTreeSet<String> {
        places_in(self.groups.values().flat_map(|group| group.fields.keys()))
    }

    /// Adds another part of the same log.
    pub fn add(&mut self, part: &Shape) {
        for (key, added) in &part.groups {
            let group = self.groups.entry(key.clone()).or_default();
            group.record_count += added.record_count;
            for (path, types) in &added.fields {
                let totals = group.fields.entry(path.clone()).or_default();
                for (value_type, count) in types {
                    *totals.entry(value_type).or_default() += count;
                }
            }
        }
        self.session_id = self.session_id.take().or(part.session_id.clone());
    }

    /// Takes away a part that was counted before. Returns false if it wasn't
    /// all there, which means the counts are wrong.
    pub fn subtract(&mut self, part: &Shape) -> bool {
        for (key, removed) in &part.groups {
            let Some(group) = self.groups.get_mut(key) else {
                return false;
            };
            if !take_away(&mut group.record_count, removed.record_count) {
                return false;
            }
            for (path, types) in &removed.fields {
                let Some(totals) = group.fields.get_mut(path) else {
                    return false;
                };
                for (value_type, count) in types {
                    let Some(total) = totals.get_mut(value_type) else {
                        return false;
                    };
                    if !take_away(total, *count) {
                        return false;
                    }
                }
                totals.retain(|_, count| *count > 0);
            }
            group.fields.retain(|_, types| !types.is_empty());
        }
        self.groups.retain(|_, group| group.record_count > 0);
        true
    }

    /// Whether any name is written out that should now be `*`. This happens
    /// when a later log shows that the names in some object are data.
    pub fn has_ungrouped_names(&self, places: &BTreeSet<String>) -> bool {
        let mut paths = self.groups.values().flat_map(|group| group.fields.keys());
        paths.any(|path| {
            places.iter().any(|place| {
                let name = path
                    .strip_prefix(place.as_str())
                    .and_then(|rest| rest.strip_prefix('.'));
                name.is_some_and(|name| !name.starts_with('*'))
            })
        })
    }
}

impl GroupKey {
    /// Builds a key from the text in `type_label` and a version label.
    pub fn from_labels(record_type: &str, version: &str) -> GroupKey {
        GroupKey {
            record_type: (record_type != NO_TYPE).then(|| record_type.to_string()),
            versions: from_label(version),
        }
    }

    pub fn type_label(&self) -> String {
        self.record_type.clone().unwrap_or(NO_TYPE.to_string())
    }
}

#[derive(Clone, Default)]
pub struct Group {
    pub record_count: usize,
    pub fields: Fields,
}

/// For each field path, how often each value type was seen there.
pub type Fields = BTreeMap<String, BTreeMap<&'static str, usize>>;

/// Holds no text from the line, so it is always safe to print.
#[derive(Clone)]
pub struct UnreadableLine {
    pub line_number: usize,
    pub problem: &'static str,
}

/// Everything counted in one log, with every name as it was written. Which
/// names are data is only known once all the logs have been read.
#[derive(Default)]
pub struct RawShape {
    groups: BTreeMap<GroupKey, RawGroup>,
    unreadable_lines: Vec<UnreadableLine>,
    line_count: usize,
    session_id: Option<String>,
    last_version_at: Option<u64>,
}

#[derive(Default)]
struct RawGroup {
    record_count: usize,
    /// Stands for the records themselves. Its names are their top-level fields.
    record: Node,
}

/// All the values seen in one place, and what was inside them.
#[derive(Default)]
pub(crate) struct Node {
    types: BTreeMap<&'static str, usize>,
    pub(crate) names: BTreeMap<String, Node>,
    pub(crate) items: Option<Box<Node>>,
}

/// Reads the log once. Fails only if the file itself can't be read. A bad line
/// is noted, and reading continues.
pub fn read_log(log: impl BufRead) -> io::Result<RawShape> {
    let mut shape = RawShape::default();
    let mut latest_version = None;
    // Records that name no version, until the next version is known.
    let mut waiting: BTreeMap<Option<String>, RawGroup> = BTreeMap::new();

    read_lines(log, |line, start| {
        shape.line_count += 1;
        match line {
            Line::Record(record) => {
                if shape.session_id.is_none() {
                    shape.session_id = claude_code::session_id(&record);
                }
                let record_type = claude_code::record_type(&record);
                let Some(version) = claude_code::version(&record) else {
                    waiting.entry(record_type).or_default().add(record);
                    return;
                };
                let versions = between(latest_version.as_ref(), Some(&version));
                shape.add_waiting(&mut waiting, versions);
                let key = GroupKey {
                    record_type,
                    versions: vec![version.clone()],
                };
                shape.groups.entry(key).or_default().add(record);
                latest_version = Some(version);
                shape.last_version_at = Some(start);
            }
            Line::Unreadable(problem) => shape.unreadable_lines.push(UnreadableLine {
                line_number: shape.line_count,
                problem,
            }),
            Line::Blank => {}
        }
    })?;
    shape.add_waiting(&mut waiting, between(latest_version.as_ref(), None));
    Ok(shape)
}

impl RawShape {
    fn add_waiting(
        &mut self,
        waiting: &mut BTreeMap<Option<String>, RawGroup>,
        versions: Versions,
    ) {
        while let Some((record_type, group)) = waiting.pop_first() {
            let key = GroupKey {
                record_type,
                versions: versions.clone(),
            };
            let total = self.groups.entry(key).or_default();
            total.record_count += group.record_count;
            total.record.merge(group.record);
        }
    }

    /// The byte where the last line that names its version starts.
    pub fn last_version_at(&self) -> Option<u64> {
        self.last_version_at
    }

    pub fn line_count(&self) -> usize {
        self.line_count
    }

    pub fn record_count(&self) -> usize {
        self.groups.values().map(|group| group.record_count).sum()
    }

    pub fn unreadable_count(&self) -> usize {
        self.unreadable_lines.len()
    }

    /// The finished shape, with each field written as a path.
    pub fn shape(&self, names: &Names) -> Shape {
        let mut groups = BTreeMap::new();
        for (key, raw) in &self.groups {
            let mut fields = Fields::new();
            add_names(&mut fields, "", &raw.record, names);
            let group = Group {
                record_count: raw.record_count,
                fields,
            };
            groups.insert(key.clone(), group);
        }
        Shape {
            groups,
            unreadable_lines: self.unreadable_lines.clone(),
            line_count: self.line_count,
            session_id: self.session_id.clone(),
        }
    }

    pub(crate) fn records(&self) -> impl Iterator<Item = &Node> {
        self.groups.values().map(|group| &group.record)
    }
}

impl RawGroup {
    fn add(&mut self, record: Map<String, Value>) {
        self.record_count += 1;
        self.record.add_object(record);
    }
}

impl Node {
    fn add_object(&mut self, object: Map<String, Value>) {
        for (name, value) in object {
            self.names.entry(name).or_default().add_value(value);
        }
    }

    fn add_value(&mut self, value: Value) {
        *self.types.entry(type_name(&value)).or_default() += 1;
        match value {
            Value::Object(object) => self.add_object(object),
            Value::Array(list) if !list.is_empty() => {
                let items = self.items.get_or_insert_default();
                for item in list {
                    items.add_value(item);
                }
            }
            _ => {}
        }
    }

    fn merge(&mut self, other: Node) {
        for (type_name, count) in other.types {
            *self.types.entry(type_name).or_default() += count;
        }
        for (name, node) in other.names {
            self.names.entry(name).or_default().merge(node);
        }
        if let Some(items) = other.items {
            self.items.get_or_insert_default().merge(*items);
        }
    }
}

fn add_names(fields: &mut Fields, path: &str, node: &Node, names: &Names) {
    for (name, child) in &node.names {
        match names {
            Names::Grouped(_) if claude_code::holds_tool_settings(path) => {
                // Stop here: anything deeper belongs to the tool as well.
                add_types(fields, &join(path, "*"), child);
            }
            Names::Grouped(places) if places.contains(path) => {
                add_node(fields, &join(path, "*"), child, names);
            }
            _ => add_node(fields, &join(path, name), child, names),
        }
    }
}

fn add_node(fields: &mut Fields, path: &str, node: &Node, names: &Names) {
    add_types(fields, path, node);
    add_names(fields, path, node, names);
    if let Some(items) = &node.items {
        add_node(fields, &format!("{path}[]"), items, names);
    }
}

fn add_types(fields: &mut Fields, path: &str, node: &Node) {
    let types = fields.entry(path.to_string()).or_default();
    for (type_name, count) in &node.types {
        *types.entry(type_name).or_default() += count;
    }
}

pub fn join(object_path: &str, name: &str) -> String {
    if object_path.is_empty() {
        name.to_string()
    } else {
        format!("{object_path}.{name}")
    }
}

fn take_away(total: &mut usize, count: usize) -> bool {
    match total.checked_sub(count) {
        Some(left) => {
            *total = left;
            true
        }
        None => false,
    }
}

/// The value type with this name, if there is one.
pub fn value_type(name: &str) -> Option<&'static str> {
    VALUE_TYPES.into_iter().find(|known| *known == name)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::versions::label;

    #[test]
    fn names_are_ungrouped_if_a_later_log_shows_they_are_data() {
        let log = r#"{"type":"user","files":{"LICENSE":1}}"#;
        let shape = read_log(log.as_bytes()).unwrap().shape(&Names::AsWritten);
        let files = BTreeSet::from(["files".to_string()]);

        assert!(shape.has_ungrouped_names(&files));
        assert!(!shape.has_ungrouped_names(&BTreeSet::from(["file".to_string()])));
        let grouped = read_log(log.as_bytes())
            .unwrap()
            .shape(&Names::Grouped(files.clone()));
        assert!(!grouped.has_ungrouped_names(&files));
    }

    #[test]
    fn a_record_without_a_version_gets_the_ones_around_it() {
        let log = r#"{"type":"mode"}
{"type":"user","version":"1.0"}
{"type":"mode"}
{"type":"user","version":"1.0"}
{"type":"mode"}
{"type":"user","version":"2.0"}
{"type":"mode"}"#;
        let shape = read_log(log.as_bytes()).unwrap().shape(&Names::AsWritten);
        let mut counts = Vec::new();
        for (key, group) in &shape.groups {
            counts.push(format!(
                "{} {} {}",
                key.type_label(),
                label(&key.versions),
                group.record_count
            ));
        }

        assert_eq!(
            counts,
            [
                "mode 1.0 2",
                "mode 1.0|2.0 1",
                "mode 2.0 1",
                "user 1.0 2",
                "user 2.0 1"
            ]
        );
    }
}
