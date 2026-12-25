//! The built-in models. `build/catalog.rs` makes the tables from the files of `data/providers`, so
//! nothing is parsed before a caller asks for a model.

use crate::model::Model;

/// Many texts in one, with the end of each.
struct Texts {
    all: &'static str,
    ends: &'static [u32],
}

impl Texts {
    fn get(&self, at: usize) -> &'static str {
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.all[start as usize..self.ends[at] as usize]
    }
}

// `PROVIDERS` has each provider with the end of its models, which lie together. `HOLES` has each
// provider with a placeholder of its base URLs. The members of model `n` are the numbers in `LISTS`
// up to `LIST_ENDS[n]`.
include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

pub fn id(at: usize) -> &'static str {
    IDS.get(at)
}

pub fn name(at: usize) -> &'static str {
    NAMES.get(at)
}

/// Parses one model.
pub fn model(at: usize) -> Model {
    let start = at.checked_sub(1).map_or(0, |before| LIST_ENDS[before]);
    let mut text = r#"{"id":"""#.to_owned();
    for member in &LISTS[start.into()..LIST_ENDS[at].into()] {
        text.push(',');
        text.push_str(MEMBERS.get((*member).into()));
    }
    text.push('}');
    let model = serde_json::from_str(&text).expect("a test reads every model");
    Model {
        id: id(at).to_owned(),
        name: name(at).to_owned(),
        ..model
    }
}

#[cfg(test)]
#[path = "../build/catalog.rs"]
mod generator;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeMap;

    /// Reads the files as a plain JSON tree, and expects the same models in the same order. When a
    /// member of `Model` differs here, `UNUSED` in `build/catalog.rs` names it.
    #[test]
    fn the_tables_match_a_generic_json_parse() {
        let mut expected: Vec<Model> = Vec::new();
        for file in generator::FILES {
            let path = format!("{}/data/providers/{file}.json", env!("CARGO_MANIFEST_DIR"));
            let catalog: BTreeMap<String, BTreeMap<String, Value>> =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            for value in catalog.into_values().flat_map(BTreeMap::into_values) {
                if value
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind != "chat")
                {
                    continue;
                }
                let mut model: Model = serde_json::from_value(value).unwrap();
                if model.api == "mistral-conversations" {
                    model.api = "openai-completions".into();
                    model.base_url = "https://api.mistral.ai/v1".into();
                    if !model.thinking_level_map.is_empty() {
                        model
                            .compat
                            .get_or_insert_default()
                            .supports_reasoning_effort = Some(true);
                    }
                }
                let same = |other: &Model| other.provider == model.provider && other.id == model.id;
                match expected.iter().position(same) {
                    Some(at) => expected[at] = model,
                    None => expected.push(model),
                }
            }
        }
        assert_eq!(LIST_ENDS.len(), expected.len());
        for (at, expected) in expected.iter().enumerate() {
            assert_eq!(&model(at), expected, "model {at}");
        }
        let mut start = 0;
        for (provider, end) in PROVIDERS {
            let mut models = expected[start..*end].iter();
            assert!(models.all(|model| model.provider == *provider));
            start = *end;
        }
        assert_eq!(start, expected.len());
    }

    #[test]
    fn the_generator_keeps_chat_models_and_skips_other_operations() {
        // Non-chat entries need not have the fields of a chat model.
        let mut models = Vec::new();
        generator::read(
            r#"{"openai-completions": {
            "chat:new": {"id":"new","type":"chat","api":"openai-completions","provider":"test","baseUrl":"https://example.test"},
            "chat:plain": {"id":"plain","api":"openai-completions","provider":"test","baseUrl":"https://example.test"},
            "classifier:classify": {"type":"classifier","id":"classify"},
            "image:paint": {"id":"paint","type":"image"},
            "unknown:future": {"type":"future","id":"future"}
        }}"#,
            &mut models,
        )
        .unwrap();
        let ids: Vec<&Value> = models.iter().map(|model| &model["id"]).collect();
        assert_eq!(ids, ["new", "plain"]);
        assert_eq!(
            generator::read(
                r#"{"api": {"chat:broken": {"type":"chat","id":"broken"}}}"#,
                &mut models
            ),
            Err("the chat model chat:broken has no text `api`".into())
        );
    }
}
