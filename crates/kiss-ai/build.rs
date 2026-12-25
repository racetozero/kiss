//! Writes the built-in models as tables, so that kiss parses no catalog at its start.
//!
//! The models share nearly all of their members: 1,800 models have 950 different ones beside their
//! IDs and names. So the tables hold every member once, as JSON text, and a model is a list of
//! numbers. That is a tenth of the size of the files in `data/providers`.

#[path = "build/catalog.rs"]
mod catalog;

use catalog::{Model, text};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=build/catalog.rs");
    println!("cargo::rerun-if-changed=data/providers");
    if std::env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return;
    }
    let mut models = Vec::new();
    for name in catalog::FILES {
        let path = format!("data/providers/{name}.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("cannot read {path}: {error}"));
        catalog::read(&text, &mut models)
            .unwrap_or_else(|error| panic!("{path}: {error}. Correct the file"));
    }
    let known = std::fs::read_dir("data/providers").expect("the folder has the files above");
    let known = known.filter(|file| {
        let path = file.as_ref().expect("a readable folder").path();
        path.extension().is_some_and(|kind| kind == "json")
    });
    assert_eq!(
        known.count(),
        catalog::FILES.len(),
        "data/providers has a file that FILES in build/catalog.rs does not name. Add its name there"
    );
    let out = std::env::var_os("OUT_DIR").expect("cargo sets it");
    std::fs::write(Path::new(&out).join("catalog.rs"), tables(&models))
        .expect("the folder of cargo can be written");
}

/// The parts of a base URL that the environment fills.
const PLACEHOLDERS: &[&str] = &[
    "{CLOUDFLARE_ACCOUNT_ID}",
    "{CLOUDFLARE_GATEWAY_ID}",
    "{DATABRICKS_HOST}",
    "{SNOWFLAKE_CORTEX_BASE_URL}",
    "{location}",
];

/// The tables as Rust source, for `src/catalog.rs`.
fn tables(models: &[Model]) -> String {
    let mut providers: Vec<(&str, usize)> = Vec::new();
    let mut holes: Vec<(&str, &str)> = Vec::new();
    let mut members: Vec<String> = Vec::new();
    let mut numbers = HashMap::new();
    let mut lists = Vec::new();
    let mut ends = Vec::new();
    for (at, model) in models.iter().enumerate() {
        let provider = text(model, "provider");
        match providers.last_mut() {
            Some((last, end)) if *last == provider => *end = at + 1,
            _ => providers.push((provider, at + 1)),
        }
        for placeholder in PLACEHOLDERS {
            if text(model, "baseUrl").contains(placeholder)
                && !holes.contains(&(provider, placeholder))
            {
                holes.push((provider, placeholder));
            }
        }
        for (name, value) in model {
            if matches!(name.as_str(), "id" | "name") {
                continue;
            }
            let member = format!("{}:{value}", Value::from(name.as_str()));
            let number = *numbers.entry(member.clone()).or_insert_with(|| {
                members.push(member);
                members.len() - 1
            });
            lists.push(number);
        }
        ends.push(lists.len());
    }
    let mut out = format!(
        "pub static PROVIDERS: &[(&str, usize)] = &{providers:?};\n\
         pub static HOLES: &[(&str, &str)] = &{holes:?};\n\
         static LISTS: &[u16] = &{lists:?};\n\
         static LIST_ENDS: &[u16] = &{ends:?};\n"
    );
    let ids = models.iter().map(|model| text(model, "id")).collect();
    let names = models.iter().map(|model| text(model, "name")).collect();
    let members = members.iter().map(String::as_str).collect();
    let texts: [(&str, Vec<&str>); 3] = [("IDS", ids), ("NAMES", names), ("MEMBERS", members)];
    for (name, texts) in texts {
        let mut end = 0;
        let ends: Vec<usize> = texts
            .iter()
            .map(|text| {
                end += text.len();
                end
            })
            .collect();
        writeln!(
            out,
            "static {name}: Texts = Texts {{ all: {:?}, ends: &{ends:?} }};",
            texts.concat()
        )
        .expect("a string takes every text");
    }
    out
}
