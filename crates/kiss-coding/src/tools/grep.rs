//! Grep tool: gitignore-aware content search using ripgrep's libraries
//! in-process, matching pi's grep tool surface.
//!
//! Files are searched in path order, several at a time, and the search stops at the first group of
//! files that fills the limit. What comes out is what one pass over the files would give.

use super::lines::LineSearch;
use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use kiss_agent::tool::{AgentTool, ToolResult, ToolUpdateSink};
use kiss_agent::tools::path::resolve;
use kiss_agent::tools::truncate::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, GREP_MAX_LINE_LENGTH, truncate_head, truncate_line,
};
use kiss_search::{FileFilter, Files, Glob, GlobOptions, GlobalRules, Order, Walk, in_parallel};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs::File;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

const DEFAULT_LIMIT: usize = 100;
/// How many threads open files at the same time. On macOS more of them wait for each other in the
/// kernel: ten need twice the time and four times the processor of four.
const WORKERS: usize = 4;
const FILES_PER_STEP: usize = 16;
/// The search stops at the first group of files that fills the limit.
const FIRST_GROUP: usize = 256;
const LAST_GROUP: usize = 4096;

/// A line that the pattern found.
struct Record {
    /// The number of its file in the group.
    file: usize,
    line_number: u64,
    text: String,
    /// Whether the line matches with its line feed too. `foo$` finds `foo` but not `foo\n`; such a
    /// line is printed with `-` and does not count.
    is_match: bool,
    was_truncated: bool,
}

pub struct GrepTool {
    pub cwd: PathBuf,
}

#[async_trait::async_trait]
impl AgentTool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> String {
        "Search file contents for a pattern (regex or literal string). Respects .gitignore. Returns matching lines with file paths and line numbers.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Search pattern (regex or literal string)"},
                "path": {"type": "string", "description": "Directory or file to search (default: current directory)"},
                "glob": {"type": "string", "description": "Filter files by glob pattern relative to path, e.g. 'src/**/*.rs'. Without '/', e.g. '*.rs', it matches file names at any depth"},
                "ignoreCase": {"type": "boolean", "description": "Case-insensitive search (default: false)"},
                "literal": {"type": "boolean", "description": "Treat pattern as literal string instead of regex (default: false)"},
                "context": {"type": "number", "description": "Number of lines to show before and after each match (default: 0)"},
                "limit": {"type": "number", "description": "Maximum number of matches to return (default: 100)"},
            },
            "required": ["pattern"],
        })
    }

    async fn execute(
        &self,
        _id: &str,
        args: Value,
        cancel: CancellationToken,
        _on_update: Option<ToolUpdateSink>,
    ) -> anyhow::Result<ToolResult> {
        let pattern = args["pattern"].as_str().unwrap_or_default().to_string();
        let search_path = resolve(&self.cwd, args["path"].as_str().unwrap_or("."));
        let glob = args["glob"].as_str().map(String::from);
        let ignore_case = args["ignoreCase"].as_bool().unwrap_or(false);
        let literal = args["literal"].as_bool().unwrap_or(false);
        let context = args["context"].as_f64().unwrap_or(0.0) as usize;
        // A limit below 1 means 1.
        let limit = args["limit"]
            .as_f64()
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .max(1);
        let cwd = self.cwd.clone();

        // File walking + searching is sync CPU/IO work. Run it off the async
        // executor so long searches never stall the event loop.
        let result = tokio::task::spawn_blocking(move || {
            run_grep(
                &cwd,
                &search_path,
                &pattern,
                glob.as_deref(),
                ignore_case,
                literal,
                context,
                limit,
                cancel,
            )
        })
        .await??;
        Ok(result)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_grep(
    cwd: &std::path::Path,
    search_path: &std::path::Path,
    pattern: &str,
    glob: Option<&str>,
    ignore_case: bool,
    literal: bool,
    context: usize,
    limit: usize,
    cancel: CancellationToken,
) -> anyhow::Result<ToolResult> {
    if !search_path.exists() {
        anyhow::bail!("Path not found: {}", search_path.display());
    }
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(ignore_case)
        .fixed_strings(literal)
        .build(pattern)
        .map_err(|e| anyhow::anyhow!("Invalid pattern: {e}"))?;

    let filter = match glob {
        Some(g) => {
            // Globs are relative to `path`; a leading `./` names that folder.
            let g = g.trim_start_matches("./");
            let normalized = if g.contains('/') {
                g.to_string()
            } else {
                format!("**/{g}")
            };
            let glob = Glob::new(&normalized, GlobOptions::default())
                .map_err(|e| anyhow::anyhow!("Invalid glob: {e}"))?;
            Some(FileFilter {
                glob,
                or_full_path: true,
            })
        }
        None => None,
    };
    let is_cancelled = || cancel.is_cancelled();
    let mut walk = Walk::new(search_path, filter, Order::Path, GlobalRules::from_env());

    let mut output = String::new();
    let mut selected_matches = 0usize;
    let mut lines_truncated = false;
    // Only a match past the limit proves that the limit cut results off.
    let mut limit_reached = false;
    let mut size = FIRST_GROUP;
    let mut files = walk.next_files(size, is_cancelled);
    while !files.is_empty() && !limit_reached && !cancel.is_cancelled() {
        let steps: Vec<_> = (0..files.len()).step_by(FILES_PER_STEP).collect();
        let search = || {
            let start = || LineSearch::new(&matcher);
            in_parallel(WORKERS, &steps, start, |search, from| {
                let span = *from..(from + FILES_PER_STEP).min(files.len());
                search_files(search, &files, span, limit + 1, &cancel)
            })
        };
        let is_first = size == FIRST_GROUP;
        size = (size * 4).min(LAST_GROUP);
        // The walk goes on while the threads search, but not during the first group, because most
        // searches end there.
        let (found, next) = if is_first || walk.is_done() {
            (search(), None)
        } else {
            std::thread::scope(|scope| {
                let next = scope.spawn(|| walk.next_files(size, is_cancelled));
                (
                    search(),
                    Some(next.join().expect("the walk does not panic")),
                )
            })
        };
        let mut last_match = None;
        let mut shown = (usize::MAX, String::new());
        for record in found.into_iter().flatten() {
            if record.is_match && selected_matches >= limit {
                limit_reached = true;
                break;
            }
            // After the last selected match, keep only its trailing context.
            if selected_matches >= limit
                && last_match.is_none_or(|(file, line)| {
                    file != record.file || record.line_number > line + context as u64
                })
            {
                continue;
            }
            if shown.0 != record.file {
                let path = files.path(record.file);
                shown = (record.file, path.trim_prefix(cwd).display().to_string());
            }
            if !output.is_empty() {
                output.push('\n');
            }
            let separator = if record.is_match { ':' } else { '-' };
            let _ = write!(
                output,
                "{}{separator}{}{separator}{}",
                shown.1, record.line_number, record.text
            );
            lines_truncated |= record.was_truncated;
            if record.is_match {
                selected_matches += 1;
                last_match = Some((record.file, record.line_number));
            }
        }
        files = match next {
            Some(files) => files,
            None if limit_reached => break,
            None => walk.next_files(size, is_cancelled),
        };
    }
    if output.is_empty() {
        return Ok(ToolResult::text("No matches found"));
    }
    let truncation = truncate_head(&output, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
    let mut output = truncation.content.clone();
    if limit_reached {
        output.push_str(&format!(
            "\n\n[Match limit of {limit} reached. Narrow the pattern or raise limit.]"
        ));
    }
    if truncation.truncated {
        output.push_str("\n\n[Output truncated. Narrow the search or use a more specific path.]");
    }
    let details = json!({
        "matchLimitReached": if limit_reached { Some(limit) } else { None },
        "linesTruncated": lines_truncated,
        "truncation": if truncation.truncated { Some(&truncation) } else { None },
    });
    Ok(ToolResult {
        content: vec![kiss_ai::ContentBlock::text(output)],
        details,
        ..Default::default()
    })
}

/// Searches some files of a group and stops after `wanted` matches.
fn search_files(
    search: &mut LineSearch,
    files: &Files,
    span: std::ops::Range<usize>,
    wanted: usize,
    cancel: &CancellationToken,
) -> Vec<Record> {
    let mut records = Vec::new();
    let mut matches = 0;
    for file in span {
        if cancel.is_cancelled() || matches >= wanted {
            break;
        }
        // A file that cannot be read counts as one without matches.
        let Ok(open) = File::open(files.path(file)) else {
            continue;
        };
        let _ = search.search(open, |matcher, line_number, line| {
            let is_match = matcher.is_match(line.as_bytes()).unwrap_or(false);
            let (text, was_truncated) =
                truncate_line(line.trim_end_matches('\n'), GREP_MAX_LINE_LENGTH);
            records.push(Record {
                file,
                line_number,
                text,
                is_match,
                was_truncated,
            });
            matches += usize::from(is_match);
            matches < wanted && !cancel.is_cancelled()
        });
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn main() {}\nlet needle = 1;\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "needle here too\n").unwrap();
        std::fs::create_dir_all(dir.path().join("skip")).unwrap();
        std::fs::write(dir.path().join(".gitignore"), "skip/\n").unwrap();
        std::fs::write(dir.path().join("skip/c.rs"), "needle ignored\n").unwrap();
        dir
    }

    #[tokio::test]
    async fn finds_matches_respecting_gitignore() {
        let dir = setup();
        let tool = GrepTool {
            cwd: dir.path().to_path_buf(),
        };
        let r = tool
            .execute(
                "1",
                json!({"pattern": "needle"}),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = r.output_text();
        assert!(text.contains("a.rs:2:"));
        assert!(text.contains("b.txt:1:"));
        assert!(!text.contains("ignored"));
    }

    #[tokio::test]
    async fn glob_filter_and_literal() {
        let dir = setup();
        let tool = GrepTool {
            cwd: dir.path().to_path_buf(),
        };
        let r = tool
            .execute(
                "1",
                json!({"pattern": "needle", "glob": "*.rs", "literal": true}),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        let text = r.output_text();
        assert!(text.contains("a.rs"));
        assert!(!text.contains("b.txt"));
    }

    #[tokio::test]
    async fn limit_notice_needs_a_match_past_the_limit() {
        let dir = setup();
        let tool = GrepTool {
            cwd: dir.path().to_path_buf(),
        };
        let run = |args: Value| {
            let tool = &tool;
            async move {
                tool.execute("1", args, CancellationToken::new(), None)
                    .await
                    .unwrap()
            }
        };
        // Exactly two matches.
        let exact = run(json!({"pattern": "needle", "limit": 2})).await;
        assert!(
            !exact.output_text().contains("limit"),
            "{}",
            exact.output_text()
        );
        assert!(exact.details["matchLimitReached"].is_null());
        let cut = run(json!({"pattern": "needle", "limit": 1})).await;
        assert!(cut.output_text().contains("[Match limit of 1 reached"));
        // A limit below 1 means 1.
        let zero = run(json!({"pattern": "needle", "limit": 0})).await;
        assert_eq!(zero.output_text().matches("needle").count(), 1);
    }

    #[tokio::test]
    async fn glob_is_relative_to_path_and_ignores_a_leading_dot_slash() {
        let dir = setup();
        std::fs::create_dir_all(dir.path().join("repo/migrations/main")).unwrap();
        std::fs::write(dir.path().join("repo/migrations/main/a.js"), "needle\n").unwrap();
        let tool = GrepTool {
            cwd: dir.path().to_path_buf(),
        };
        for glob in ["migrations/main/*.js", "./migrations/main/*.js"] {
            let r = tool
                .execute(
                    "1",
                    json!({"pattern": "needle", "path": "repo", "glob": glob}),
                    CancellationToken::new(),
                    None,
                )
                .await
                .unwrap();
            assert!(
                r.output_text().contains("a.js:1:"),
                "{glob}: {}",
                r.output_text()
            );
        }
    }

    #[tokio::test]
    async fn no_matches_message() {
        let dir = setup();
        let tool = GrepTool {
            cwd: dir.path().to_path_buf(),
        };
        let r = tool
            .execute(
                "1",
                json!({"pattern": "zzz_absent"}),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(r.output_text(), "No matches found");
    }

    #[test]
    fn parallel_limit_selects_the_same_sorted_files() {
        let dir = tempfile::tempdir().unwrap();
        for index in (0..300).rev() {
            std::fs::write(dir.path().join(format!("file_{index:03}.rs")), "needle\n").unwrap();
        }
        let mut outputs = Vec::new();
        for _ in 0..4 {
            outputs.push(
                run_grep(
                    dir.path(),
                    dir.path(),
                    "needle",
                    Some("*.rs"),
                    false,
                    true,
                    0,
                    10,
                    CancellationToken::new(),
                )
                .unwrap()
                .output_text(),
            );
        }

        assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]));
        for index in 0..10 {
            assert!(outputs[0].contains(&format!("file_{index:03}.rs:1:needle")));
        }
        assert!(!outputs[0].contains("file_010.rs:1:needle"));
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_grep_tree() {
        let dir = tempfile::tempdir().unwrap();
        for directory in 0..20 {
            let path = dir.path().join(format!("src/module_{directory:02}"));
            std::fs::create_dir_all(&path).unwrap();
            for file in 0..50 {
                let marker = if file % 5 == 0 { "needle" } else { "ordinary" };
                std::fs::write(
                    path.join(format!("file_{file:03}.rs")),
                    format!("fn item_{file}() {{}}\nlet value = \"{marker}\";\n"),
                )
                .unwrap();
            }
        }
        kiss_bench::measure("grep_tree_1000", 11, 1, "1000_files_200_matches", || {
            run_grep(
                dir.path(),
                dir.path(),
                "needle",
                Some("*.rs"),
                false,
                true,
                0,
                10_000,
                CancellationToken::new(),
            )
            .unwrap()
            .output_text()
            .len()
        });
    }
}
