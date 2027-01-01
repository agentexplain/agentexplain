//! The definition files refer to each other by name. This checks that every
//! name leads somewhere, so a typo can't go unnoticed.

use serde_json::Value;

#[test]
fn every_name_in_the_definitions_exists() {
    let ontology = parse(include_str!("../definitions/ontology.json"));
    let semantic_layer = parse(include_str!("../definitions/semantic-layer.json"));
    let schema = parse(include_str!("../definitions/claude-code/log-schema.json"));
    let mapping = parse(include_str!(
        "../definitions/claude-code/ontology-mapping.json"
    ));

    for (concept, places) in mapping["mappings"].as_object().unwrap() {
        let (name, property) = concept.split_once('.').unwrap();
        let known = &ontology["concepts"][name]["properties"][property];
        assert!(known.is_string(), "{concept} is not in the ontology");

        for place in places.as_array().unwrap() {
            let record_type = place["record_type"].as_str().unwrap();
            let key = place["key"].as_str().unwrap();
            let known = &schema["record_types"][record_type][key];
            assert!(
                known.is_object(),
                "{record_type} {key} is not in the schema"
            );
        }
    }

    for (metric, definition) in semantic_layer["metrics"].as_object().unwrap() {
        let needs = definition["needs"].as_array().unwrap();
        let adjusted_by = definition["adjusted_by"].as_array().into_iter().flatten();
        let watches = definition["watches"].as_array().into_iter().flatten();
        for concept in needs.iter().chain(adjusted_by).chain(watches) {
            let places = &mapping["mappings"][concept.as_str().unwrap()];
            assert!(
                places.is_array(),
                "{metric} needs {concept}, which is not mapped"
            );
        }
    }
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}
