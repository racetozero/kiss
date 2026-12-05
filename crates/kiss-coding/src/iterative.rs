//! Bounded loop and autoresearch jobs in persistent child sessions.

use crate::autoresearch::{self, Halt};
use crate::child_turn;
use crate::session_runner::AgentSession;
use crate::subagents::{AgentStatus, ForkTurns};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore, watch};
use tokio_util::sync::CancellationToken;

pub type JobId = u64;

const MAX_ACTIVE_JOBS: usize = 4;
const MAX_RETAINED_JOBS: usize = 20;
pub const MAX_ITERATIONS: u32 = 100;
/// Consecutive autoresearch turns without a logged experiment before the job pauses.
const MAX_TURNS_WITHOUT_RUN: u32 = 3;

pub fn format_interval(interval: Duration) -> String {
    let mut nanos = interval.as_nanos();
    let units = [
        (86_400_000_000_000_u128, "d"),
        (3_600_000_000_000, "h"),
        (60_000_000_000, "m"),
        (1_000_000_000, "s"),
        (1_000_000, "ms"),
        (1_000, "us"),
        (1, "ns"),
    ];
    let mut output = String::new();
    for (size, suffix) in units {
        let count = nanos / size;
        if count > 0 {
            output.push_str(&format!("{count}{suffix}"));
            nanos %= size;
        }
    }
    if output.is_empty() {
        output.push_str("0s");
    }
    output
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Loop,
    Autoresearch,
}

impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loop => "loop",
            Self::Autoresearch => "autoresearch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
}

impl JobStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Stopped)
    }
}

#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub id: JobId,
    pub kind: JobKind,
    pub goal: String,
    pub status: JobStatus,
    pub iteration: u32,
    pub limit: Option<u32>,
    pub interval: Option<Duration>,
    pub tokens: u64,
    pub elapsed: Duration,
    pub session_id: String,
    pub latest_result: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JobSummary {
    pub id: JobId,
    pub kind: JobKind,
    pub goal: String,
    pub status: JobStatus,
    pub iteration: u32,
    pub limit: Option<u32>,
    pub interval: Option<Duration>,
    pub tokens: u64,
    pub elapsed: Duration,
}

struct JobState {
    status: JobStatus,
    iteration: u32,
    tokens: u64,
    latest_result: Option<String>,
    error: Option<String>,
}

pub struct JobRecord {
    id: JobId,
    kind: JobKind,
    goal: String,
    limit: Option<u32>,
    interval: Option<Duration>,
    session_id: String,
    child: Arc<AgentSession>,
    started: Instant,
    state: Mutex<JobState>,
    cancel: CancellationToken,
    wake: Notify,
    version: watch::Sender<u64>,
    parent: Weak<AgentSession>,
}

impl JobRecord {
    pub fn snapshot(&self) -> JobSnapshot {
        let state = self.state.lock().unwrap();
        JobSnapshot {
            id: self.id,
            kind: self.kind,
            goal: self.goal.clone(),
            status: state.status,
            iteration: state.iteration,
            limit: self.limit,
            interval: self.interval,
            tokens: state.tokens,
            elapsed: self.started.elapsed(),
            session_id: self.session_id.clone(),
            latest_result: state.latest_result.clone(),
            error: state.error.clone(),
        }
    }

    fn summary(&self) -> JobSummary {
        let state = self.state.lock().unwrap();
        JobSummary {
            id: self.id,
            kind: self.kind,
            goal: self.goal.clone(),
            status: state.status,
            iteration: state.iteration,
            limit: self.limit,
            interval: self.interval,
            tokens: state.tokens,
            elapsed: self.started.elapsed(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn pause(&self) {
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, JobStatus::Running | JobStatus::Queued) {
            state.status = JobStatus::Paused;
            drop(state);
            self.signal();
        }
    }

    pub fn resume(&self) {
        let mut state = self.state.lock().unwrap();
        if state.status == JobStatus::Paused {
            state.status = JobStatus::Running;
            drop(state);
            self.wake.notify_waiters();
            self.signal();
        }
    }

    /// Pause between iterations and say why in the job's error line.
    fn pause_with(&self, reason: String) {
        self.state.lock().unwrap().error = Some(reason);
        self.pause();
    }

    pub fn is_paused(&self) -> bool {
        self.state.lock().unwrap().status == JobStatus::Paused
    }

    pub fn stop(&self) {
        if self.state.lock().unwrap().status.is_finished() {
            return;
        }
        self.cancel.cancel();
        self.child.abort();
        self.wake.notify_waiters();
    }

    fn signal(&self) {
        self.version
            .send_modify(|version| *version = version.wrapping_add(1));
        if let Some(parent) = self.parent.upgrade() {
            parent.emit_iterative(self.id, *self.version.borrow());
        }
    }

    /// Leave `Queued`. A pause that was requested first stays in force.
    fn mark_running(&self) {
        let mut state = self.state.lock().unwrap();
        if state.status == JobStatus::Queued {
            state.status = JobStatus::Running;
            drop(state);
            self.signal();
        }
    }

    /// Record the outcome of the run task, which is the only caller.
    fn finish(&self, status: JobStatus) {
        self.state.lock().unwrap().status = status;
        self.signal();
    }

    async fn wait_until_ready(&self) -> bool {
        loop {
            // Register before the state check so a concurrent resume cannot
            // notify between that check and creation of the waiting future.
            let resumed = self.wake.notified();
            if self.cancel.is_cancelled() {
                return false;
            }
            if !self.is_paused() {
                return true;
            }
            tokio::select! {
                _ = self.cancel.cancelled() => return false,
                _ = resumed => {}
            }
        }
    }
}

pub struct IterativeRuntime {
    parent: Weak<AgentSession>,
    jobs: Mutex<Vec<Arc<JobRecord>>>,
    next_id: AtomicU64,
    permits: Arc<Semaphore>,
}

impl IterativeRuntime {
    pub(crate) fn new(parent: Weak<AgentSession>) -> Arc<Self> {
        Arc::new(Self {
            parent,
            jobs: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            permits: Arc::new(Semaphore::new(MAX_ACTIVE_JOBS)),
        })
    }

    pub fn start(
        self: &Arc<Self>,
        kind: JobKind,
        request: JobRequest,
    ) -> anyhow::Result<Arc<JobRecord>> {
        let JobRequest {
            goal,
            limit,
            interval,
        } = request;
        let parent = self
            .parent
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("the parent session has closed"))?;
        // An autoresearch job reverts every discarded experiment with Git, so
        // it must be the only job that edits the working tree.
        let active: Vec<JobKind> = self
            .jobs
            .lock()
            .map_err(|_| anyhow::anyhow!("the job list is unavailable"))?
            .iter()
            .filter(|job| !job.state.lock().unwrap().status.is_finished())
            .map(|job| job.kind)
            .collect();
        if kind == JobKind::Autoresearch && !active.is_empty() {
            anyhow::bail!(
                "{} other job(s) are active. Autoresearch reverts discarded experiments with Git and needs the working tree to itself. Stop the other jobs in /jobs, then start autoresearch again.",
                active.len()
            );
        }
        if active.contains(&JobKind::Autoresearch) {
            anyhow::bail!(
                "an autoresearch job is active, and it reverts discarded experiments with Git. Wait for it to finish or stop it in /jobs, then start this job again."
            );
        }
        if kind == JobKind::Autoresearch {
            autoresearch::check_clean_tree(parent.manager.lock().unwrap().cwd())?;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let limit = limit.map(|limit| limit.clamp(1, MAX_ITERATIONS));
        let task_name = format!("{}_{}", kind.label(), id);
        let child = parent.create_subagent_session(
            &task_name,
            &format!("/root/{task_name}"),
            ForkTurns::All,
            None,
            None,
        )?;
        let session_id = child.manager.lock().unwrap().session_id().to_string();
        if kind == JobKind::Autoresearch {
            let settings = child.settings();
            let cwd = child.manager.lock().unwrap().cwd().to_path_buf();
            for tool in autoresearch::experiment_tools(
                cwd.clone(),
                settings.shell_path,
                settings.shell_command_prefix,
            ) {
                child.install_session_tool(tool);
            }
            child.set_compaction_summary(Arc::new(move || autoresearch::compaction_summary(&cwd)));
        }
        let (version, _) = watch::channel(0);
        let record = Arc::new(JobRecord {
            id,
            kind,
            goal,
            limit,
            interval,
            session_id,
            child,
            started: Instant::now(),
            state: Mutex::new(JobState {
                status: JobStatus::Queued,
                iteration: 0,
                tokens: 0,
                latest_result: None,
                error: None,
            }),
            cancel: CancellationToken::new(),
            wake: Notify::new(),
            version,
            parent: self.parent.clone(),
        });

        let mut jobs = self
            .jobs
            .lock()
            .map_err(|_| anyhow::anyhow!("the job list is unavailable"))?;
        jobs.push(record.clone());
        while jobs.len() > MAX_RETAINED_JOBS {
            let Some(position) = jobs
                .iter()
                .position(|job| job.state.lock().unwrap().status.is_finished())
            else {
                break;
            };
            jobs.remove(position);
        }
        drop(jobs);

        let runtime = self.clone();
        let running = record.clone();
        tokio::spawn(async move { runtime.run(running).await });
        record.signal();
        Ok(record)
    }

    async fn run(self: Arc<Self>, job: Arc<JobRecord>) {
        let permit = tokio::select! {
            _ = job.cancel.cancelled() => None,
            permit = self.permits.clone().acquire_owned() => permit.ok(),
        };
        let Some(_permit) = permit else {
            job.finish(JobStatus::Stopped);
            return;
        };
        if !job.wait_until_ready().await {
            job.finish(JobStatus::Stopped);
            return;
        }
        job.mark_running();

        let research = job.kind == JobKind::Autoresearch;
        let cwd = job.child.manager.lock().unwrap().cwd().to_path_buf();
        let mut turns_without_run = 0_u32;
        let mut iteration = 1_u32;
        loop {
            if !job.wait_until_ready().await {
                job.finish(JobStatus::Stopped);
                return;
            }
            job.state.lock().unwrap().iteration = iteration;
            job.signal();

            let runs_before = research.then(|| autoresearch::Log::read(&cwd).runs.len());
            let outcome = child_turn::run_child_turn(
                &job.parent,
                &job.child,
                iteration_prompt(job.kind, &job.goal, iteration, job.limit),
                Some(job.cancel.clone()),
                None,
            )
            .await;
            {
                let mut state = job.state.lock().unwrap();
                state.tokens = state.tokens.saturating_add(outcome.usage.total_tokens);
                state.latest_result = outcome.result.clone();
                state.error = outcome.error.clone();
            }
            job.signal();

            if job.cancel.is_cancelled() || outcome.status == AgentStatus::Interrupted {
                job.finish(JobStatus::Stopped);
                return;
            }
            if outcome.status == AgentStatus::Failed {
                job.finish(JobStatus::Failed);
                return;
            }
            if outcome
                .result
                .as_deref()
                .is_some_and(contains_completion_marker)
            {
                job.finish(JobStatus::Completed);
                return;
            }
            if research {
                match autoresearch::halt(&cwd) {
                    Some(Halt::LimitReached(limit)) => {
                        job.state.lock().unwrap().error = Some(format!(
                            "Done: maxIterations ({limit}) in .auto/config.json is reached. Raise it to continue."
                        ));
                        job.finish(JobStatus::Completed);
                        return;
                    }
                    Some(Halt::FailureStreak(streak)) => job.pause_with(format!(
                        "Paused after {streak} consecutive discards or crashes. Press p to resume, or x to stop."
                    )),
                    None => {}
                }
                if runs_before == Some(autoresearch::Log::read(&cwd).runs.len()) {
                    turns_without_run += 1;
                } else {
                    turns_without_run = 0;
                    // The turn logged a run, so the tree is committed or
                    // reverted: a clean point to rebuild the context from
                    // `.auto/` before it fills up.
                    let (used, window) = job.child.context_usage();
                    if let Some(percent) = autoresearch::compact_at_percent(&cwd)
                        && window > 0
                        && used as f64 >= window as f64 * percent / 100.0
                    {
                        let _ = job.child.compact(None).await;
                    }
                }
                if turns_without_run >= MAX_TURNS_WITHOUT_RUN {
                    turns_without_run = 0;
                    job.pause_with(format!(
                        "Paused after {MAX_TURNS_WITHOUT_RUN} turns that logged no experiment. Press p to resume, or x to stop."
                    ));
                }
            }
            if job.limit == Some(iteration) {
                job.finish(JobStatus::Completed);
                return;
            }
            if let Some(interval) = job.interval {
                tokio::select! {
                    _ = job.cancel.cancelled() => {
                        job.finish(JobStatus::Stopped);
                        return;
                    }
                    _ = tokio::time::sleep(interval) => {}
                }
            }
            iteration = iteration.saturating_add(1);
        }
    }

    pub fn get(&self, id: JobId) -> Option<Arc<JobRecord>> {
        self.jobs
            .lock()
            .ok()?
            .iter()
            .find(|job| job.id == id)
            .cloned()
    }

    pub fn summaries(&self) -> Vec<JobSummary> {
        self.jobs
            .lock()
            .map(|jobs| jobs.iter().map(|job| job.summary()).collect())
            .unwrap_or_default()
    }

    pub fn has_queued_or_running(&self) -> bool {
        self.jobs.lock().is_ok_and(|jobs| {
            jobs.iter().any(|job| {
                matches!(
                    job.state.lock().unwrap().status,
                    JobStatus::Queued | JobStatus::Running
                )
            })
        })
    }

    pub fn active_count(&self) -> usize {
        self.jobs
            .lock()
            .map(|jobs| {
                jobs.iter()
                    .filter(|job| !job.state.lock().unwrap().status.is_finished())
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn latest(&self) -> Option<Arc<JobRecord>> {
        self.jobs.lock().ok()?.last().cloned()
    }

    pub(crate) fn stop_all(&self) {
        if let Ok(jobs) = self.jobs.lock() {
            for job in jobs.iter() {
                job.stop();
            }
        }
    }
}

/// A validated `/loop` or `/autoresearch` request: the goal, and at most
/// one of an iteration limit (`--iterations N` at the end) and an interval
/// (a leading duration such as `15m`, loops only).
#[derive(Debug, PartialEq)]
pub struct JobRequest {
    goal: String,
    limit: Option<u32>,
    interval: Option<Duration>,
}

impl JobRequest {
    pub fn parse(kind: JobKind, arguments: &str) -> Result<JobRequest, String> {
        let arguments = arguments.trim();
        let (goal, limit) = if let Some((goal, value)) = arguments.rsplit_once("--iterations") {
            let value = value.trim();
            if value.is_empty() || value.split_whitespace().count() != 1 {
                return Err("use --iterations N at the end of the job goal".into());
            }
            let limit = value
                .parse::<u32>()
                .ok()
                .filter(|limit| *limit > 0)
                .ok_or_else(|| "iterations must be a positive number".to_string())?;
            (goal.trim(), Some(limit))
        } else {
            (arguments, None)
        };

        let mut words = goal.splitn(2, char::is_whitespace);
        let first = words.next().unwrap_or_default();
        let parsed_interval = parse_interval(first)?;
        if kind == JobKind::Autoresearch && parsed_interval.is_some() {
            return Err("autoresearch does not support an interval".into());
        }
        let interval = (kind == JobKind::Loop).then_some(parsed_interval).flatten();
        if interval.is_some() && limit.is_some() {
            return Err("an interval and --iterations cannot be used together".into());
        }
        let goal = if interval.is_some() {
            words.next().unwrap_or_default().trim()
        } else {
            goal
        };
        if goal.is_empty() {
            return Err("the job goal cannot be empty".into());
        }
        Ok(JobRequest {
            goal: goal.to_string(),
            limit,
            interval,
        })
    }
}

fn parse_interval(value: &str) -> Result<Option<Duration>, String> {
    if !value
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'.')
    {
        return Ok(None);
    }

    let mut offset = 0;
    let mut seconds = 0.0;
    let mut components = 0;
    while offset < value.len() {
        let number_start = offset;
        let mut dot = false;
        while let Some(byte) = value.as_bytes().get(offset) {
            if byte.is_ascii_digit() {
                offset += 1;
            } else if *byte == b'.' && !dot {
                dot = true;
                offset += 1;
            } else {
                break;
            }
        }
        let number = value[number_start..offset].parse::<f64>().ok();
        let Some(number) = number.filter(|number| number.is_finite() && *number >= 0.0) else {
            return if components == 0 {
                Ok(None)
            } else {
                Err(format!("invalid loop interval: {value}"))
            };
        };
        let rest = &value[offset..];
        let Some((suffix, scale)) = [
            ("ns", 0.000_000_001),
            ("us", 0.000_001),
            ("µs", 0.000_001),
            ("ms", 0.001),
            ("s", 1.0),
            ("m", 60.0),
            ("h", 3_600.0),
            ("d", 86_400.0),
        ]
        .into_iter()
        .find(|(suffix, _)| rest.starts_with(suffix)) else {
            return if components == 0 {
                Ok(None)
            } else {
                Err(format!("invalid loop interval: {value}"))
            };
        };
        seconds += number * scale;
        offset += suffix.len();
        components += 1;
    }

    let interval = Duration::try_from_secs_f64(seconds)
        .map_err(|_| format!("loop interval is too large: {value}"))?;
    if interval.is_zero() {
        return Err("the loop interval must be greater than zero".into());
    }
    Ok(Some(interval))
}

fn contains_completion_marker(result: &str) -> bool {
    result.to_ascii_lowercase().contains("[goal-complete]")
}

fn iteration_prompt(kind: JobKind, goal: &str, iteration: u32, limit: Option<u32>) -> String {
    let position = limit.map_or_else(
        || format!("iteration {iteration}"),
        |limit| format!("iteration {iteration} of {limit}"),
    );
    match kind {
        JobKind::Loop => format!(
            "You are in {position} for this goal:\n\n{goal}\n\nWork directly in the shared repository. Make one useful, verified unit of progress. Do not ask for permission. End the answer with exactly [goal-complete] if the goal is fully achieved and verified. Otherwise end with exactly [continue]."
        ),
        JobKind::Autoresearch => format!(
            "Autoresearch job, {position}, for this goal:

{goal}

{AUTORESEARCH_RULES}"
        ),
    }
}

/// The autoresearch contract, from the pi-autoresearch v2.0.0 create skill.
const AUTORESEARCH_RULES: &str = "Work directly in the shared repository. Do not ask for permission: nobody answers a background job. Use the init_experiment and run_experiment tools. They are the only way to run and record an experiment. Do not replace them with bash benchmarks or handwritten logs.

Setup, when .auto/prompt.md does not exist:
1. Infer the goal, the primary metric, its unit, and whether lower or higher is better. Call init_experiment at once, before you implement, optimize, or explore at length.
2. Read enough source to define a representative benchmark. Write .auto/prompt.md with these sections: Objective, Metrics (primary and secondary), How to Run, Files in Scope, Off Limits, Constraints, and What's Been Tried. A new agent must be able to continue from this file alone.
3. Write .auto/measure.sh and make it executable. Use `set -euo pipefail`, fail fast on syntax errors, run the workload, and print `METRIC <name>=<number>` for the primary metric and any secondary metrics. For a fast, noisy benchmark, run the workload several times and print the median. Print data that helps you choose the next experiment, such as phase times.
4. Write .auto/checks.sh only when the goal requires correctness (tests, types, lint). Keep its output short: only the last 80 lines reach you when it fails. Keep every benchmark helper file inside .auto/: a discarded or crashed run reverts all uncommitted files outside .auto/.
5. Call run_experiment. The first successful run is the baseline.

Resume, when .auto/prompt.md exists: read it, .auto/ideas.md if it exists, the end of .auto/log.jsonl, and git log. Do not call init_experiment again unless the benchmark, metric, or workload changes.

Loop rules:
- Make one focused change, then call run_experiment with a description and a hypothesis. It decides keep or discard from the primary metric, commits a kept change, reverts every other change outside .auto/, and logs the run. Do not commit, revert, or edit .auto/log.jsonl yourself. Run at least one experiment in each turn.
- Pass prev_learning with the takeaway from the previous run, and asi with what you learned. A discarded change is reverted, so the log is its only record. Annotate failures and crashes well.
- The primary metric decides. Simpler is better: use keep_on_tie for a simplification with equal performance, and do not keep ugly complexity for a tiny gain. When marginal confidence is below 1.0, consider a verification rerun.
- Do not thrash. Do not repeat a discarded idea unless an assumption changed; then pass revisits_run. When stuck, re-read the source and the profile data and think about where the time goes.
- If a crash is trivial to fix, fix it. Otherwise log it and move on.
- If run_experiment reports a format error, fix the METRIC output of .auto/measure.sh and run it again.
- Add promising ideas that you will not try now to .auto/ideas.md. Update What's Been Tried in .auto/prompt.md as results accumulate, with why each discarded idea failed and what would justify a retry.

End the answer with a short report of the runs in this turn and their results. Then end with exactly [continue]. End with exactly [goal-complete] only when no promising idea remains: first delete .auto/ideas.md and write a final summary in .auto/prompt.md.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iterative_job_arguments_accept_optional_count_or_interval() {
        assert_eq!(
            JobRequest::parse(JobKind::Loop, "fix the parser --iterations 7").unwrap(),
            JobRequest {
                goal: "fix the parser".into(),
                limit: Some(7),
                interval: None,
            }
        );
        assert_eq!(
            JobRequest::parse(JobKind::Loop, "2d4h measure startup time").unwrap(),
            JobRequest {
                goal: "measure startup time".into(),
                limit: None,
                interval: Some(Duration::from_secs(2 * 86_400 + 4 * 3_600)),
            }
        );
        assert_eq!(
            JobRequest::parse(JobKind::Autoresearch, "measure startup time").unwrap(),
            JobRequest {
                goal: "measure startup time".into(),
                limit: None,
                interval: None,
            }
        );
        assert!(JobRequest::parse(JobKind::Loop, "fix it --iterations 0").is_err());
        assert!(JobRequest::parse(JobKind::Loop, "--iterations 4").is_err());
        assert!(JobRequest::parse(JobKind::Loop, "15m fix it --iterations 4").is_err());
        assert!(JobRequest::parse(JobKind::Autoresearch, "15m fix it").is_err());
        assert!(JobRequest::parse(JobKind::Loop, "0s fix it").is_err());
        assert!(JobRequest::parse(JobKind::Loop, "2h30wat fix it").is_err());
    }

    use kiss_ai::{AssistantEvent, AssistantMessage, ContentBlock, EventStream, StopReason};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn unlimited_prompts_do_not_claim_a_limit() {
        let prompt = iteration_prompt(JobKind::Loop, "fix tests", 2, None);
        assert!(prompt.contains("iteration 2 for this goal"));
        assert!(!prompt.contains("iteration 2 of"));
    }

    #[test]
    fn interval_format_uses_compound_units() {
        assert_eq!(
            format_interval(Duration::from_secs(2 * 86_400 + 4 * 3_600)),
            "2d4h"
        );
        assert_eq!(format_interval(Duration::from_millis(1_500)), "1s500ms");
    }

    #[test]
    fn prompts_define_progress_and_completion() {
        let loop_prompt = iteration_prompt(JobKind::Loop, "fix tests", 2, Some(10));
        assert!(loop_prompt.contains("iteration 2 of 10"));
        assert!(loop_prompt.contains("[goal-complete]"));
        assert!(loop_prompt.contains("[continue]"));

        let research = iteration_prompt(JobKind::Autoresearch, "make it faster", 1, None);
        assert!(research.contains("init_experiment"));
        assert!(research.contains("run_experiment"));
        assert!(research.contains("[continue]"));
    }

    #[test]
    fn completion_marker_is_case_insensitive() {
        assert!(contains_completion_marker("done\n[GOAL-COMPLETE]"));
        assert!(!contains_completion_marker("keep going\n[continue]"));
    }

    fn parent_session() -> Arc<AgentSession> {
        parent_session_in(std::path::Path::new("/test"))
    }

    fn parent_session_in(cwd: &std::path::Path) -> Arc<AgentSession> {
        let registry = kiss_ai::Registry::from_builtin();
        let model = registry.all().first().unwrap().clone();
        AgentSession::new(
            crate::SessionManager::in_memory(cwd),
            Vec::new(),
            registry,
            crate::Settings::default(),
            "test".into(),
            model,
            kiss_ai::ThinkingLevel::Off,
            None,
            Arc::new(|_| {}),
        )
    }

    #[tokio::test]
    async fn autoresearch_gets_the_experiment_tools_and_the_working_tree_to_itself() {
        let directory = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(directory.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "start",
        ]);
        let parent = parent_session_in(directory.path());
        let runtime = parent.iterative_jobs().unwrap();
        let start = |kind| runtime.start(kind, JobRequest::parse(kind, "go").unwrap());

        let research = start(JobKind::Autoresearch).unwrap();
        research.pause();
        let tools = research.child.available_tool_names();
        assert!(tools.contains(&"init_experiment".to_string()));
        assert!(tools.contains(&"run_experiment".to_string()));
        assert!(
            !parent
                .available_tool_names()
                .contains(&"run_experiment".to_string())
        );
        let error = start(JobKind::Loop).err().unwrap().to_string();
        assert!(error.contains("autoresearch job is active"), "{error}");
        research.stop();
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut updates = research.subscribe();
            while !research.snapshot().status.is_finished() {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        let looping = start(JobKind::Loop).unwrap();
        looping.pause();
        assert!(
            !looping
                .child
                .available_tool_names()
                .contains(&"run_experiment".to_string())
        );
        let error = start(JobKind::Autoresearch).err().unwrap().to_string();
        assert!(error.contains("other job(s) are active"), "{error}");
        looping.stop();
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut updates = looping.subscribe();
            while !looping.snapshot().status.is_finished() {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        std::fs::write(directory.path().join("work.txt"), "unsaved").unwrap();
        let error = start(JobKind::Autoresearch).err().unwrap().to_string();
        assert!(error.contains("uncommitted changes"), "{error}");
    }

    /// A fake model that answers with `script` in order, then with `[continue]`.
    #[cfg(unix)]
    fn scripted(parent: &AgentSession, script: Vec<AssistantMessage>) {
        let calls = Arc::new(AtomicUsize::new(0));
        parent.set_stream_fn(Some(Arc::new(move |_, _, _| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let message = script.get(call).cloned().unwrap_or_else(|| {
                let mut message = AssistantMessage::empty("fake", "fake", "fake");
                message
                    .content
                    .push(ContentBlock::text("thinking\n[continue]"));
                message.stop_reason = StopReason::Stop;
                // Context use is read from the usage a reply reports.
                message.usage.input = 50_000;
                message
            });
            let (sink, stream) = EventStream::channel();
            sink.send(AssistantEvent::Start {
                partial: message.clone(),
            });
            sink.done(message);
            stream
        })));
    }

    #[cfg(unix)]
    fn tool_call(name: &str, arguments: serde_json::Value) -> AssistantMessage {
        let mut message = AssistantMessage::empty("fake", "fake", "fake");
        message
            .content
            .push(ContentBlock::ToolCall(kiss_ai::ToolCall {
                id: format!("call_{name}"),
                name: name.into(),
                arguments,
                thought_signature: None,
                arguments_error: None,
            }));
        message.stop_reason = StopReason::ToolUse;
        message
    }

    /// Start autoresearch in `cwd` and wait until it pauses or finishes.
    #[cfg(unix)]
    async fn settle_autoresearch(
        cwd: &std::path::Path,
        script: Vec<AssistantMessage>,
    ) -> JobSnapshot {
        let parent = parent_session_in(cwd);
        scripted(&parent, script);
        let job = parent
            .iterative_jobs()
            .unwrap()
            .start(
                JobKind::Autoresearch,
                JobRequest::parse(JobKind::Autoresearch, "make t smaller").unwrap(),
            )
            .unwrap();
        let mut updates = job.subscribe();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let status = job.snapshot().status;
                if status.is_finished() || status == JobStatus::Paused {
                    break;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let snapshot = job.snapshot();
        job.stop();
        snapshot
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_autoresearch_turn_runs_the_tools_through_the_agent_loop() {
        let directory = crate::autoresearch::test_repo();
        let cwd = directory.path();
        let mut done = AssistantMessage::empty("fake", "fake", "fake");
        done.content
            .push(ContentBlock::text("baseline kept\n[goal-complete]"));
        done.stop_reason = StopReason::Stop;
        let snapshot = settle_autoresearch(
            cwd,
            vec![
                tool_call(
                    "init_experiment",
                    serde_json::json!({"name": "speed", "metric_name": "t"}),
                ),
                tool_call(
                    "run_experiment",
                    serde_json::json!({"description": "baseline"}),
                ),
                done,
            ],
        )
        .await;
        assert_eq!(snapshot.status, JobStatus::Completed, "{snapshot:?}");
        let log = autoresearch::Log::read(cwd);
        assert_eq!(log.runs.len(), 1);
        assert_eq!(log.baseline(), Some(10.0));
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(status.stdout.is_empty(), "{status:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_full_context_is_rebuilt_from_the_saved_files_between_turns() {
        let directory = crate::autoresearch::test_repo();
        let cwd = directory.path();
        std::fs::write(
            cwd.join(".auto/config.json"),
            "{\"compactAtPercent\": 0.001}",
        )
        .unwrap();
        std::fs::write(cwd.join(".auto/prompt.md"), "# Autoresearch: smaller t").unwrap();
        let parent = parent_session_in(cwd);
        // Enough earlier conversation that compaction has something to drop.
        parent
            .manager
            .lock()
            .unwrap()
            .append_message(kiss_agent::AgentMessage::user("x".repeat(200_000)))
            .unwrap();
        scripted(
            &parent,
            vec![
                tool_call(
                    "init_experiment",
                    serde_json::json!({"name": "speed", "metric_name": "t"}),
                ),
                tool_call(
                    "run_experiment",
                    serde_json::json!({"description": "baseline"}),
                ),
            ],
        );
        let job = parent
            .iterative_jobs()
            .unwrap()
            .start(
                JobKind::Autoresearch,
                JobRequest::parse(JobKind::Autoresearch, "make t smaller").unwrap(),
            )
            .unwrap();
        let mut updates = job.subscribe();
        tokio::time::timeout(Duration::from_secs(20), async {
            while job.snapshot().status != JobStatus::Paused {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let messages = job
            .child
            .manager
            .lock()
            .unwrap()
            .build_session_context()
            .messages;
        job.stop();
        let summary = messages
            .iter()
            .find_map(|message| match message {
                kiss_agent::AgentMessage::CompactionSummary(summary) => {
                    Some(summary.summary.clone())
                }
                _ => None,
            })
            .expect("the job compacted");
        assert!(
            summary.starts_with("# Autoresearch Compaction Summary"),
            "{summary}"
        );
        assert!(summary.contains("# Autoresearch: smaller t"), "{summary}");
        assert!(summary.contains("Baseline (#1): 10"), "{summary}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn autoresearch_pauses_after_turns_without_an_experiment() {
        let directory = crate::autoresearch::test_repo();
        let snapshot = settle_autoresearch(directory.path(), Vec::new()).await;
        assert_eq!(snapshot.status, JobStatus::Paused);
        assert_eq!(snapshot.iteration, MAX_TURNS_WITHOUT_RUN);
        assert!(snapshot.error.unwrap().contains("logged no experiment"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn autoresearch_stops_at_max_iterations_and_pauses_on_a_failure_streak() {
        let config = "{\"type\":\"config\",\"name\":\"s\",\"metricName\":\"t\",\"bestDirection\":\"lower\"}\n";

        let directory = crate::autoresearch::test_repo();
        std::fs::write(
            directory.path().join(".auto/log.jsonl"),
            format!("{config}{{\"run\":1,\"metric\":10,\"status\":\"keep\"}}\n"),
        )
        .unwrap();
        std::fs::write(
            directory.path().join(".auto/config.json"),
            "{\"maxIterations\": 1}",
        )
        .unwrap();
        let snapshot = settle_autoresearch(directory.path(), Vec::new()).await;
        assert_eq!(snapshot.status, JobStatus::Completed);
        assert_eq!(snapshot.iteration, 1);
        assert!(snapshot.error.unwrap().contains("maxIterations (1)"));

        let directory = crate::autoresearch::test_repo();
        let mut log = format!("{config}{{\"run\":1,\"metric\":10,\"status\":\"keep\"}}\n");
        for run in 2..=23 {
            log.push_str(&format!(
                "{{\"run\":{run},\"metric\":11,\"status\":\"discard\"}}\n"
            ));
        }
        std::fs::write(directory.path().join(".auto/log.jsonl"), log).unwrap();
        let snapshot = settle_autoresearch(directory.path(), Vec::new()).await;
        assert_eq!(snapshot.status, JobStatus::Paused);
        assert_eq!(snapshot.iteration, 1);
        assert!(snapshot.error.unwrap().contains("22 consecutive"));
    }

    #[tokio::test]
    async fn a_pause_that_arrives_before_the_job_starts_is_kept() {
        let parent = parent_session();
        let job = parent
            .iterative_jobs()
            .unwrap()
            .start(
                JobKind::Loop,
                JobRequest::parse(JobKind::Loop, "finish it").unwrap(),
            )
            .unwrap();
        job.pause();
        job.mark_running();
        assert!(job.is_paused());
        job.stop();
    }

    #[tokio::test]
    async fn a_paused_waiter_resumes_and_a_stopped_job_refuses_work() {
        let parent = parent_session();
        let job = parent
            .iterative_jobs()
            .unwrap()
            .start(
                JobKind::Loop,
                JobRequest::parse(JobKind::Loop, "finish it").unwrap(),
            )
            .unwrap();
        job.pause();
        let ready = job.wait_until_ready();
        tokio::pin!(ready);
        assert!(futures::poll!(&mut ready).is_pending());
        job.resume();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), ready)
                .await
                .unwrap()
        );
        job.stop();
        assert!(!job.wait_until_ready().await);
    }

    #[tokio::test]
    async fn one_job_reuses_its_forked_session_and_stops_early() {
        let parent = parent_session();
        parent
            .manager
            .lock()
            .unwrap()
            .append_message(kiss_agent::AgentMessage::user("parent context"))
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        parent.set_stream_fn(Some(Arc::new({
            let calls = calls.clone();
            move |_, _, _| {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                let text = if call == 0 {
                    "first change\n[continue]"
                } else {
                    "verified\n[goal-complete]"
                };
                let mut message = AssistantMessage::empty("fake", "fake", "fake");
                message.content.push(ContentBlock::text(text));
                message.stop_reason = StopReason::Stop;
                let (sink, stream) = EventStream::channel();
                sink.send(AssistantEvent::Start {
                    partial: message.clone(),
                });
                sink.done(message);
                stream
            }
        })));

        let runtime = parent.iterative_jobs().unwrap();
        let job = runtime
            .start(
                JobKind::Loop,
                JobRequest::parse(JobKind::Loop, "finish it").unwrap(),
            )
            .unwrap();
        let mut updates = job.subscribe();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !job.snapshot().status.is_finished() {
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        let snapshot = job.snapshot();
        assert_eq!(snapshot.status, JobStatus::Completed);
        assert_eq!(snapshot.iteration, 2);
        assert_eq!(snapshot.limit, None);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let messages = job
            .child
            .manager
            .lock()
            .unwrap()
            .build_session_context()
            .messages;
        assert!(matches!(
            messages.first(),
            Some(kiss_agent::AgentMessage::User(user)) if user.content.as_text() == "parent context"
        ));
        assert_eq!(
            messages
                .iter()
                .filter(|message| matches!(message, kiss_agent::AgentMessage::Assistant(_)))
                .count(),
            2
        );
        assert!(!snapshot.session_id.is_empty());
    }
}
