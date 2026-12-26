//! Autoresearch experiment tools: `init_experiment` and `run_experiment`.
//!
//! This is the tool contract of pi-autoresearch v2.0.0. `run_experiment`
//! runs the benchmark and the optional checks, reads `METRIC name=value`
//! lines, decides keep, discard, crash, or checks_failed by a fixed rule,
//! commits a kept change, reverts anything else, appends one line to
//! `.auto/log.jsonl`, and commits `.auto/` on every logged run.
//!
//! The tools hold no experiment state. Each call reads `.auto/log.jsonl`, so
//! a restarted or compacted job continues from the file, and the file stays
//! readable by the upstream finalize skill and dashboards.

use kiss_agent::tools::shell;
use kiss_agent::tools::truncate::truncate_tail;
use kiss_agent::{AgentTool, DynTool, ExecutionMode, ToolResult, ToolUpdateSink};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

const AUTO_DIR: &str = ".auto";
const LOG_PATH: &str = ".auto/log.jsonl";
const MEASURE_PATH: &str = ".auto/measure.sh";
const CHECKS_PATH: &str = ".auto/checks.sh";
const CONFIG_PATH: &str = ".auto/config.json";
const PROMPT_PATH: &str = ".auto/prompt.md";
const IDEAS_PATH: &str = ".auto/ideas.md";
/// Runs listed in a compaction summary (upstream's limit).
const SUMMARY_RUNS: usize = 50;
/// Kept runs listed as milestones in a compaction summary.
const SUMMARY_MILESTONES: usize = 15;
/// Context share at which a job compacts between turns, unless
/// `compactAtPercent` in `.auto/config.json` says otherwise.
const DEFAULT_COMPACT_AT_PERCENT: f64 = 70.0;
/// Git pathspec that leaves the session folder out of code commits and reverts.
const EXCLUDE_AUTO: &str = ":(exclude).auto";

/// Benchmark output sent to the model. The tool result already says what
/// was decided, so the model needs only the end of the output.
const MODEL_TAIL_LINES: usize = 10;
const MODEL_TAIL_BYTES: usize = 4 * 1024;
const CHECKS_TAIL_LINES: usize = 80;
/// Output kept in memory for each command. METRIC lines are read from it.
const CAPTURE_BYTES: usize = 256 * 1024;
const DEFAULT_TIMEOUT_SECONDS: f64 = 600.0;
const DEFAULT_CHECKS_TIMEOUT_SECONDS: f64 = 300.0;
/// Consecutive discards or crashes after which the job pauses (upstream's limit).
pub(crate) const FAILURE_STREAK_LIMIT: usize = 20;

static METRIC_LINE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?m)^METRIC\s+([\w.]+)=(\S+)\s*$").unwrap());
static METRIC_NAME: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[\w.]+$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Direction {
    #[default]
    Lower,
    Higher,
}

impl Direction {
    fn is_better(self, value: f64, than: f64) -> bool {
        match self {
            Self::Lower => value < than,
            Self::Higher => value > than,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Lower => "lower",
            Self::Higher => "higher",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Keep,
    Discard,
    Crash,
    ChecksFailed,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Discard => "discard",
            Self::Crash => "crash",
            Self::ChecksFailed => "checks_failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Span {
    name: String,
    started_at: u64,
    ended_at: u64,
    source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loop_seconds: Option<f64>,
    run_seconds: f64,
    checks_seconds: f64,
    #[serde(default)]
    spans: Vec<Span>,
}

/// One logged run, in the upstream `.auto/log.jsonl` format.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Run {
    pub run: u64,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub metric: f64,
    #[serde(default)]
    pub metrics: Map<String, Value>,
    pub status: Status,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub timestamp: u64,
    /// Recomputed from the config lines when the log is read.
    #[serde(default)]
    pub segment: u64,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asi: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timing: Option<Timing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigLine {
    name: Option<String>,
    metric_name: Option<String>,
    metric_unit: Option<String>,
    best_direction: Option<Direction>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    max_iterations: Option<u64>,
    /// A number, or `false` or `0` to turn compaction between turns off.
    compact_at_percent: Option<Value>,
}

fn read_config(cwd: &Path) -> Config {
    std::fs::read_to_string(cwd.join(CONFIG_PATH))
        .ok()
        .and_then(|text| serde_json::from_str::<Config>(&text).ok())
        .unwrap_or_default()
}

/// The experiment session rebuilt from `.auto/log.jsonl`.
#[derive(Debug, Default)]
pub(crate) struct Log {
    pub name: Option<String>,
    pub metric_name: String,
    pub metric_unit: String,
    pub direction: Direction,
    /// A config line exists, so `init_experiment` has run.
    pub configured: bool,
    pub segment: u64,
    pub runs: Vec<Run>,
}

impl Log {
    pub(crate) fn read(cwd: &Path) -> Log {
        Self::parse(&std::fs::read_to_string(cwd.join(LOG_PATH)).unwrap_or_default())
    }

    fn parse(text: &str) -> Log {
        let mut log = Log {
            metric_name: "metric".into(),
            ..Log::default()
        };
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value["type"] == "config" {
                let Ok(config) = serde_json::from_value::<ConfigLine>(value) else {
                    continue;
                };
                // A config line after runs starts a new segment and a new baseline.
                if !log.runs.is_empty() && log.configured {
                    log.segment += 1;
                }
                log.configured = true;
                log.name = config.name.or(log.name);
                log.metric_name = config.metric_name.unwrap_or(log.metric_name);
                log.metric_unit = config.metric_unit.unwrap_or(log.metric_unit);
                log.direction = config.best_direction.unwrap_or_default();
            } else if value["run"].is_u64()
                && let Ok(mut run) = serde_json::from_value::<Run>(value)
            {
                run.segment = log.segment;
                log.runs.push(run);
            }
        }
        log
    }

    fn current(&self) -> impl DoubleEndedIterator<Item = &Run> {
        self.runs.iter().filter(|run| run.segment == self.segment)
    }

    /// The first kept run of the current segment. Failures never set it.
    pub(crate) fn baseline(&self) -> Option<f64> {
        self.current()
            .find(|run| run.status == Status::Keep)
            .map(|run| run.metric)
    }

    pub(crate) fn best(&self) -> Option<f64> {
        self.current()
            .filter(|run| run.status == Status::Keep)
            .map(|run| run.metric)
            .reduce(|best, metric| {
                if self.direction.is_better(metric, best) {
                    metric
                } else {
                    best
                }
            })
    }

    pub(crate) fn segment_runs(&self) -> usize {
        self.current().count()
    }

    /// Trailing discards and crashes in the current segment.
    pub(crate) fn failure_streak(&self) -> usize {
        self.current()
            .rev()
            .take_while(|run| matches!(run.status, Status::Discard | Status::Crash))
            .count()
    }

    /// The first kept run with the same metric, unit, and direction, in any segment.
    fn first_comparable_baseline(&self) -> Option<&Run> {
        self.runs.iter().find(|run| {
            run.status == Status::Keep
                && run.metric_name.as_deref() == Some(&self.metric_name)
                && run.metric_unit.as_deref() == Some(&self.metric_unit)
                && run.direction == Some(self.direction)
        })
    }
}

pub(crate) fn max_iterations(cwd: &Path) -> Option<u64> {
    read_config(cwd).max_iterations.filter(|limit| *limit > 0)
}

/// The context share, in percent, at which the job compacts between turns.
/// `None` when `compactAtPercent` is `false` or `0`.
pub(crate) fn compact_at_percent(cwd: &Path) -> Option<f64> {
    match read_config(cwd).compact_at_percent {
        Some(Value::Bool(false)) => None,
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|percent| *percent > 0.0)
            .map(|percent| percent.min(100.0)),
        _ => Some(DEFAULT_COMPACT_AT_PERCENT),
    }
}

/// The reason an autoresearch job must not start another turn, if any.
pub(crate) enum Halt {
    /// `maxIterations` in `.auto/config.json` is reached. The job is done.
    LimitReached(u64),
    /// Too many consecutive discards or crashes. The job pauses.
    FailureStreak(usize),
}

pub(crate) fn halt(cwd: &Path) -> Option<Halt> {
    let log = Log::read(cwd);
    if let Some(limit) = max_iterations(cwd)
        && log.configured
        && log.segment_runs() as u64 >= limit
    {
        return Some(Halt::LimitReached(limit));
    }
    let streak = log.failure_streak();
    (streak > FAILURE_STREAK_LIMIT).then_some(Halt::FailureStreak(streak))
}

/// The compaction summary of an autoresearch job, built only from the files
/// in `.auto/`, with no model call: the session, the kept milestones, the
/// playbook, the ideas backlog, and the last 50 runs. Everything the loop
/// needs is on disk, so this loses nothing that matters.
pub(crate) fn compaction_summary(cwd: &Path) -> String {
    let log = Log::read(cwd);
    let unit = log.metric_unit.as_str();
    let read = |path: &str| {
        std::fs::read_to_string(cwd.join(path))
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    };
    let delta = |value: f64, baseline: Option<f64>| match baseline {
        Some(baseline) if baseline != 0.0 && value != baseline => {
            format!(" ({})", percent(value, baseline))
        }
        _ => String::new(),
    };
    let mut sections = vec![
        "# Autoresearch Compaction Summary\n\nThe conversation history was discarded; the persisted autoresearch state below is the source of truth.\nContinue the experiment loop using only what is included here plus the live tools.".to_string(),
    ];

    let current: Vec<&Run> = log.current().collect();
    let mut session = format!(
        "## Session\n\nGoal: {}\nMetric: {} ({}) - {} is better\nRuns so far: {}",
        log.name.as_deref().unwrap_or("-"),
        log.metric_name,
        if unit.is_empty() { "unitless" } else { unit },
        log.direction.label(),
        current.len()
    );
    if !current.is_empty() {
        let counts: Vec<String> = [
            Status::Keep,
            Status::Discard,
            Status::Crash,
            Status::ChecksFailed,
        ]
        .into_iter()
        .filter_map(|status| {
            let count = current.iter().filter(|run| run.status == status).count();
            (count > 0 || status == Status::Keep).then(|| format!("{count} {}", status.label()))
        })
        .collect();
        session.push_str(&format!(" ({})", counts.join(" · ")));
    }
    let kept: Vec<&Run> = current
        .iter()
        .copied()
        .filter(|run| run.status == Status::Keep)
        .collect();
    if let Some(baseline) = kept.first() {
        session.push_str(&format!(
            "\nBaseline (#{}): {}",
            baseline.run,
            format_metric(Some(baseline.metric), unit)
        ));
        let best = kept.iter().copied().reduce(|best, run| {
            if log.direction.is_better(run.metric, best.metric) {
                run
            } else {
                best
            }
        });
        if let Some(best) = best.filter(|best| best.run != baseline.run) {
            session.push_str(&format!(
                "\nBest     (#{}): {}{}",
                best.run,
                format_metric(Some(best.metric), unit),
                delta(best.metric, Some(baseline.metric))
            ));
            if let Some(first) = log.first_comparable_baseline()
                && first.segment != log.segment
                && first.metric != 0.0
            {
                session.push_str(&format!(
                    " ({} from first baseline)",
                    percent(best.metric, first.metric)
                ));
            }
        }
    }
    sections.push(session);

    if kept.len() > 1 {
        let baseline = kept[0].metric;
        let lines: Vec<String> = kept[kept.len().saturating_sub(SUMMARY_MILESTONES)..]
            .iter()
            .map(|run| {
                let finding = run
                    .asi
                    .as_ref()
                    .and_then(|asi| asi.get("finding"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|finding| !finding.is_empty())
                    .map(|finding| format!(" - {}", finding.chars().take(180).collect::<String>()))
                    .unwrap_or_default();
                format!(
                    "- #{} {}{}: {}{finding}",
                    run.run,
                    format_metric(Some(run.metric), unit),
                    delta(run.metric, Some(baseline)),
                    if run.description.is_empty() {
                        "(no description)"
                    } else {
                        &run.description
                    }
                )
            })
            .collect();
        sections.push(format!(
            "## Kept Milestones (current segment)\n\n{}",
            lines.join("\n")
        ));
    }

    let rules = read(PROMPT_PATH);
    if !rules.is_empty() {
        sections.push(format!("## Experiment Rules ({PROMPT_PATH})\n\n{rules}"));
    }
    let ideas = read(IDEAS_PATH);
    if !ideas.is_empty() {
        sections.push(format!("## Ideas Backlog ({IDEAS_PATH})\n\n{ideas}"));
    }

    let recent = &log.runs[log.runs.len().saturating_sub(SUMMARY_RUNS)..];
    if recent.is_empty() {
        sections.push("## Recent Runs\n\nNo runs yet - start with the first hypothesis.".into());
    } else {
        let mut lines = vec![
            format!("## Recent Runs (last {})", recent.len()),
            String::new(),
            "Format: `#run status metric (delta) | desc | timing | hyp: ... | next: ... | rollback: ...`".into(),
            String::new(),
        ];
        for run in recent {
            // Failed runs are never compared with a baseline.
            let baseline = matches!(run.status, Status::Keep | Status::Discard)
                .then(|| {
                    log.runs
                        .iter()
                        .find(|other| other.segment == run.segment && other.status == Status::Keep)
                        .map(|other| other.metric)
                })
                .flatten();
            let mut parts = vec![format!(
                "#{} {:<13} {}{}",
                run.run,
                run.status.label(),
                format_metric(Some(run.metric), ""),
                delta(run.metric, baseline)
            )];
            if !run.description.is_empty() {
                parts.push(format!("desc: {}", run.description));
            }
            if let Some(timing) = &run.timing {
                parts.push(format!(
                    "{}run {} · checks {}",
                    timing.loop_seconds.map_or(String::new(), |seconds| format!(
                        "loop {} · ",
                        format_seconds(seconds)
                    )),
                    format_seconds(timing.run_seconds),
                    format_seconds(timing.checks_seconds)
                ));
            }
            for (key, label) in [
                ("hypothesis", "hyp"),
                ("next_action_hint", "next"),
                ("rollback_reason", "rollback"),
            ] {
                if let Some(value) = run
                    .asi
                    .as_ref()
                    .and_then(|asi| asi.get(key))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    parts.push(format!("{label}: {value}"));
                }
            }
            lines.push(parts.join(" | "));
        }
        lines.push(String::new());
        lines.push(format!(
            "If you need more details, read more lines from {LOG_PATH}."
        ));
        sections.push(lines.join("\n"));
    }

    sections.push("## Next Step\n\nPick the most promising hypothesis (from the ideas backlog or the latest `next:` hints in recent runs)\nand run the next experiment immediately. Do not stop until interrupted.".into());
    sections.join("\n\n")
}

/// Refuse to start autoresearch where a revert could delete someone's work:
/// outside a Git work tree, or with uncommitted changes outside `.auto/`.
pub(crate) fn check_clean_tree(cwd: &Path) -> anyhow::Result<()> {
    let git = |args: &[&str]| {
        kiss_ai::process::command("git")
            .args(args)
            .current_dir(cwd)
            .output()
    };
    let inside = git(&["rev-parse", "--is-inside-work-tree"])
        .map_err(|error| anyhow::anyhow!("could not run git in {}: {error}. Install Git and check that the folder exists, then start autoresearch again.", cwd.display()))?;
    if !inside.status.success() {
        anyhow::bail!(
            "{} is not in a Git repository. Autoresearch commits kept changes and reverts the others with Git. Run `git init` and commit the project, then start autoresearch again.",
            cwd.display()
        );
    }
    let status = git(&["status", "--porcelain", "--", ".", EXCLUDE_AUTO])?;
    let changes = String::from_utf8_lossy(&status.stdout);
    if !changes.trim().is_empty() {
        let files: Vec<&str> = changes.lines().take(5).collect();
        anyhow::bail!(
            "the working tree has uncommitted changes ({}). Autoresearch reverts every discarded experiment with `git checkout` and `git clean`, which would delete them. Commit or stash the changes, or start autoresearch in a clean Git worktree. If a stopped autoresearch job left them, discard them with `git checkout -- . && git clean -fd -e .auto` (use p in /jobs to pause a job without losing its work).",
            files.join(", ")
        );
    }
    Ok(())
}

/// The tools for one autoresearch job session.
pub(crate) fn experiment_tools(
    cwd: PathBuf,
    shell_path: Option<String>,
    shell_prefix: Option<String>,
) -> Vec<DynTool> {
    vec![
        Arc::new(InitExperiment { cwd: cwd.clone() }),
        Arc::new(RunExperiment {
            cwd,
            shell_path,
            shell_prefix,
            iteration_started: Mutex::new(Instant::now()),
        }),
    ]
}

struct InitExperiment {
    cwd: PathBuf,
}

#[async_trait::async_trait]
impl AgentTool for InitExperiment {
    fn name(&self) -> &str {
        "init_experiment"
    }

    fn description(&self) -> String {
        format!(
            "Initialize the experiment session: name, primary metric, unit, and direction. Call it once before the first run_experiment. If {LOG_PATH} already has a config, do not call it again unless the benchmark, metric, or workload changes; a new call starts a new segment with a new baseline."
        )
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Human-readable name for this experiment session."},
                "metric_name": {"type": "string", "description": "Primary metric name as printed in `METRIC <name>=<number>` lines, for example total_ms or bundle_kb. Letters, digits, `_`, and `.` only."},
                "metric_unit": {"type": "string", "description": "Unit of the primary metric, such as ms, s, kb, or an empty string. Default: empty."},
                "direction": {"type": "string", "enum": ["lower", "higher"], "description": "Whether lower or higher is better. Default: lower."},
            },
            "required": ["name", "metric_name"],
            "additionalProperties": false,
        })
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Sequential
    }

    async fn execute(
        &self,
        _id: &str,
        args: Value,
        _cancel: CancellationToken,
        _on_update: Option<ToolUpdateSink>,
    ) -> anyhow::Result<ToolResult> {
        let name = args["name"].as_str().unwrap_or_default().trim();
        let metric_name = args["metric_name"].as_str().unwrap_or_default().trim();
        if !METRIC_NAME.is_match(metric_name) {
            anyhow::bail!(
                "metric_name \"{metric_name}\" is not valid. Use only letters, digits, `_`, and `.`, for example total_ms, so that measure.sh can print `METRIC {}=<number>`.",
                if metric_name.is_empty() {
                    "total_ms"
                } else {
                    metric_name
                }
            );
        }
        let metric_unit = args["metric_unit"].as_str().unwrap_or_default().trim();
        let direction = match args["direction"].as_str() {
            Some("higher") => Direction::Higher,
            _ => Direction::Lower,
        };
        let reinit = !Log::read(&self.cwd).runs.is_empty();
        let line = json!({
            "type": "config",
            "name": name,
            "metricName": metric_name,
            "metricUnit": metric_unit,
            "bestDirection": direction,
        });
        append_line(&self.cwd, &line.to_string())?;
        let limit = max_iterations(&self.cwd)
            .map(|limit| format!("\nMax iterations: {limit} (from {CONFIG_PATH})"))
            .unwrap_or_default();
        Ok(ToolResult::text(format!(
            "Experiment initialized: \"{name}\"{}\nMetric: {metric_name} ({}, {} is better){limit}\nConfig written to {LOG_PATH}. Now run the baseline with run_experiment.",
            if reinit {
                " (re-initialized: earlier runs are kept, and the next successful run is a new baseline)"
            } else {
                ""
            },
            if metric_unit.is_empty() {
                "unitless"
            } else {
                metric_unit
            },
            direction.label(),
        )))
    }
}

struct RunExperiment {
    cwd: PathBuf,
    shell_path: Option<String>,
    shell_prefix: Option<String>,
    /// Start of the current iteration: job start, then the last logged run.
    iteration_started: Mutex<Instant>,
}

#[async_trait::async_trait]
impl AgentTool for RunExperiment {
    fn name(&self) -> &str {
        "run_experiment"
    }

    fn description(&self) -> String {
        format!(
            "Run one experiment. Use it for every attempt instead of bash. It runs {MEASURE_PATH} (or `command`), then {CHECKS_PATH} when that file exists, reads `METRIC <name>=<number>` lines, and decides: keep when the primary metric beats the best kept run (the first success is the baseline), discard when it does not, crash when the benchmark fails, checks_failed when the checks fail. It commits a kept change, reverts every other change outside {AUTO_DIR}/, logs the run to {LOG_PATH}, and commits {AUTO_DIR}/. If the benchmark passes without the primary METRIC line, it reports a format error and changes nothing. Output is cut to the last {MODEL_TAIL_LINES} lines."
        )
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Short description of what this experiment tries. Used as the commit message and the log entry."},
                "hypothesis": {"type": "string", "description": "Why you expect this change to improve the primary metric, written before you see the result."},
                "command": {"type": "string", "description": format!("Shell command to run. Default: ./{MEASURE_PATH}. When that file exists, the command must run it.")},
                "timeout_seconds": {"type": "number", "description": "Kill the benchmark after this many seconds. Default: 600."},
                "checks_timeout_seconds": {"type": "number", "description": format!("Kill {CHECKS_PATH} after this many seconds. Default: 300.")},
                "keep_on_tie": {"type": "boolean", "description": "Keep the change when the primary metric equals the best, for a simplification."},
                "revisits_run": {"type": "integer", "minimum": 1, "description": "Number of an earlier discarded run that this retries because an assumption changed."},
                "prev_learning": {"type": "string", "description": "The takeaway from the previous run. It is added to that run's log entry."},
                "asi": {"type": "object", "description": "Other notes as key/value pairs, saved with this run in the log. Record what you learned, because a discarded change is reverted."},
            },
            "required": ["description"],
        })
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Sequential
    }

    async fn execute(
        &self,
        _id: &str,
        args: Value,
        cancel: CancellationToken,
        _on_update: Option<ToolUpdateSink>,
    ) -> anyhow::Result<ToolResult> {
        let cwd = &self.cwd;
        let log = Log::read(cwd);
        if !log.configured {
            anyhow::bail!(
                "No experiment is initialized: {LOG_PATH} has no config line. Call init_experiment with the name, metric_name, unit, and direction first, then call run_experiment again."
            );
        }
        let limit = max_iterations(cwd);
        if let Some(limit) = limit
            && log.segment_runs() as u64 >= limit
        {
            return Ok(ToolResult::text(format!(
                "Maximum experiments reached ({limit}, from {CONFIG_PATH}). The experiment loop is done. Stop now. To continue, raise maxIterations or call init_experiment to start a new segment."
            )));
        }

        let has_measure = cwd.join(MEASURE_PATH).is_file();
        let command = match args["command"].as_str().map(str::trim) {
            Some(command) if !command.is_empty() => command.to_string(),
            _ if has_measure => format!("./{MEASURE_PATH}"),
            _ => anyhow::bail!(
                "No command was given and {MEASURE_PATH} does not exist. Write {MEASURE_PATH} so that it prints `METRIC {}=<number>`, or pass `command`.",
                log.metric_name
            ),
        };
        if has_measure && !runs_measure_script(&command) {
            anyhow::bail!(
                "{MEASURE_PATH} exists, so run_experiment must run it, but the command was `{command}`. Omit `command`, or pass `./{MEASURE_PATH}`."
            );
        }
        let description = args["description"]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(&command)
            .to_string();
        let seconds = |key: &str, default: f64| {
            args[key]
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
                .unwrap_or(default)
        };

        let prev_learning = args["prev_learning"].as_str().map(str::trim).unwrap_or("");
        if !prev_learning.is_empty()
            && let Some(previous) = log.runs.last()
        {
            add_learning(cwd, previous.run, prev_learning)?;
        }

        let run_started_ms = unix_ms();
        let benchmark = self
            .run_command(
                &command,
                seconds("timeout_seconds", DEFAULT_TIMEOUT_SECONDS),
                &cancel,
            )
            .await?;
        let run_ended_ms = unix_ms();
        let benchmark_passed = benchmark.exit_code == Some(0) && !benchmark.timed_out;
        let mut spans = vec![Span {
            name: "run_experiment".into(),
            started_at: run_started_ms,
            ended_at: run_ended_ms,
            source: "automatic".into(),
        }];

        let mut checks = None;
        if benchmark_passed && cwd.join(CHECKS_PATH).is_file() {
            let started = unix_ms();
            let outcome = self
                .run_command(
                    &format!("bash {CHECKS_PATH}"),
                    seconds("checks_timeout_seconds", DEFAULT_CHECKS_TIMEOUT_SECONDS),
                    &cancel,
                )
                .await?;
            spans.push(Span {
                name: "checks".into(),
                started_at: started,
                ended_at: unix_ms(),
                source: "automatic".into(),
            });
            checks = Some(outcome);
        }
        let checks_passed = checks
            .as_ref()
            .map(|checks| checks.exit_code == Some(0) && !checks.timed_out);

        let metrics = parse_metrics(&benchmark.output);
        let primary = metrics
            .iter()
            .find(|(name, _)| *name == log.metric_name)
            .map(|(_, value)| *value);
        let tail = truncate_tail(&benchmark.output, MODEL_TAIL_LINES, MODEL_TAIL_BYTES).content;
        let prev_best = log.best();
        let Some((status, metric)) = decide(
            benchmark_passed,
            checks_passed,
            primary,
            prev_best,
            log.direction,
            args["keep_on_tie"].as_bool() == Some(true),
        ) else {
            let found: Vec<&str> = metrics.iter().map(|(name, _)| name.as_str()).collect();
            anyhow::bail!(
                "Incompatible benchmark output: the command exited 0 in {} but did not print `METRIC {}=<number>`.{}\nNothing was logged, committed, or reverted. Fix the METRIC output of the benchmark and call run_experiment again.\n\n{tail}",
                format_seconds(benchmark.seconds),
                log.metric_name,
                if found.is_empty() {
                    String::new()
                } else {
                    format!(" It printed METRIC keys: {}.", found.join(", "))
                }
            );
        };

        let mut asi = match &args["asi"] {
            Value::Object(asi) => asi.clone(),
            _ => Map::new(),
        };
        if let Some(hypothesis) = args["hypothesis"].as_str().map(str::trim)
            && !hypothesis.is_empty()
        {
            asi.entry("hypothesis").or_insert(json!(hypothesis));
        }
        if let Some(run) = args["revisits_run"].as_u64().filter(|run| *run > 0) {
            asi.insert("revisits_run".into(), json!(run));
        }
        let rollback_reason = match status {
            Status::Crash if benchmark.timed_out => Some(format!(
                "benchmark timeout ({})",
                format_seconds(benchmark.seconds)
            )),
            Status::Crash => Some(format!(
                "benchmark failed (exit {})",
                benchmark
                    .exit_code
                    .map_or("unknown".into(), |code| code.to_string())
            )),
            Status::ChecksFailed if checks.as_ref().is_some_and(|checks| checks.timed_out) => {
                Some("checks timeout".into())
            }
            Status::ChecksFailed => Some(format!("{CHECKS_PATH} failed")),
            _ => None,
        };
        if let Some(reason) = rollback_reason {
            asi.entry("rollback_reason").or_insert(json!(reason));
        }

        let secondary: Map<String, Value> = if status == Status::Crash {
            Map::new()
        } else {
            metrics
                .iter()
                .filter(|(name, _)| *name != log.metric_name)
                .map(|(name, value)| (name.clone(), json!(value)))
                .collect()
        };
        let loop_seconds = {
            let mut started = self.iteration_started.lock().unwrap();
            let seconds = started.elapsed().as_secs_f64();
            *started = Instant::now();
            seconds
        };
        let mut run = Run {
            run: log.runs.len() as u64 + 1,
            commit: git_head(cwd).await,
            metric,
            metrics: secondary,
            status,
            description: description.clone(),
            timestamp: unix_ms(),
            segment: log.segment,
            confidence: None,
            asi: (!asi.is_empty()).then_some(asi),
            timing: Some(Timing {
                loop_seconds: Some(loop_seconds),
                run_seconds: benchmark.seconds,
                checks_seconds: checks.as_ref().map_or(0.0, |checks| checks.seconds),
                spans,
            }),
            metric_name: Some(log.metric_name.clone()),
            metric_unit: Some(log.metric_unit.clone()),
            direction: Some(log.direction),
        };
        let mut after = log;
        after.runs.push(run.clone());
        run.confidence = confidence(&after);
        let confidence = run.confidence;

        let mut git_summary = Vec::new();
        if status == Status::Keep {
            let mut result = Map::new();
            result.insert("status".into(), json!(status));
            result.insert(after.metric_name.clone(), json!(metric));
            result.extend(run.metrics.clone());
            let message = format!("{description}\n\nResult: {}", Value::Object(result));
            match commit_code(cwd, &message).await {
                Ok(true) => {
                    run.commit = git_head(cwd).await;
                    git_summary.push(format!("Git: committed {}", run.commit));
                }
                Ok(false) => git_summary.push("Git: nothing to commit (code tree clean)".into()),
                Err(error) => git_summary.push(format!("Git commit failed: {error:#}")),
            }
        }
        if let Err(error) = append_line(cwd, &serde_json::to_string(&run)?) {
            git_summary.push(format!("Could not write {LOG_PATH}: {error:#}"));
        }
        if status != Status::Keep {
            match revert_code(cwd).await {
                Ok(()) => git_summary.push(format!(
                    "Git: reverted code changes ({}); {AUTO_DIR}/ kept",
                    status.label()
                )),
                Err(error) => git_summary.push(format!("Git revert failed: {error:#}")),
            }
        }
        match commit_session(
            cwd,
            &format!(
                "chore(autoresearch): #{} {} - {description}",
                run.run,
                status.label()
            ),
        )
        .await
        {
            Ok(true) => git_summary.push(format!("Git ({AUTO_DIR}): committed learnings")),
            Ok(false) => {}
            Err(error) => git_summary.push(format!("Git ({AUTO_DIR}) commit failed: {error:#}")),
        }

        let unit = &after.metric_unit;
        let mut text = format!(
            "{} #{}: {description}\n",
            match status {
                Status::Keep => "KEEP",
                Status::Discard => "DISCARD",
                Status::Crash => "CRASH",
                Status::ChecksFailed => "CHECKS FAILED",
            },
            run.run
        );
        if benchmark.timed_out {
            text.push_str(&format!(
                "Timeout after {}\n",
                format_seconds(benchmark.seconds)
            ));
        } else if !benchmark_passed {
            text.push_str(&format!(
                "Benchmark failed (exit code {}) in {}\n",
                benchmark
                    .exit_code
                    .map_or("unknown".into(), |code| code.to_string()),
                format_seconds(benchmark.seconds)
            ));
        } else if let Some(checks) = checks.as_ref().filter(|_| checks_passed == Some(false)) {
            text.push_str(&format!(
                "{CHECKS_PATH} {} after {}:\n{}\n",
                if checks.timed_out {
                    "timed out"
                } else {
                    "failed"
                },
                format_seconds(checks.seconds),
                truncate_tail(&checks.output, CHECKS_TAIL_LINES, usize::MAX).content
            ));
        }
        if let Some(baseline) = after.baseline() {
            text.push_str(&format!(
                "Baseline {}: {}",
                after.metric_name,
                format_metric(Some(baseline), unit)
            ));
            if after.segment_runs() > 1 && matches!(status, Status::Keep | Status::Discard) {
                let mut deltas = Vec::new();
                if let Some(best) = prev_best.filter(|best| *best != 0.0 && *best != metric) {
                    deltas.push(format!("{} vs best", percent(metric, best)));
                }
                if baseline != 0.0 && baseline != metric {
                    deltas.push(format!("{} vs baseline", percent(metric, baseline)));
                }
                text.push_str(&format!(" | this: {}", format_metric(Some(metric), unit)));
                if !deltas.is_empty() {
                    text.push_str(&format!(" ({})", deltas.join(", ")));
                }
            } else if status == Status::Keep {
                text.push_str(" (new baseline)");
            }
            text.push('\n');
        }
        if status == Status::Keep
            && let Some(first) = after.first_comparable_baseline()
            && first.segment != after.segment
            && first.metric != 0.0
        {
            text.push_str(&format!(
                "Overall: {} from first baseline\n",
                percent(metric, first.metric)
            ));
        }
        text.push_str(&format!(
            "Timing: run {} · checks {} · loop {}\n",
            format_seconds(benchmark.seconds),
            format_seconds(checks.as_ref().map_or(0.0, |checks| checks.seconds)),
            format_seconds(loop_seconds)
        ));
        if !run.metrics.is_empty() {
            let parts: Vec<String> = run
                .metrics
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect();
            text.push_str(&format!("Secondary: {}\n", parts.join("  ")));
        }
        if status == Status::Keep
            && let Some(confidence) = confidence
        {
            let verdict = if confidence >= 2.0 {
                "the gain over the previous best is likely real"
            } else if confidence >= 1.0 {
                "the gain over the previous best is marginal"
            } else {
                "the gain over the previous best is within noise. Consider a verification rerun"
            };
            text.push_str(&format!(
                "Marginal confidence: {confidence:.1}x noise floor; {verdict}.\n"
            ));
        }
        let count = after.segment_runs();
        text.push_str(&format!(
            "({count} experiments{})",
            limit.map_or(String::new(), |limit| format!(" / {limit} max"))
        ));
        for line in git_summary {
            text.push_str(&format!("\n{line}"));
        }
        if limit.is_some_and(|limit| count as u64 >= limit) {
            text.push_str(&format!(
                "\n\nMaximum experiments reached ({}). Stop the experiment loop now.",
                limit.unwrap_or_default()
            ));
        } else {
            text.push_str("\n\nBefore you choose the next experiment, consider whether this result invalidates the rollback reason of an earlier discard. If it does, name what changed and weigh a targeted retry (pass revisits_run) against other candidates. Do not revive a discarded idea without a changed assumption.");
        }
        if !tail.is_empty() {
            text.push_str(&format!("\n\n{tail}"));
        }
        Ok(ToolResult {
            content: vec![kiss_ai::ContentBlock::text(text)],
            details: json!({"status": status, "metric": metric, "run": run.run}),
            ..Default::default()
        })
    }
}

struct CommandOutcome {
    exit_code: Option<i32>,
    timed_out: bool,
    seconds: f64,
    /// The last `CAPTURE_BYTES` of stdout and stderr together.
    output: String,
}

impl RunExperiment {
    async fn run_command(
        &self,
        source: &str,
        timeout_seconds: f64,
        cancel: &CancellationToken,
    ) -> anyhow::Result<CommandOutcome> {
        let mut child = shell::spawn(
            self.shell_path.as_deref(),
            source,
            self.shell_prefix.as_deref(),
            &self.cwd,
        )?;
        let group = child.id();
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let (mut stdout_buf, mut stderr_buf) = ([0u8; 8192], [0u8; 8192]);
        let (mut stdout_open, mut stderr_open) = (true, true);
        let mut output = Vec::new();
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(timeout_seconds);
        let mut timed_out = false;
        while stdout_open || stderr_open {
            let read = tokio::select! {
                read = stdout.read(&mut stdout_buf), if stdout_open => match read {
                    Ok(0) | Err(_) => { stdout_open = false; None }
                    Ok(n) => Some(&stdout_buf[..n]),
                },
                read = stderr.read(&mut stderr_buf), if stderr_open => match read {
                    Ok(0) | Err(_) => { stderr_open = false; None }
                    Ok(n) => Some(&stderr_buf[..n]),
                },
                _ = cancel.cancelled() => {
                    shell::kill_group(&mut child, group);
                    anyhow::bail!("run_experiment was aborted. Nothing was logged, committed, or reverted.");
                }
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    shell::kill_group(&mut child, group);
                    break;
                }
            };
            if let Some(bytes) = read {
                output.extend_from_slice(bytes);
                if output.len() > 2 * CAPTURE_BYTES {
                    output.drain(..output.len() - CAPTURE_BYTES);
                }
            }
        }
        let exit_code = child.wait().await.ok().and_then(|status| status.code());
        if output.len() > CAPTURE_BYTES {
            output.drain(..output.len() - CAPTURE_BYTES);
        }
        Ok(CommandOutcome {
            exit_code,
            timed_out,
            seconds: started.elapsed().as_secs_f64(),
            output: String::from_utf8_lossy(&output).into_owned(),
        })
    }
}

/// `METRIC name=value` lines in first-seen order. A later value for the
/// same name replaces the earlier one. Values that are not finite are ignored.
fn parse_metrics(output: &str) -> Vec<(String, f64)> {
    let mut metrics: Vec<(String, f64)> = Vec::new();
    for capture in METRIC_LINE.captures_iter(output) {
        let Some(value) = capture[2]
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
        else {
            continue;
        };
        match metrics.iter_mut().find(|(name, _)| *name == capture[1]) {
            Some(entry) => entry.1 = value,
            None => metrics.push((capture[1].to_string(), value)),
        }
    }
    metrics
}

/// The fixed keep or discard rule. `None` means the benchmark passed without
/// the primary metric: a format error that is neither logged nor reverted.
fn decide(
    benchmark_passed: bool,
    checks_passed: Option<bool>,
    primary: Option<f64>,
    best: Option<f64>,
    direction: Direction,
    keep_on_tie: bool,
) -> Option<(Status, f64)> {
    if !benchmark_passed {
        return Some((Status::Crash, 0.0));
    }
    if checks_passed == Some(false) {
        return Some((Status::ChecksFailed, primary.unwrap_or(0.0)));
    }
    let metric = primary?;
    let keep = match best {
        None => true,
        Some(best) => direction.is_better(metric, best) || (keep_on_tie && metric == best),
    };
    Some((if keep { Status::Keep } else { Status::Discard }, metric))
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    }
}

/// Marginal confidence: the gain of the best kept run over the previous
/// best kept run (or the baseline), divided by a local noise floor, the
/// smaller of the median absolute deviation and the median step between
/// consecutive measurements. `None` with fewer than three measurements.
fn confidence(log: &Log) -> Option<f64> {
    let measured: Vec<&Run> = log
        .current()
        .filter(|run| matches!(run.status, Status::Keep | Status::Discard) && run.metric > 0.0)
        .collect();
    if measured.len() < 3 {
        return None;
    }
    let values: Vec<f64> = measured.iter().map(|run| run.metric).collect();
    let center = median(&mut values.clone());
    let mad = median(
        &mut values
            .iter()
            .map(|value| (value - center).abs())
            .collect::<Vec<_>>(),
    );
    let step = median(
        &mut values
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .filter(|delta| *delta > 0.0)
            .collect::<Vec<_>>(),
    );
    let noise = if mad > 0.0 && step > 0.0 {
        mad.min(step)
    } else {
        mad.max(step)
    };
    if noise == 0.0 {
        return None;
    }
    let baseline = log.baseline()?;
    let (mut best, mut previous) = (None::<f64>, None::<f64>);
    for run in measured.iter().filter(|run| run.status == Status::Keep) {
        match best {
            None => best = Some(run.metric),
            Some(current) if log.direction.is_better(run.metric, current) => {
                previous = best;
                best = Some(run.metric);
            }
            _ => {}
        }
    }
    let best = best.filter(|best| *best != baseline)?;
    Some((best - previous.unwrap_or(baseline)).abs() / noise)
}

/// The command must run `.auto/measure.sh` first, after optional variable
/// assignments and `env`, `time`, `nice`, or `nohup` wrappers. This rejects
/// `other; .auto/measure.sh`.
fn runs_measure_script(command: &str) -> bool {
    static ASSIGNMENTS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:\w+=\S*\s+)+").unwrap());
    static WRAPPER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^(?:env|time|nice|nohup)(?:\s+-\S+(?:\s+\d+)?)*\s+").unwrap()
    });
    static SCRIPT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^(?:(?:bash|sh|source)\s+(?:-\w+\s+)*)?(?:/|\.{1,2}/|[\w.-]+/)*\.auto/measure\.sh(?:\s|$)",
        )
        .unwrap()
    });
    let mut command = ASSIGNMENTS.replace(command.trim(), "").into_owned();
    loop {
        let stripped = WRAPPER.replace(&command, "").into_owned();
        if stripped == command {
            break;
        }
        command = stripped;
    }
    SCRIPT.is_match(&command)
}

fn append_line(cwd: &Path, line: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let path = cwd.join(LOG_PATH);
    std::fs::create_dir_all(cwd.join(AUTO_DIR))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| anyhow::anyhow!("could not open {}: {error}", path.display()))?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Add `learning` to the ASI of logged run `run`, keeping every other field.
fn add_learning(cwd: &Path, run: u64, learning: &str) -> anyhow::Result<()> {
    let path = cwd.join(LOG_PATH);
    let text = std::fs::read_to_string(&path)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let Some((index, mut entry)) = lines.iter().enumerate().rev().find_map(|(index, line)| {
        serde_json::from_str::<Value>(line)
            .ok()
            .filter(|entry| entry["run"].as_u64() == Some(run))
            .map(|entry| (index, entry))
    }) else {
        return Ok(());
    };
    if !entry["asi"].is_object() {
        entry["asi"] = json!({});
    }
    entry["asi"]["learning"] = json!(learning);
    lines[index] = entry.to_string();
    std::fs::write(&path, lines.join("\n") + "\n")?;
    Ok(())
}

async fn git(cwd: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    let output = tokio::process::Command::from(kiss_ai::process::command("git"))
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|error| anyhow::anyhow!("could not run git: {error}"))?;
    Ok(output)
}

async fn git_ok(cwd: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = git(cwd, args).await?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        anyhow::bail!(
            "git {} exited with {}: {}",
            args.join(" "),
            output.status,
            text.trim().chars().take(300).collect::<String>()
        );
    }
    Ok(text)
}

async fn git_head(cwd: &Path) -> String {
    git_ok(cwd, &["rev-parse", "--short=7", "HEAD"])
        .await
        .map(|sha| sha.trim().to_string())
        .unwrap_or_default()
}

/// Commit every code change outside `.auto/`. Return false when there is none.
async fn commit_code(cwd: &Path, message: &str) -> anyhow::Result<bool> {
    git_ok(cwd, &["add", "-A", "--", ".", EXCLUDE_AUTO]).await?;
    if git(cwd, &["diff", "--cached", "--quiet"])
        .await?
        .status
        .success()
    {
        return Ok(false);
    }
    git_ok(cwd, &["commit", "-q", "-m", message]).await?;
    Ok(true)
}

/// Remove every tracked and untracked code change outside `.auto/`.
/// Ignored files, such as build output, stay.
async fn revert_code(cwd: &Path) -> anyhow::Result<()> {
    // Unstage first, so `checkout` restores staged changes too. It fails
    // harmlessly in a repository without commits.
    let _ = git(cwd, &["reset", "-q", "HEAD", "--", ".", EXCLUDE_AUTO]).await;
    git_ok(cwd, &["checkout", "--", ".", EXCLUDE_AUTO]).await?;
    git_ok(cwd, &["clean", "-fdq", "-e", AUTO_DIR, "--", "."]).await?;
    Ok(())
}

/// Commit `.auto/` when it changed. Return true when a commit was made.
async fn commit_session(cwd: &Path, message: &str) -> anyhow::Result<bool> {
    if !cwd.join(AUTO_DIR).is_dir() {
        return Ok(false);
    }
    git_ok(cwd, &["add", "-A", "--", AUTO_DIR]).await?;
    if git(cwd, &["diff", "--cached", "--quiet", "--", AUTO_DIR])
        .await?
        .status
        .success()
    {
        return Ok(false);
    }
    git_ok(cwd, &["commit", "-q", "-m", message, "--", AUTO_DIR]).await?;
    Ok(true)
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn format_metric(value: Option<f64>, unit: &str) -> String {
    match value {
        None => "-".into(),
        Some(value) if value.fract() == 0.0 => format!("{value}{unit}"),
        Some(value) => format!("{value:.2}{unit}"),
    }
}

fn format_seconds(seconds: f64) -> String {
    let total = seconds.round() as u64;
    match total {
        0..60 => format!("{total}s"),
        60..3600 => format!("{}m {}s", total / 60, total % 60),
        _ => format!("{}h {}m {}s", total / 3600, total / 60 % 60, total % 60),
    }
}

fn percent(value: f64, reference: f64) -> String {
    format!("{:+.1}%", (value - reference) / reference.abs() * 100.0)
}

/// A Git repository whose `.auto/measure.sh` prints `METRIC t=<value.txt>`.
#[cfg(test)]
pub(crate) fn test_repo() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert!(status.status.success(), "{args:?}: {status:?}");
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "test"]);
    run(&["config", "commit.gpgsign", "false"]);
    std::fs::write(directory.path().join("value.txt"), "10\n").unwrap();
    std::fs::create_dir_all(directory.path().join(AUTO_DIR)).unwrap();
    // The benchmark prints the number in value.txt.
    std::fs::write(
        directory.path().join(MEASURE_PATH),
        "#!/bin/sh\nset -eu\necho \"METRIC t=$(cat value.txt)\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            directory.path().join(MEASURE_PATH),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "start"]);
    directory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_lines_keep_first_order_and_last_value() {
        let metrics = parse_metrics(
            "noise\nMETRIC total_ms=12.5\nMETRIC heap_kb=3\nMETRIC total_ms=11\nMETRIC bad=inf\nMETRIC  x=nan\n",
        );
        assert_eq!(
            metrics,
            vec![("total_ms".to_string(), 11.0), ("heap_kb".to_string(), 3.0)]
        );
    }

    #[test]
    fn the_rule_keeps_only_strict_improvements_and_never_baselines_a_failure() {
        let lower = Direction::Lower;
        assert_eq!(
            decide(true, None, Some(10.0), None, lower, false),
            Some((Status::Keep, 10.0))
        );
        assert_eq!(
            decide(true, None, Some(9.0), Some(10.0), lower, false),
            Some((Status::Keep, 9.0))
        );
        assert_eq!(
            decide(true, None, Some(10.0), Some(10.0), lower, false),
            Some((Status::Discard, 10.0))
        );
        assert_eq!(
            decide(true, None, Some(10.0), Some(10.0), lower, true),
            Some((Status::Keep, 10.0))
        );
        assert_eq!(
            decide(true, None, Some(11.0), Some(10.0), Direction::Higher, false),
            Some((Status::Keep, 11.0))
        );
        assert_eq!(
            decide(false, None, Some(1.0), None, lower, false),
            Some((Status::Crash, 0.0))
        );
        assert_eq!(
            decide(true, Some(false), Some(1.0), None, lower, false),
            Some((Status::ChecksFailed, 1.0))
        );
        assert_eq!(decide(true, Some(true), None, None, lower, false), None);
    }

    #[test]
    fn the_log_rebuilds_segments_baseline_best_and_streak() {
        let log = Log::parse(concat!(
            "{\"type\":\"config\",\"name\":\"a\",\"metricName\":\"t\",\"metricUnit\":\"ms\",\"bestDirection\":\"lower\"}\n",
            "{\"run\":1,\"metric\":0,\"status\":\"crash\"}\n",
            "{\"run\":2,\"metric\":20,\"status\":\"keep\"}\n",
            "not json\n",
            "{\"type\":\"hook\",\"event\":\"after\"}\n",
            "{\"run\":3,\"metric\":15,\"status\":\"keep\"}\n",
            "{\"type\":\"config\",\"name\":\"b\",\"metricName\":\"t\",\"metricUnit\":\"ms\",\"bestDirection\":\"lower\"}\n",
            "{\"run\":4,\"metric\":30,\"status\":\"keep\"}\n",
            "{\"run\":5,\"metric\":31,\"status\":\"discard\"}\n",
            "{\"run\":6,\"metric\":0,\"status\":\"crash\"}\n",
        ));
        assert_eq!(log.segment, 1);
        assert_eq!(log.runs.len(), 6);
        assert_eq!(log.segment_runs(), 3);
        assert_eq!(log.baseline(), Some(30.0));
        assert_eq!(log.best(), Some(30.0));
        assert_eq!(log.failure_streak(), 2);
        assert_eq!(log.name.as_deref(), Some("b"));
    }

    #[test]
    fn confidence_compares_the_latest_gain_with_the_noise_floor() {
        let mut text = String::from(
            "{\"type\":\"config\",\"metricName\":\"t\",\"bestDirection\":\"lower\"}\n",
        );
        for (run, (metric, status)) in [
            (100.0, "keep"),
            (101.0, "discard"),
            (99.0, "discard"),
            (90.0, "keep"),
        ]
        .into_iter()
        .enumerate()
        {
            text.push_str(&format!(
                "{{\"run\":{},\"metric\":{metric},\"status\":\"{status}\"}}\n",
                run + 1
            ));
        }
        let log = Log::parse(&text);
        // Values 100, 101, 99, 90: MAD 1, median step 2; gain 10.
        assert_eq!(confidence(&log), Some(10.0));
    }

    #[test]
    fn the_compaction_summary_is_built_from_the_saved_files() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        std::fs::create_dir_all(cwd.join(AUTO_DIR)).unwrap();
        std::fs::write(
            cwd.join(PROMPT_PATH),
            "# Autoresearch: speed\n\nObjective: fast\n",
        )
        .unwrap();
        std::fs::write(cwd.join(IDEAS_PATH), "- try a cache\n").unwrap();
        let mut log = String::from(
            "{\"type\":\"config\",\"name\":\"speed\",\"metricName\":\"t\",\"metricUnit\":\"ms\",\"bestDirection\":\"lower\"}\n",
        );
        for run in 1..=58 {
            log.push_str(&format!(
                "{{\"run\":{run},\"metric\":100,\"status\":\"discard\",\"description\":\"idea {run}\"}}\n"
            ));
        }
        log.push_str("{\"run\":59,\"metric\":0,\"status\":\"crash\",\"description\":\"broke\",\"asi\":{\"rollback_reason\":\"benchmark failed (exit 1)\"}}\n");
        log.push_str("{\"type\":\"config\",\"name\":\"speed\",\"metricName\":\"t\",\"metricUnit\":\"ms\",\"bestDirection\":\"lower\"}\n");
        log.push_str("{\"run\":60,\"metric\":100,\"status\":\"keep\",\"description\":\"baseline\",\"metricName\":\"t\",\"metricUnit\":\"ms\",\"direction\":\"lower\"}\n");
        log.push_str("{\"run\":61,\"metric\":80,\"status\":\"keep\",\"description\":\"cache\",\"asi\":{\"hypothesis\":\"less work\",\"finding\":\"parsing dominates\"},\"timing\":{\"loopSeconds\":90,\"runSeconds\":12,\"checksSeconds\":3,\"spans\":[]}}\n");
        std::fs::write(cwd.join(LOG_PATH), log).unwrap();

        let summary = compaction_summary(cwd);
        for expected in [
            "# Autoresearch Compaction Summary",
            "Goal: speed",
            "Metric: t (ms) - lower is better",
            "Runs so far: 2 (2 keep)",
            "Baseline (#60): 100ms",
            "Best     (#61): 80ms (-20.0%)",
            "## Kept Milestones (current segment)",
            "- #61 80ms (-20.0%): cache - parsing dominates",
            "## Experiment Rules (.auto/prompt.md)\n\n# Autoresearch: speed",
            "## Ideas Backlog (.auto/ideas.md)\n\n- try a cache",
            "## Recent Runs (last 50)",
            "#12 discard",
            "rollback: benchmark failed (exit 1)",
            "loop 1m 30s · run 12s · checks 3s | hyp: less work",
            "## Next Step",
        ] {
            assert!(
                summary.contains(expected),
                "missing {expected:?} in\n{summary}"
            );
        }
        assert!(!summary.contains("#11 discard"), "{summary}");
        // A crash is never compared with a baseline.
        assert!(
            summary.contains("#59 crash         0 | desc: broke"),
            "{summary}"
        );
    }

    #[test]
    fn compaction_between_turns_defaults_to_70_percent() {
        let directory = tempfile::tempdir().unwrap();
        let cwd = directory.path();
        assert_eq!(compact_at_percent(cwd), Some(70.0));
        std::fs::create_dir_all(cwd.join(AUTO_DIR)).unwrap();
        for (config, expected) in [
            ("{\"compactAtPercent\": false}", None),
            ("{\"compactAtPercent\": 0}", None),
            ("{\"compactAtPercent\": 50}", Some(50.0)),
            ("{\"compactAtPercent\": 150}", Some(100.0)),
            ("{\"maxIterations\": 5}", Some(70.0)),
        ] {
            std::fs::write(cwd.join(CONFIG_PATH), config).unwrap();
            assert_eq!(compact_at_percent(cwd), expected, "{config}");
        }
    }

    #[test]
    fn only_the_measure_script_may_run_when_it_exists() {
        for command in [
            "./.auto/measure.sh",
            ".auto/measure.sh --quick",
            "bash -x .auto/measure.sh",
            "FOO=1 nice -n 10 time ./.auto/measure.sh",
            "/repo/.auto/measure.sh",
        ] {
            assert!(runs_measure_script(command), "{command}");
        }
        for command in [
            "echo METRIC t=1; ./.auto/measure.sh",
            "python bench.py",
            "./.auto/measure.shx",
        ] {
            assert!(!runs_measure_script(command), "{command}");
        }
    }

    #[cfg(unix)]
    fn git_out(cwd: &Path, args: &[&str]) -> String {
        String::from_utf8(
            std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
    }

    #[cfg(unix)]
    async fn call(tool: &DynTool, args: Value) -> anyhow::Result<String> {
        tool.execute("id", args, CancellationToken::new(), None)
            .await
            .map(|result| result.output_text())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_experiment_commits_keeps_reverts_the_rest_and_logs_every_run() {
        let directory = test_repo();
        let cwd = directory.path();
        assert!(check_clean_tree(cwd).is_ok());
        let tools = experiment_tools(cwd.to_path_buf(), None, None);
        let (init, run) = (&tools[0], &tools[1]);

        let error = call(run, json!({"description": "too early"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("init_experiment"));
        call(
            init,
            json!({"name": "speed", "metric_name": "t", "metric_unit": "ms"}),
        )
        .await
        .unwrap();

        let baseline = call(run, json!({"description": "baseline"})).await.unwrap();
        assert!(baseline.starts_with("KEEP #1"), "{baseline}");

        // An improvement and a new untracked file are committed.
        std::fs::write(cwd.join("value.txt"), "8\n").unwrap();
        std::fs::write(cwd.join("new.txt"), "x").unwrap();
        let keep = call(run, json!({"description": "faster", "hypothesis": "less"}))
            .await
            .unwrap();
        assert!(keep.starts_with("KEEP #2"), "{keep}");
        assert!(git_out(cwd, &["status", "--porcelain"]).is_empty());
        assert!(git_out(cwd, &["log", "--format=%s"]).contains("faster"));

        // A regression is reverted, including an untracked file, and the
        // learning reaches the previous run.
        std::fs::write(cwd.join("value.txt"), "9\n").unwrap();
        std::fs::write(cwd.join("junk.txt"), "x").unwrap();
        let discard = call(
            run,
            json!({"description": "slower", "prev_learning": "fewer is faster"}),
        )
        .await
        .unwrap();
        assert!(discard.starts_with("DISCARD #3"), "{discard}");
        assert_eq!(
            std::fs::read_to_string(cwd.join("value.txt")).unwrap(),
            "8\n"
        );
        assert!(!cwd.join("junk.txt").exists());
        assert!(git_out(cwd, &["status", "--porcelain"]).is_empty());

        // A passing benchmark without the primary metric changes nothing.
        std::fs::write(cwd.join(MEASURE_PATH), "#!/bin/sh\necho METRIC other=1\n").unwrap();
        let error = call(run, json!({"description": "format"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Incompatible"), "{error}");
        assert!(!git_out(cwd, &["status", "--porcelain"]).is_empty());

        // A crash is logged and reverted and does not move the baseline.
        std::fs::write(cwd.join(MEASURE_PATH), "#!/bin/sh\nexit 3\n").unwrap();
        let crash = call(run, json!({"description": "broken"})).await.unwrap();
        assert!(crash.starts_with("CRASH #4"), "{crash}");

        let log = Log::read(cwd);
        assert_eq!(log.runs.len(), 4);
        assert_eq!(log.baseline(), Some(10.0));
        assert_eq!(log.best(), Some(8.0));
        assert_eq!(
            log.runs[1].asi.as_ref().unwrap()["learning"],
            json!("fewer is faster")
        );
        assert_eq!(
            log.runs[3].asi.as_ref().unwrap()["rollback_reason"],
            json!("benchmark failed (exit 3)")
        );
        assert!(git_out(cwd, &["status", "--porcelain"]).is_empty());
        assert!(git_out(cwd, &["log", "--format=%s"]).contains("chore(autoresearch): #4 crash"));

        std::fs::write(cwd.join(CONFIG_PATH), "{\"maxIterations\": 4}").unwrap();
        let stop = call(run, json!({"description": "more"})).await.unwrap();
        assert!(stop.starts_with("Maximum experiments reached (4"), "{stop}");
        assert!(matches!(halt(cwd), Some(Halt::LimitReached(4))));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn checks_failure_blocks_a_keep() {
        let directory = test_repo();
        let cwd = directory.path();
        let tools = experiment_tools(cwd.to_path_buf(), None, None);
        call(&tools[0], json!({"name": "s", "metric_name": "t"}))
            .await
            .unwrap();
        std::fs::write(cwd.join(CHECKS_PATH), "echo test failed\nexit 1\n").unwrap();
        let text = call(&tools[1], json!({"description": "x"})).await.unwrap();
        assert!(text.starts_with("CHECKS FAILED #1"), "{text}");
        assert!(text.contains("test failed"), "{text}");
        assert_eq!(Log::read(cwd).baseline(), None);
    }

    #[test]
    fn a_dirty_tree_or_a_folder_outside_git_cannot_start_autoresearch() {
        let directory = test_repo();
        std::fs::write(directory.path().join("value.txt"), "1\n").unwrap();
        let error = check_clean_tree(directory.path()).unwrap_err();
        assert!(error.to_string().contains("value.txt"), "{error}");

        // Changes inside .auto/ do not count.
        let clean = test_repo();
        std::fs::write(clean.path().join(".auto/prompt.md"), "x").unwrap();
        assert!(check_clean_tree(clean.path()).is_ok());

        let outside = tempfile::tempdir().unwrap();
        let error = check_clean_tree(outside.path()).unwrap_err();
        assert!(
            error.to_string().contains("not in a Git repository"),
            "{error}"
        );
    }
}
