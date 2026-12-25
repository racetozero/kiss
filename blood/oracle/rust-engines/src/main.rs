//! Reference answers for the Blood packages `textdiff`, `search`, `schema` and `rx`.
//!
//! `engines-oracle gen KIND` prints requests, one JSON object for each line, and builds the files
//! that they name. `engines-oracle`
//! without arguments reads requests from standard input and prints one answer line for each.
//! The Blood program `oracle/engines` answers the same requests, and `diff` compares the two.
//!
//! `engines-oracle compare FIRST LAST` compares the crates `kiss-schema` and `jsonschema` on about
//! 61,000 cases for each seed from FIRST to LAST. It fails when there is a difference.

mod compare;
mod generate;
mod regexes;
mod schemas;
mod trees;

use grep_matcher::Matcher;
use kiss_agent::tool::AgentTool;
use kiss_agent::tools::edit::EditTool;
use kiss_agent::tools::truncate::{
    TruncationResult, format_size, truncate_head, truncate_line, truncate_tail,
};
use kiss_coding::tools::{find::FindTool, grep::GrepTool, ls::LsTool};
use serde_json::{Value, json};
use std::io::{BufRead, BufWriter, Write};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[path = "../../../../crates/kiss-agent/src/tools/diff/mod.rs"]
mod diff;

/// The call that the edit tool made before it had a diff of its own.
fn unified_diff(old: &str, new: &str) -> Value {
    let diff = similar::TextDiff::from_lines(old, new);
    let first = diff
        .ops()
        .iter()
        .find(|op| !matches!(op.tag(), similar::DiffTag::Equal))
        .map(|op| op.new_range().start + 1);
    let patch = diff
        .unified_diff()
        .context_radius(3)
        .header("a/src/file.rs", "b/src/file.rs")
        .to_string();
    json!({"patch": patch, "first": first})
}

/// Random texts and random edits of them: the diff of kiss against `similar`.
fn compare_diffs(first: u64, last: u64) -> usize {
    const ENDS: [&str; 5] = ["\n", "\n", "\n", "\r\n", "\r"];
    let mut differences = 0;
    for seed in first..=last {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = |limit: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % limit
        };
        let names = [1, 2, 3, 8, 30, 200, 5000][next(7)];
        let most = [6, 40, 300, 1200, 4000][next(5)];
        let is_plain = next(4) > 0;
        let mut line = |next: &mut dyn FnMut(usize) -> usize| {
            format!("{}{}", next(names), if is_plain { "\n" } else { ENDS[next(5)] })
        };
        let old: Vec<String> = (0..next(most + 1)).map(|_| line(&mut next)).collect();
        let mut new = if next(5) == 0 { (0..next(most + 1)).map(|_| line(&mut next)).collect() } else { old.clone() };
        let most_edits = [2, 5, 40, 400][next(4)];
        for _ in 0..next(most_edits) {
            let at = next(new.len() + 1);
            let most_gone = [2, 4, 200][next(3)];
            let gone = next(most_gone).min(new.len() - at);
            let most_come = [2, 4, 200][next(3)];
            let come: Vec<String> = match next(3) {
                0 if !old.is_empty() => {
                    let from = next(old.len());
                    old[from..(from + next(300)).min(old.len())].to_vec()
                }
                _ => (0..next(most_come)).map(|_| line(&mut next)).collect(),
            };
            new.splice(at..at + gone, come);
            new.truncate(6000);
        }
        let (mut old, mut new) = (old.concat(), new.concat());
        if next(4) == 0 { old.pop(); }
        if next(4) == 0 { new.pop(); }
        let own = diff::unified_diff("src/file.rs", &old, &new);
        if json!({"patch": own.0, "first": own.1}) != unified_diff(&old, &new) {
            differences += 1;
            println!("seed {seed} differs");
        }
    }
    println!("{} pairs of texts, {differences} differences", last - first + 1);
    differences
}

fn truncated(result: TruncationResult) -> Value {
    serde_json::to_value(result).unwrap()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

async fn run_tool(tool: &dyn AgentTool, args: Value) -> Value {
    match tool.execute("1", args, CancellationToken::new(), None).await {
        Ok(result) => json!({"text": result.output_text(), "details": result.details}),
        Err(error) => json!({"error": format!("{error:#}")}),
    }
}

async fn answer(request: &Value) -> Value {
    let text = |key: &str| request[key].as_str().unwrap_or_default();
    let flag = |key: &str| request[key].as_bool().unwrap_or(false);
    let number = |key: &str| request[key].as_u64().unwrap_or(0) as usize;
    match text("op") {
        "diff" if std::env::var_os("ENGINES_OWN").is_some() => {
            let (patch, first) = diff::unified_diff("src/file.rs", text("old"), text("new"));
            json!({"patch": patch, "first": first})
        }
        "diff" => unified_diff(text("old"), text("new")),
        "edit" => {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("f.txt");
            std::fs::write(&file, text("raw")).unwrap();
            let tool = EditTool {
                cwd: dir.path().to_path_buf(),
            };
            let args = tool.prepare_arguments(request["args"].clone());
            let mut out = run_tool(&tool, args).await;
            out["content"] = json!(std::fs::read_to_string(&file).unwrap());
            out
        }
        "schema" => {
            let (schema, args) = (&request["schema"], &request["args"]);
            // The tool shows five errors at most; more of them say more about the engine.
            let failures: Option<Vec<Value>> = jsonschema::validator_for(schema).ok().map(|built| {
                built
                    .iter_errors(args)
                    .take(50)
                    .map(|e| json!([e.instance_path().to_string(), e.to_string()]))
                    .collect()
            });
            json!({
                "coerced": kiss_agent::validate::coerce_arguments(schema, args.clone()),
                "error": kiss_agent::validate::validate_arguments(schema, args).err(),
                "failures": failures,
            })
        }
        "truncate" => json!({
            "head": truncated(truncate_head(text("text"), number("lines"), number("bytes"))),
            "tail": truncated(truncate_tail(text("text"), number("lines"), number("bytes"))),
            "line": truncate_line(text("text"), number("bytes")),
            "size": format_size(number("size")),
        }),
        // The globs of kiss itself, to compare with those of the crate.
        "glob" if std::env::var_os("ENGINES_OWN").is_some() => {
            let options = kiss_search::GlobOptions {
                literal_separator: flag("literal"),
                ..Default::default()
            };
            match kiss_search::Glob::new(text("glob"), options) {
                Err(error) => json!({"error": error.to_string()}),
                Ok(glob) => {
                    let paths = request["paths"].as_array().unwrap().iter();
                    let matches: Vec<bool> = paths
                        .map(|path| glob.is_match(path.as_str().unwrap().as_bytes()))
                        .collect();
                    json!({"matches": matches})
                }
            }
        }
        "glob" => {
            let built = globset::GlobBuilder::new(text("glob"))
                .literal_separator(flag("literal"))
                .build();
            match built {
                Err(error) => json!({"error": error.to_string()}),
                Ok(glob) => {
                    let matcher = glob.compile_matcher();
                    let matches: Vec<bool> = request["paths"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|path| matcher.is_match(path.as_str().unwrap()))
                        .collect();
                    json!({"matches": matches})
                }
            }
        }
        "regex" => {
            let built = grep_regex::RegexMatcherBuilder::new()
                .case_insensitive(flag("ignoreCase"))
                .fixed_strings(flag("literal"))
                .build(text("pattern"));
            match built {
                Err(error) => json!({"error": error.to_string()}),
                Ok(matcher) => {
                    let matches: Vec<bool> = request["hay"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|hay| matcher.is_match(&unhex(hay.as_str().unwrap())).unwrap())
                        .collect();
                    json!({"matches": matches})
                }
            }
        }
        "tool" => {
            let cwd = PathBuf::from(text("cwd"));
            let args = request["args"].clone();
            match text("tool") {
                "grep" => run_tool(&GrepTool { cwd }, args).await,
                "find" => run_tool(&FindTool { cwd }, args).await,
                "ls" => run_tool(&LsTool { cwd }, args).await,
                other => panic!("unknown tool {other}"),
            }
        }
        other => panic!("unknown op {other}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, first, last] = &args[..]
        && mode == "compare"
    {
        let seed = |text: &str| text.parse().expect("a seed is a whole number, as in `compare 0 4`");
        let differences = compare::run(seed(first)..=seed(last));
        std::process::exit(i32::from(differences > 0));
    }
    if let [mode, first, last] = &args[..]
        && mode == "compare-diffs"
    {
        let number = |text: &str| text.parse().expect("a seed is a whole number");
        std::process::exit(i32::from(compare_diffs(number(first), number(last)) > 0));
    }
    let mut out = BufWriter::new(std::io::stdout().lock());
    if args.first().is_some_and(|arg| arg == "gen") {
        for request in generate::requests(&args[1]) {
            writeln!(out, "{request}").unwrap();
        }
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        writeln!(out, "{}", runtime.block_on(answer(&request))).unwrap();
    }
}
