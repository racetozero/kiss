//! What the Rust crate makes of the oracle cases. `blood/oracle/coding-cases` prints the same lines
//! from the Blood package, and `blood/oracle/coding_check.sh` compares them.

#[allow(dead_code, unused_imports)]
mod advisor {
    include!(concat!(env!("OUT_DIR"), "/advisor.rs"));
}
#[allow(dead_code)]
mod compaction {
    include!(concat!(env!("OUT_DIR"), "/compaction.rs"));
}
#[allow(dead_code)]
mod context_file {
    include!(concat!(env!("OUT_DIR"), "/context_file.rs"));
}
#[allow(dead_code)]
mod decision {
    include!(concat!(env!("OUT_DIR"), "/decision.rs"));

    fn failure(error: anyhow::Error) -> String {
        format!("error {error:#}")
    }

    /// The request for each batch, and what `answers` do to the messages.
    pub fn show(messages: &[AgentMessage], pinned: usize, answers: &str, model: &Model) {
        let interactions = collect_interactions(messages, pinned);
        for batch in interactions.chunks(COMPACTION_BATCH_SIZE) {
            println!("request {}", json!(build_request(messages, batch, DecisionModel::Clef)));
        }
        match parse_response(answers, interactions.len()) {
            Ok((decisions, usage)) => {
                let done = apply_decisions(messages, &interactions, &decisions, usage);
                println!("stats {}", serde_json::to_string(&done.stats).unwrap());
                println!("messages {}", serde_json::to_string(&done.messages).unwrap());
            }
            Err(error) => println!("{}", failure(error)),
        }
        let supported = [ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High];
        println!(
            "reasoning {}",
            json!(build_reasoning_request(messages, model, &supported, DecisionModel::Jev))
        );
    }

    pub fn reasoning(body: &str) {
        let supported = [ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High];
        match parse_reasoning_response(body, &supported) {
            Ok(s) => println!("{} {}", s.level.as_str(), s.generations),
            Err(error) => println!("{}", failure(error)),
        }
    }
}
#[path = "../../../../crates/kiss-coding/src"]
mod sources {
    pub mod frontmatter;
}
use sources::frontmatter;
#[allow(dead_code)]
mod skills {
    include!(concat!(env!("OUT_DIR"), "/skills.rs"));

    /// Each line of `path` is a YAML header as a JSON string.
    pub fn headers(path: &str) {
        let text = |value: &Option<String>| serde_json::to_string(value).unwrap();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let header: String = serde_json::from_str(line).unwrap();
            match parse_frontmatter(&header) {
                Ok(keys) => println!(
                    "{} {} {} {}",
                    text(&keys.name),
                    text(&keys.description),
                    text(&keys.argument_hint),
                    keys.disable_model_invocation
                ),
                Err(error) => println!("error {error}"),
            }
        }
    }
}
mod resources;
mod sessions;
mod talks;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match arg(0) {
        "run" => sessions::run(arg(1), arg(2)),
        "open" => sessions::open(arg(1)),
        "list" => sessions::list(arg(1), arg(2)),
        "times" => sessions::times(arg(1)),
        "bench" => sessions::bench(arg(1), arg(2)),
        "resources" => resources::run(arg(1)),
        "inputs" => resources::inputs(arg(1)),
        "headers" => skills::headers(arg(1)),
        "talks" => talks::run(arg(1)),
        "live" => talks::live(arg(1)),
        other => panic!("unknown mode {other}"),
    }
}
