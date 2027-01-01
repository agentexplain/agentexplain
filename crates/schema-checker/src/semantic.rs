//! Finds what a calculation needs in a log. The semantic layer says which
//! concepts it needs, and the agent's mapping says which keys hold them.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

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
}

/// What these metrics use from a Claude Code log.
pub fn claude_code(metrics: &[&str]) -> Result<Inputs, String> {
    inputs(metrics, SEMANTIC_LAYER, CLAUDE_CODE)
}

fn inputs(metrics: &[&str], semantic_layer: &str, mapping: &str) -> Result<Inputs, String> {
    let layer: SemanticLayer =
        serde_json::from_str(semantic_layer).map_err(|error| error.to_string())?;
    let mapping: Mapping = serde_json::from_str(mapping).map_err(|error| error.to_string())?;
    let mut places = BTreeMap::new();
    for name in metrics {
        let metric = layer
            .metrics
            .get(*name)
            .ok_or(format!("{name} is not in the semantic layer"))?;
        for concept in metric.needs.iter().chain(&metric.adjusted_by) {
            let found = mapping
                .mappings
                .get(concept)
                .ok_or(format!("{name} uses {concept}, which is not mapped"))?;
            places.insert(concept.clone(), found.clone());
        }
    }
    Ok(Inputs { places })
}

impl Inputs {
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
        let inputs = inputs(&["cost"], layer, mapping).unwrap();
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
}
