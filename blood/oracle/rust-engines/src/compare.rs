//! Compares the crate `kiss-schema` with the crate `jsonschema`, which it replaces, in one process.

use crate::schemas;
use serde_json::Value;
use std::collections::BTreeMap;

/// More errors than this say nothing new about a case.
const MOST: usize = 50;

/// The kind of the first difference with what each side says, `jsonschema` first.
fn difference(schema: &Value, args: &Value) -> Option<(&'static str, String, String)> {
    let (theirs, ours) = match (jsonschema::validator_for(schema), kiss_schema::Validator::new(schema)) {
        (Ok(theirs), Ok(ours)) => (theirs, ours),
        (Ok(_), Err(ours)) => return Some(("only kiss-schema refuses the schema", String::new(), ours.to_string())),
        (Err(theirs), Ok(_)) => return Some(("only jsonschema refuses the schema", theirs.to_string(), String::new())),
        (Err(theirs), Err(ours)) => {
            let (theirs, ours) = (theirs.to_string(), ours.to_string());
            // Of several documents that are missing `jsonschema` names any one.
            let is_random = theirs.starts_with("Resource") && ours.starts_with("Resource");
            return (theirs != ours && !is_random).then_some(("why the schema is broken", theirs, ours));
        }
    };
    let all: Vec<(String, String)> =
        theirs.iter_errors(args).take(MOST).map(|e| (e.instance_path().to_string(), e.to_string())).collect();
    let one = theirs.validate(args).err().map(|e| (e.instance_path().to_string(), e.to_string()));
    let pair = |e: &kiss_schema::ValidationError| (e.path().to_owned(), e.to_string());
    let ours_all: Vec<_> = ours.errors(args, MOST).iter().map(pair).collect();
    let ours_one = ours.error(args).as_ref().map(pair);
    if all != ours_all {
        return Some(("the errors", format!("{all:#?}"), format!("{ours_all:#?}")));
    }
    if one != ours_one {
        return Some(("the single error", format!("{one:?}"), format!("{ours_one:?}")));
    }
    let is_valid = theirs.is_valid(args);
    (is_valid != all.is_empty()).then(|| ("the verdict", is_valid.to_string(), all.is_empty().to_string()))
}

/// `value` without one of its parts, in every way.
fn smaller(value: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    match value {
        Value::Object(members) => {
            for (key, member) in members {
                let mut rest = members.clone();
                rest.shift_remove(key);
                out.push(Value::Object(rest));
                for part in smaller(member) {
                    let mut changed = members.clone();
                    changed[key] = part;
                    out.push(Value::Object(changed));
                }
            }
        }
        Value::Array(items) => {
            for at in 0..items.len() {
                let mut rest = items.clone();
                rest.remove(at);
                out.push(Value::Array(rest));
                for part in smaller(&items[at]) {
                    let mut changed = items.clone();
                    changed[at] = part;
                    out.push(Value::Array(changed));
                }
            }
        }
        _ => {}
    }
    out
}

/// Asks both about the cases of every seed, prints each difference with the smallest case that shows
/// it, and answers how many there are.
pub fn run(seeds: std::ops::RangeInclusive<u64>) -> usize {
    let (mut cases, mut broken, mut invalid) = (0, 0, 0);
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in seeds {
        for (mut schema, mut args) in schemas::cases(seed) {
            cases += 1;
            match kiss_schema::Validator::new(&schema) {
                Ok(validator) => invalid += usize::from(validator.error(&args).is_some()),
                Err(_) => broken += 1,
            }
            let Some((kind, mut theirs, mut ours)) = difference(&schema, &args) else { continue };
            *kinds.entry(kind).or_default() += 1;
            loop {
                let schemas = smaller(&schema).into_iter().map(|schema| (schema, args.clone()));
                let values = smaller(&args).into_iter().map(|args| (schema.clone(), args));
                let next = schemas.chain(values).find_map(|(schema, args)| {
                    let found = difference(&schema, &args).filter(|found| found.0 == kind)?;
                    Some((schema, args, found))
                });
                let Some(next) = next else { break };
                (schema, args, (_, theirs, ours)) = next;
            }
            println!("== {kind}, seed {seed}\n{schema}\n{args}\njsonschema: {theirs}\nkiss-schema: {ours}\n");
        }
    }
    println!("{cases} cases, {broken} broken schemas, {invalid} invalid values; differences: {kinds:?}");
    kinds.values().sum()
}
