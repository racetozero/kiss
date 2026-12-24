//! Runs workflow scripts with the Rust crate and prints everything a host can observe.
//! `blood/oracle/workflow` prints the same for the Blood package, so `diff` shows each difference.

mod unicode;

use kiss_workflow::{
    AgentId, AgentOutcome, AgentRequest, AgentRunner, Limits, RunSnapshot, Script, Workflow,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write;
use std::io::Read;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// Answers by the words of the prompt, so that a script can ask for each kind of outcome.
#[derive(Default)]
struct Runner {
    seen: Mutex<Vec<AgentRequest>>,
    attempts: Mutex<HashMap<AgentId, u32>>,
}

#[async_trait::async_trait]
impl AgentRunner for Runner {
    async fn run_agent(&self, request: AgentRequest, cancel: CancellationToken) -> AgentOutcome {
        let attempt = {
            let mut attempts = self.attempts.lock().unwrap();
            let entry = attempts.entry(request.index).or_default();
            *entry += 1;
            *entry
        };
        let prompt = request.prompt.clone();
        self.seen.lock().unwrap().push(request);
        // A real agent never answers in the same poll. Without this the first branch of a fan-out
        // would run to its end before the second one starts.
        tokio::task::yield_now().await;
        if cancel.is_cancelled() || prompt.starts_with("stop") {
            return AgentOutcome::Stopped;
        }
        if let Some(text) = prompt.strip_prefix("json ") {
            return match serde_json::from_str(text) {
                Ok(value) => AgentOutcome::Done(value),
                Err(error) => AgentOutcome::Failed(error.to_string()),
            };
        }
        if prompt.starts_with("fail") || (prompt.starts_with("flaky") && attempt < 3) {
            return AgentOutcome::Failed(format!("failed on attempt {attempt}"));
        }
        if let Some(text) = prompt.strip_prefix("long ") {
            return AgentOutcome::Done(Value::String(text.repeat(3000)));
        }
        AgentOutcome::Done(Value::String(format!("answer to {prompt}")))
    }

    fn tokens_used(&self, index: AgentId) -> u64 {
        u64::from(index) * 10 + 1
    }
}

fn print_snapshot(out: &mut String, end: &RunSnapshot) {
    let _ = writeln!(
        out,
        "end {} tokens {} agents {}/{} active {} error {} log {}",
        end.status.label(),
        end.tokens,
        end.finished_agents(),
        end.total_agents(),
        json!(end.active_phase().map(|phase| &phase.title)),
        json!(end.error),
        json!(end.log),
    );
    for phase in &end.phases {
        let _ = writeln!(out, "phase {} tokens {}", json!(phase.title), phase.tokens);
        for a in &phase.agents {
            let _ = writeln!(
                out,
                "agent {} {} {} {} {} {} {}",
                a.id,
                json!(a.label),
                a.status.label(),
                a.tokens,
                json!(a.prompt),
                json!(a.result),
                json!(a.error),
            );
        }
    }
}

async fn run_case(out: &mut String, options: &Value, source: &str) {
    let script = match Script::parse(source) {
        Ok(script) => script,
        Err(error) => {
            let _ = writeln!(out, "refused {error}\n{}", error.render(source));
            return;
        }
    };
    let _ = writeln!(
        out,
        "meta {} {} {} agents {}",
        json!(script.meta().name),
        json!(script.meta().description),
        json!(script.declared_phases()),
        json!(script.estimated_agents()),
    );
    let number = |name: &str, usual: u64| options[name].as_u64().unwrap_or(usual);
    let limits = Limits {
        max_concurrency: number("concurrency", 1) as usize,
        max_agents: number("agents", 1000) as u32,
        max_fanout: number("fanout", 4096) as usize,
        max_steps: number("steps", 50_000_000),
    };
    let runner = Arc::new(Runner::default());
    let workflow = Workflow::new(
        script,
        options["args"].clone(),
        "/repo".into(),
        runner.clone(),
        limits,
    );
    if options["stopped"] == json!(true) {
        workflow.stop();
    }
    match workflow.run().await {
        Ok(value) => writeln!(out, "result {value}"),
        Err(error) => writeln!(out, "failed {error}"),
    }
    .unwrap();
    // Several workers may start agents in any order, so requests are shown by number.
    let mut seen = runner.seen.lock().unwrap().clone();
    seen.sort_by_key(|request| request.index);
    for r in seen {
        let _ = writeln!(
            out,
            "asked {} {} label {} phase {} model {} effort {} schema {} timeout {}",
            r.index,
            json!(r.prompt),
            json!(r.label),
            json!(r.phase),
            json!(r.model),
            json!(r.effort),
            json!(r.schema),
            json!(r.timeout_ms),
        );
    }
    print_snapshot(out, &workflow.snapshot());
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("unicode") => return unicode::print_tables(),
        Some("mapping") => return unicode::print_mapping(),
        _ => {}
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut out = String::new();
    for case in input.split("\n=== ").skip(1) {
        let (head, source) = case.split_once('\n').unwrap_or((case, ""));
        let (name, options) = head.split_once(' ').unwrap_or((head, "null"));
        let options: Value = serde_json::from_str(options).unwrap_or_default();
        let _ = writeln!(out, "=== {name}");
        // The crate deadlocks when it prints a value that contains itself and panics on a huge
        // `padStart`, so a case that gives no answer is reported as such and left behind.
        let (send, receive) = std::sync::mpsc::channel();
        let source = source.to_string();
        std::thread::spawn(move || {
            let mut text = String::new();
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime
                .unwrap()
                .block_on(run_case(&mut text, &options, &source));
            let _ = send.send(text);
        });
        match receive.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(text) => out.push_str(&text),
            Err(_) => out.push_str("NO ANSWER\n"),
        }
    }
    print!("{out}");
}
