//! Answers the requests of `oracle/parts/run.py` with the real sources of `crates/kiss`: one JSON line
//! in, one JSON line out.
//!
//! Those files name `kiss_coding`. Here that is this crate: the real one with `workflows` and
//! `iterative` replaced by records that hold a snapshot and note the calls they get.
#![allow(dead_code)]

extern crate self as kiss_coding;
pub use real_coding::*;

use kiss_tui::{InputEvent, KeyEvent, ProgramStatus, Theme};
use kiss_workflow::{AgentSnapshot, AgentStatus, PhaseSnapshot, RunSnapshot, RunStatus};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

#[allow(dead_code)]
#[path = "../../../../crates/kiss/src/pasteboard.rs"]
mod pasteboard;
#[path = "../../../../crates/kiss/src/attachments.rs"]
mod attachments;
#[path = "../../../../crates/kiss/src/job_ui.rs"]
mod job_ui;
#[path = "../../../../crates/kiss/src/notifications.rs"]
mod notifications;
#[path = "../../../../crates/kiss/src/session_picker.rs"]
mod session_picker;
#[path = "../../../../crates/kiss/src/session_sources.rs"]
mod session_sources;
#[path = "../../../../crates/kiss/src/workflow_ui.rs"]
mod workflow_ui;

thread_local! { static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) }; }

fn note(call: String) {
    CALLS.with_borrow_mut(|calls| calls.push(call));
}

/// The calls since the last key, or `other`.
fn action(other: &str) -> String {
    let calls = CALLS.take();
    if calls.is_empty() { other.into() } else { calls.join(",") }
}

pub mod workflows {
    pub use kiss_workflow::{AgentSnapshot, AgentStatus, RunSnapshot, RunStatus};
    pub use real_coding::workflows::{RunSummary, WorkflowPlan};
    use std::sync::Arc;

    pub struct RunRecord {
        pub name: String,
        pub description: String,
        pub held: Arc<RunSnapshot>,
        pub version: tokio::sync::watch::Sender<u64>,
    }

    impl RunRecord {
        pub fn snapshot(&self) -> Arc<RunSnapshot> {
            self.held.clone()
        }
        pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
            self.version.subscribe()
        }
        pub fn is_paused(&self) -> bool {
            self.held.status == RunStatus::Paused
        }
        pub fn pause(&self) {
            crate::note("toggle".into());
        }
        pub fn resume(&self) {
            crate::note("toggle".into());
        }
        pub fn stop(&self) {
            crate::note("stop".into());
        }
        pub fn stop_agent(&self, id: kiss_workflow::AgentId) {
            crate::note(format!("stop {id}"));
        }
        pub fn restart_agent(&self, id: kiss_workflow::AgentId) {
            crate::note(format!("restart {id}"));
        }
    }
}

pub mod iterative {
    pub use real_coding::iterative::{JobKind, JobSnapshot, JobStatus, JobSummary, format_interval};
    use std::sync::Arc;

    pub struct JobRecord(pub JobSnapshot);

    impl JobRecord {
        pub fn snapshot(&self) -> JobSnapshot {
            self.0.clone()
        }
        pub fn is_paused(&self) -> bool {
            self.0.status == JobStatus::Paused
        }
        pub fn pause(&self) {
            crate::note(format!("toggle {}", self.0.id));
        }
        pub fn resume(&self) {
            crate::note(format!("toggle {}", self.0.id));
        }
        pub fn stop(&self) {
            crate::note(format!("stop {}", self.0.id));
        }
    }

    pub struct IterativeRuntime(pub Vec<Arc<JobRecord>>);

    impl IterativeRuntime {
        pub fn summaries(&self) -> Vec<JobSummary> {
            let summary = |job: &Arc<JobRecord>| {
                let JobSnapshot { id, kind, goal, status, iteration, limit, interval, tokens, elapsed, .. } = job.snapshot();
                JobSummary { id, kind, goal, status, iteration, limit, interval, tokens, elapsed }
            };
            self.0.iter().map(summary).collect()
        }
        pub fn get(&self, id: u64) -> Option<Arc<JobRecord>> {
            self.0.iter().find(|job| job.0.id == id).cloned()
        }
        pub fn active_count(&self) -> usize {
            self.0.iter().filter(|job| !job.0.status.is_finished()).count()
        }
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}

fn maybe(v: &Value) -> Option<String> {
    v.as_str().map(Into::into)
}

fn number(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn nanos(v: &Value) -> Duration {
    Duration::from_nanos(number(v))
}

fn key(v: &Value) -> KeyEvent {
    let name = v.as_str().unwrap();
    // The names have no characters outside ASCII.
    KeyEvent::parse(name).unwrap_or_else(|| KeyEvent::char(name.chars().next().unwrap()))
}

fn theme(v: &Value) -> Theme {
    if v == "light" { Theme::light() } else { Theme::dark() }
}

fn run_status(v: &Value) -> RunStatus {
    match v.as_str().unwrap() {
        "running" => RunStatus::Running,
        "paused" => RunStatus::Paused,
        "completed" => RunStatus::Completed,
        "failed" => RunStatus::Failed,
        _ => RunStatus::Stopped,
    }
}

fn agent(v: &Value) -> AgentSnapshot {
    AgentSnapshot {
        id: number(&v["id"]) as u32,
        label: text(&v["label"]),
        status: match v["status"].as_str().unwrap() {
            "queued" => AgentStatus::Queued,
            "running" => AgentStatus::Running,
            "completed" => AgentStatus::Completed,
            "failed" => AgentStatus::Failed,
            "stopped" => AgentStatus::Stopped,
            _ => AgentStatus::Restarting,
        },
        tokens: number(&v["tokens"]),
        elapsed: nanos(&v["elapsed"]),
        prompt: text(&v["prompt"]),
        result: maybe(&v["result"]),
        error: maybe(&v["error"]),
    }
}

fn workflow(v: &Value) -> Value {
    let (name, description, width) = (text(&v["name"]), text(&v["description"]), number(&v["width"]) as usize);
    let snapshot = RunSnapshot {
        status: run_status(&v["status"]),
        elapsed: nanos(&v["elapsed"]),
        log: list(&v["log"]).map(text).collect(),
        phases: list(&v["phases"])
            .map(|p| PhaseSnapshot { title: text(&p["title"]), agents: list(&p["agents"]).map(agent).collect(), tokens: number(&p["tokens"]) })
            .collect(),
        tokens: number(&v["tokens"]),
        error: maybe(&v["error"]),
    };
    let theme = theme(&v["theme"]);
    let warn = v["warn"].as_u64().map(|n| n as u32);
    let line = workflow_ui::progress_line(&snapshot, &name, "⠋", warn, &theme);
    let plan = workflow_ui::plan_summary(&workflows::WorkflowPlan {
        name: name.clone(),
        description: description.clone(),
        phases: snapshot.phases.iter().map(|p| p.title.clone()).collect(),
        estimated_agents: warn,
        source: "".into(),
    });
    let detail = workflow_ui::summary_detail(&workflows::RunSummary {
        id: 1,
        name: name.clone(),
        description: description.clone(),
        status: snapshot.status,
        total_agents: snapshot.total_agents(),
        finished_agents: snapshot.finished_agents(),
        tokens: snapshot.tokens,
        elapsed: snapshot.elapsed,
    });
    let record = workflows::RunRecord { name, description, held: Arc::new(snapshot), version: tokio::sync::watch::channel(1).0 };
    let mut view = workflow_ui::WorkflowView::new(Arc::new(record));
    let mut frames = vec![json!(["", view.render(width, &theme)])];
    for k in list(&v["keys"]) {
        let done = match view.handle_key(&key(k)) {
            workflow_ui::ViewAction::None => "none",
            workflow_ui::ViewAction::Close => "close",
            workflow_ui::ViewAction::Save => "save",
        };
        frames.push(json!([action(done), view.render(width, &theme)]));
    }
    json!([line, plan, detail, frames])
}

fn jobs(v: &Value) -> Value {
    use iterative::{IterativeRuntime, JobKind, JobRecord, JobSnapshot, JobStatus};
    let (width, theme) = (number(&v["width"]) as usize, theme(&v["theme"]));
    let job = |j: &Value| {
        Arc::new(JobRecord(JobSnapshot {
            id: number(&j["id"]),
            kind: if j["kind"] == "loop" { JobKind::Loop } else { JobKind::Autoresearch },
            goal: text(&j["goal"]),
            status: match j["status"].as_str().unwrap() {
                "queued" => JobStatus::Queued,
                "running" => JobStatus::Running,
                "paused" => JobStatus::Paused,
                "completed" => JobStatus::Completed,
                "failed" => JobStatus::Failed,
                _ => JobStatus::Stopped,
            },
            iteration: number(&j["iteration"]) as u32,
            limit: j["limit"].as_u64().map(|n| n as u32),
            interval: j["interval"].as_u64().map(Duration::from_nanos),
            tokens: number(&j["tokens"]),
            elapsed: nanos(&j["elapsed"]),
            session_id: text(&j["session"]),
            latest_result: maybe(&j["result"]),
            error: maybe(&j["error"]),
        }))
    };
    let runtime = Arc::new(IterativeRuntime(list(&v["jobs"]).map(job).collect()));
    let line = job_ui::progress_line(&runtime, &theme, width);
    let mut view = job_ui::JobView::new(runtime);
    let mut frames = vec![json!(["", view.render(width, &theme)])];
    for k in list(&v["keys"]) {
        let done = match view.handle_key(&key(k)) {
            job_ui::JobViewAction::None => "none",
            job_ui::JobViewAction::Close => "close",
        };
        frames.push(json!([action(done), view.render(width, &theme)]));
    }
    json!([line, frames])
}

fn picker(v: &Value) -> Value {
    use session_picker::{SessionPicker, SessionPickerAction as Action};
    let (width, theme, global) = (number(&v["width"]) as usize, theme(&v["theme"]), v["global"] == true);
    let records = match session_sources::discover(Path::new(v["cwd"].as_str().unwrap()), Path::new(v["kiss_dir"].as_str().unwrap()), global) {
        Ok(records) => records,
        Err(error) => return json!({ "error": format!("{error:#}") }),
    };
    let shown = |r: &session_sources::SessionRecord| {
        let modified = r.modified.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() as u64;
        json!([r.source.name(), r.id, r.title, r.cwd, modified, r.entry_count])
    };
    let rows: Vec<Value> = records
        .iter()
        .map(|r| {
            let messages = match session_sources::import(&r.source) {
                Ok(messages) => json!(messages),
                Err(error) => json!({ "error": format!("{error:#}") }),
            };
            json!([shown(r), messages])
        })
        .collect();
    let mut view = SessionPicker::new(records, global, v["current"].as_str().map(PathBuf::from), text(&v["query"]));
    let mut frames = vec![json!(["", view.render(width, &theme)])];
    for k in list(&v["keys"]) {
        let done = match view.handle_key(&key(k)) {
            Action::None => json!("none"),
            Action::Close => json!("close"),
            Action::ToggleScope => json!("scope"),
            Action::Resume(record) => shown(&record),
            Action::Rename { path, name } => {
                view.renamed(&path, &name);
                json!(["rename", path, name])
            }
        };
        frames.push(json!([done, view.query, view.render(width, &theme)]));
    }
    json!([rows, frames])
}

fn notices(v: &Value) -> Value {
    let mut n = notifications::Notifications::from_env();
    let start = Instant::now();
    let mut out = vec![json!(n.description())];
    let mut now = start;
    for step in list(&v["steps"]) {
        let on = step[1] == true;
        let mut sent = Vec::new();
        let mut command = Value::Null;
        match step[0].as_str().unwrap() {
            "wait" => now += nanos(&step[1]),
            "focus" => n.input(&InputEvent::Focus(on)),
            "key" => n.input(&InputEvent::Key(KeyEvent::default())),
            "release" => n.input(&InputEvent::KeyRelease(KeyEvent::default())),
            "paste" => n.input(&InputEvent::Paste("x".into())),
            "finished" => n.prompt_finished(false, on, now),
            "cancelled" => n.prompt_finished(true, true, now),
            "started" => n.started(),
            "working" => n.status(ProgramStatus::Working, on, now),
            "permission" => n.status(ProgramStatus::Blocked(kiss_tui::BlockedKind::Permission, "Approve"), on, now),
            "auth" => n.status(ProgramStatus::Blocked(kiss_tui::BlockedKind::Auth, "Sign in"), on, now),
            "delivered" => n.delivery_finished(&if on { Ok(()) } else { Err("no".into()) }),
            _ => {
                if let Some(c) = n.poll(now, &mut sent).unwrap() {
                    let words = std::iter::once(c.as_std().get_program()).chain(c.as_std().get_args());
                    command = words.map(|word| json!(word.to_str())).collect();
                }
            }
        }
        out.push(json!([String::from_utf8(sent).unwrap(), command, n.deadline().map(|at| (at - start).as_nanos() as u64)]));
    }
    out.push(json!(n.description()));
    Value::Array(out)
}

/// The paths of a paste, and what each of them attaches. The clipboard is never read.
fn attach(v: &Value) -> Value {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let Some(paths) = attachments::dropped_paths(v["pasted"].as_str().unwrap(), home.as_deref()) else { return Value::Null };
    let cwd = Path::new(v["cwd"].as_str().unwrap());
    paths
        .iter()
        .map(|path| {
            let image = match attachments::read_image_file(path) {
                // Two encoders pack a scaled image in different bytes, so only its type counts.
                Ok(Some(image)) if image.mime_type == "image/jpeg" || v["scaled"] == true => json!(image.mime_type),
                Ok(Some(image)) => json!([image.mime_type, &*image.data]),
                Ok(None) => Value::Null,
                Err(error) => json!(error.to_string().split(" could not be").next()),
            };
            json!([path, attachments::file_mention(cwd, path), image])
        })
        .collect()
}

fn main() {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let answer = match v["kind"].as_str().unwrap() {
            "workflow" => workflow(&v),
            "jobs" => jobs(&v),
            "picker" => picker(&v),
            "attach" => attach(&v),
            _ => notices(&v),
        };
        writeln!(out, "{answer}").unwrap();
    }
}
