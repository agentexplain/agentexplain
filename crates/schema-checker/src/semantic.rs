//! Finds what a calculation needs in a log. The semantic layer says which
//! concepts it needs, and the agent's mapping says which keys hold them.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::schema::{self, Schema};

const SEMANTIC_LAYER: &str = include_str!("../definitions/semantic-layer.json");
const CLAUDE_CODE: &str = include_str!("../definitions/claude-code/ontology-mapping.json");

#[derive(Deserialize)]
struct SemanticLayer {
    metrics: BTreeMap<String, Metric>,
}

#[derive(Deserialize)]
struct Metric {
    needs: Vec<String>,
    /// These change the result, but it can be worked out without them.
    #[serde(default)]
    adjusted_by: Vec<String>,
    /// A new key inside one of these may mean the result leaves something out.
    #[serde(default)]
    watches: Vec<String>,
}

#[derive(Deserialize)]
struct Mapping {
    mappings: BTreeMap<String, Vec<Place>>,
}

/// One key that holds a concept, in one type of record.
#[derive(Clone, Deserialize)]
struct Place {
    record_type: String,
    key: String,
}

/// Where a log holds each concept that some calculations use.
pub struct Inputs {
    places: BTreeMap<String, Vec<Place>>,
    /// For each concept that is watched, the keys the approved schema has in it.
    approved: BTreeMap<String, KeyTree>,
}

/// The keys inside an object, and the keys inside each of those. Looking up one
/// name at a time is quicker than building a whole path for every key.
#[derive(Default)]
struct KeyTree {
    keys: BTreeMap<String, KeyTree>,
    /// What is inside the items, if this is a list.
    items: Option<Box<KeyTree>>,
}

impl KeyTree {
    /// Adds a path such as `iterations[].input_tokens`.
    fn add(&mut self, path: &str) {
        let mut tree = self;
        for name in path.split('.') {
            let key = name.trim_end_matches("[]");
            tree = tree.keys.entry(key.to_string()).or_default();
            for _ in 0..(name.len() - key.len()) / 2 {
                tree = tree.items.get_or_insert_default();
            }
        }
    }

    /// Whether the value has a key, at any depth, that isn't in this tree.
    fn lacks_a_key_of(&self, value: &Value) -> bool {
        match value {
            Value::Object(object) => object.iter().any(|(name, inside)| {
                let known = self.keys.get(name);
                known.is_none_or(|known| known.lacks_a_key_of(inside))
            }),
            Value::Array(items) => items.iter().any(|item| match &self.items {
                Some(known) => known.lacks_a_key_of(item),
                None => KeyTree::default().lacks_a_key_of(item),
            }),
            _ => false,
        }
    }
}

/// What these metrics use from a Claude Code log.
pub fn claude_code(metrics: &[&str]) -> Result<Inputs, String> {
    let schema = schema::claude_code().map_err(|error| error.to_string())?;
    inputs(metrics, SEMANTIC_LAYER, CLAUDE_CODE, &schema)
}

fn inputs(
    metrics: &[&str],
    semantic_layer: &str,
    mapping: &str,
    schema: &Schema,
) -> Result<Inputs, String> {
    let layer: SemanticLayer =
        serde_json::from_str(semantic_layer).map_err(|error| error.to_string())?;
    let mapping: Mapping = serde_json::from_str(mapping).map_err(|error| error.to_string())?;
    let mut places = BTreeMap::new();
    let mut approved = BTreeMap::new();
    for name in metrics {
        let metric = layer
            .metrics
            .get(*name)
            .ok_or(format!("{name} is not in the semantic layer"))?;
        for concept in metric
            .needs
            .iter()
            .chain(&metric.adjusted_by)
            .chain(&metric.watches)
        {
            let found = mapping
                .mappings
                .get(concept)
                .ok_or(format!("{name} uses {concept}, which is not mapped"))?;
            places.insert(concept.clone(), found.clone());
            if metric.watches.contains(concept) {
                approved.insert(concept.clone(), approved_keys(schema, found));
            }
        }
    }
    Ok(Inputs { places, approved })
}

fn approved_keys(schema: &Schema, places: &[Place]) -> KeyTree {
    let mut tree = KeyTree::default();
    for place in places {
        let inside = format!("{}.", place.key);
        let keys = schema.record_types.get(&place.record_type);
        for path in keys.into_iter().flat_map(|keys| keys.keys()) {
            if let Some(rest) = path.strip_prefix(&inside) {
                tree.add(rest);
            }
        }
    }
    tree
}

impl Inputs {
    /// Whether a concept that is watched holds a key the approved schema lacks.
    pub fn has_new_key(&self, concept: &str, record: &Value) -> bool {
        let Some(approved) = self.approved.get(concept) else {
            return false;
        };
        let value = self.find(concept, record);
        value.is_some_and(|value| approved.lacks_a_key_of(value))
    }

    pub fn concepts(&self) -> impl Iterator<Item = &str> {
        self.places.keys().map(String::as_str)
    }

    /// Whether this type of record is one that should hold the concept.
    pub fn is_in(&self, concept: &str, record_type: &str) -> bool {
        let mut places = self.places.get(concept).into_iter().flatten();
        places.any(|place| place.record_type == record_type)
    }

    /// The concept's value in this record, from the first mapped key it has.
    pub fn find<'a>(&self, concept: &str, record: &'a Value) -> Option<&'a Value> {
        let record_type = record["type"].as_str()?;
        let places = self.places.get(concept)?;
        places
            .iter()
            .filter(|place| place.record_type == record_type)
            .find_map(|place| value_at(record, &place.key))
    }

    /// Every value of the concept in this record. Use it for a concept that can
    /// be inside a list, such as `content[].id`.
    pub fn find_all<'a>(&self, concept: &str, record: &'a Value) -> Vec<&'a Value> {
        let mut values = Vec::new();
        let record_type = record["type"].as_str().unwrap_or_default();
        for place in self.places.get(concept).into_iter().flatten() {
            if place.record_type != record_type {
                continue;
            }
            let Some((before, after)) = place.key.split_once("[].") else {
                values.extend(value_at(record, &place.key));
                continue;
            };
            let items = value_at(record, before).and_then(Value::as_array);
            for item in items.into_iter().flatten() {
                values.extend(value_at(item, after));
            }
        }
        values
    }

    /// For a concept mapped to a key with a `*` in it, such as one value for
    /// each model. Gives every value, by the name in place of the `*`.
    pub fn find_each<'a>(&self, concept: &str, record: &'a Value) -> BTreeMap<&'a str, &'a Value> {
        let mut values = BTreeMap::new();
        for place in self.places.get(concept).into_iter().flatten() {
            let Some((before, after)) = place.key.split_once(".*.") else {
                continue;
            };
            let named = value_at(record, before).and_then(Value::as_object);
            for (name, inside) in named.into_iter().flatten() {
                if let Some(value) = value_at(inside, after) {
                    values.entry(name.as_str()).or_insert(value);
                }
            }
        }
        values
    }
}

/// Follows a path such as `message.usage.input_tokens`.
fn value_at<'a>(record: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.')
        .try_fold(record, |value, name| value.get(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// If Claude Code renames a key, adding the new name to the mapping is
    /// enough. Old logs still work.
    #[test]
    fn a_renamed_key_only_needs_a_new_mapping() {
        let layer = r#"{"metrics":{"cost":{"needs":["tokens.output"]}}}"#;
        let mapping = r#"{"mappings":{"tokens.output":[
            {"record_type":"assistant","key":"usage.output"},
            {"record_type":"assistant","key":"usage.written"}]}}"#;
        let inputs = inputs(&["cost"], layer, mapping, &schema::claude_code().unwrap()).unwrap();
        let find = |record: &str| {
            let record: Value = serde_json::from_str(record).unwrap();
            inputs
                .find("tokens.output", &record)
                .and_then(Value::as_u64)
        };

        assert_eq!(
            find(r#"{"type":"assistant","usage":{"output":1}}"#),
            Some(1)
        );
        assert_eq!(
            find(r#"{"type":"assistant","usage":{"written":2}}"#),
            Some(2)
        );
        assert_eq!(find(r#"{"type":"user","usage":{"output":3}}"#), None);
    }

    #[test]
    fn a_new_key_among_the_tokens_is_noticed() {
        let inputs = claude_code(&["session_cost"]).unwrap();
        let has_new_key = |usage: &str| {
            let record = format!(r#"{{"type":"assistant","message":{{"usage":{usage}}}}}"#);
            let record: Value = serde_json::from_str(&record).unwrap();
            inputs.has_new_key("token_usage.everything", &record)
        };
        let approved = r#"{"input_tokens":1,"cache_creation":{"ephemeral_5m_input_tokens":1},"iterations":[{"input_tokens":1}]}"#;

        assert!(!has_new_key(approved));
        assert!(has_new_key(r#"{"input_tokens":1,"brand_new":1}"#));
        // Deeper down too, in an object and in a list.
        assert!(has_new_key(r#"{"cache_creation":{"brand_new":1}}"#));
        assert!(has_new_key(r#"{"iterations":[{"brand_new":1}]}"#));
    }
}
