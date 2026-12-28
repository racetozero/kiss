mod agent_store;
mod antigravity;
mod grok_updates;
mod opencode;

use anyhow::Result;
use kiss_agent::AgentMessage;
use kiss_ai::{AssistantMessage, ContentBlock, StopReason};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Metadata needed for the picker without loading the full session history.
#[derive(Debug, Clone)]
struct SessionMetadata {
    id: String,
    title: String,
    cwd: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) enum SessionSource {
    Kiss(PathBuf),
    Pi(PathBuf),
    Claude(PathBuf),
    Codex(PathBuf),
    /// The `store.db` of a Cursor CLI chat.
    Cursor(PathBuf),
    /// The `session.sqlite` of a Grok session from the build that Cursor
    /// installs (2.x).
    Grok(PathBuf),
    /// The `updates.jsonl` of a Grok session from the build at x.ai (1.x).
    GrokUpdates(PathBuf),
    /// The `conversations/<id>.db` of an Antigravity CLI conversation.
    Antigravity(PathBuf),
    OpenCode(opencode::Session),
    /// The `events.jsonl` of a GitHub Copilot CLI session.
    Copilot(PathBuf),
}

impl SessionSource {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Kiss(_) => "KISS",
            Self::Pi(_) => "Pi",
            Self::Claude(_) => "Claude Code",
            Self::Codex(_) => "Codex",
            Self::Cursor(_) => "Cursor",
            Self::Grok(_) | Self::GrokUpdates(_) => "Grok Build",
            Self::Antigravity(_) => "Antigravity",
            Self::OpenCode(_) => "OpenCode",
            Self::Copilot(_) => "GitHub Copilot",
        }
    }

    pub(crate) fn kiss_path(&self) -> Option<&Path> {
        match self {
            Self::Kiss(path) => Some(path),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SessionRecord {
    pub(crate) source: SessionSource,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) cwd: PathBuf,
    pub(crate) modified: SystemTime,
    /// None for foreign sessions when counting would require a full scan.
    pub(crate) entry_count: Option<usize>,
}

pub(crate) fn discover(cwd: &Path, kiss_dir: &Path, global: bool) -> Result<Vec<SessionRecord>> {
    let Some(home) = dirs::home_dir() else {
        return Ok(Vec::new());
    };
    let mut records = Vec::new();
    let kiss = if global {
        kiss_coding::SessionManager::list_all(kiss_dir)?
    } else {
        kiss_coding::SessionManager::list(cwd, kiss_dir)?
    };
    records.extend(kiss.into_iter().map(|item| SessionRecord {
        source: SessionSource::Kiss(item.path),
        id: item.id.clone(),
        title: item.name.or(item.first_message).unwrap_or(item.id),
        cwd: PathBuf::from(item.cwd),
        modified: item.modified,
        entry_count: Some(item.entry_count),
    }));

    let project_cwd = (!global).then_some(cwd);
    add_pi_records(&mut records, &home.join(".pi/agent/sessions"))?;
    add_jsonl_records(
        &mut records,
        &home.join(".claude/projects"),
        SessionSource::Claude,
        claude_metadata,
        project_cwd,
    );
    add_jsonl_records(
        &mut records,
        &home.join(".codex/sessions"),
        SessionSource::Codex,
        codex_metadata,
        project_cwd,
    );
    // These tools let the environment move their folders.
    let env_dir = |name| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let cursor_config = env_dir("CURSOR_CONFIG_DIR")
        .or_else(|| env_dir("XDG_CONFIG_HOME").map(|dir| dir.join("cursor")))
        .unwrap_or_else(|| home.join(".cursor"));
    let cursor_data = env_dir("CURSOR_DATA_DIR").unwrap_or_else(|| home.join(".cursor"));
    add_cursor_records(
        &mut records,
        &cursor_config.join("chats"),
        &cursor_data.join("projects"),
        project_cwd,
    );
    let grok = env_dir("GROK_HOME").unwrap_or_else(|| home.join(".grok"));
    add_grok_records(&mut records, &grok, project_cwd);
    add_antigravity_records(
        &mut records,
        &home.join(".gemini/antigravity-cli"),
        project_cwd,
    );
    let opencode = env_dir("XDG_DATA_HOME")
        .unwrap_or_else(|| home.join(".local/share"))
        .join("opencode");
    let opencode = opencode.join(env_dir("OPENCODE_DB").unwrap_or_else(|| "opencode.db".into()));
    add_opencode_records(&mut records, &opencode, project_cwd);
    let copilot = env_dir("COPILOT_HOME").unwrap_or_else(|| home.join(".copilot"));
    add_copilot_records(&mut records, &copilot.join("session-state"), project_cwd);
    for record in &mut records {
        record.title = compact_title(&record.title);
    }
    if !global {
        records.retain(|record| record.cwd == cwd);
    }
    records.sort_by_key(|record| std::cmp::Reverse(record.modified));
    Ok(records)
}

pub(crate) fn import(source: &SessionSource) -> Result<Vec<AgentMessage>> {
    match source {
        SessionSource::Kiss(path) | SessionSource::Pi(path) => {
            let manager = kiss_coding::SessionManager::open(path)?;
            Ok(manager
                .build_session_context()
                .messages
                .into_iter()
                .filter(|message| {
                    matches!(message, AgentMessage::User(_) | AgentMessage::Assistant(_))
                })
                .collect())
        }
        SessionSource::Claude(path) => parse_jsonl(path, claude_message),
        SessionSource::Codex(path) => parse_jsonl(path, codex_message),
        SessionSource::Cursor(path) => agent_store::cursor_messages(path),
        SessionSource::Grok(path) => agent_store::grok_messages(path),
        SessionSource::GrokUpdates(path) => grok_updates::messages(path),
        SessionSource::Antigravity(path) => antigravity::messages(path),
        SessionSource::OpenCode(session) => opencode::messages(session),
        SessionSource::Copilot(path) => parse_jsonl(path, copilot_message),
    }
}

fn add_pi_records(records: &mut Vec<SessionRecord>, root: &Path) -> Result<()> {
    for item in kiss_coding::SessionManager::list_all(root)? {
        records.push(SessionRecord {
            source: SessionSource::Pi(item.path),
            id: item.id.clone(),
            title: item.name.or(item.first_message).unwrap_or(item.id),
            cwd: PathBuf::from(item.cwd),
            modified: item.modified,
            entry_count: Some(item.entry_count),
        });
    }
    Ok(())
}

fn add_jsonl_records(
    records: &mut Vec<SessionRecord>,
    root: &Path,
    source: fn(PathBuf) -> SessionSource,
    metadata: fn(&Path, Option<&Path>) -> Option<SessionMetadata>,
    cwd: Option<&Path>,
) {
    for path in jsonl_files(root) {
        let Some(metadata) = metadata(&path, cwd) else {
            continue;
        };
        let modified = std::fs::metadata(&path)
            .and_then(|value| value.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        records.push(SessionRecord {
            source: source(path),
            id: metadata.id,
            title: metadata.title,
            cwd: metadata.cwd,
            modified,
            entry_count: None,
        });
    }
}

/// Lists `chats/<hash of cwd>/<id>/store.db`. `meta.json` next to the store
/// holds the title and the folder. Older chats have no `meta.json`, so the
/// store gives the title, and the trusted project with the chat's transcript
/// gives the folder.
fn add_cursor_records(
    records: &mut Vec<SessionRecord>,
    chats: &Path,
    projects: &Path,
    cwd: Option<&Path>,
) {
    let workspaces: Vec<(PathBuf, PathBuf)> = child_dirs(projects)
        .filter_map(|project| {
            let trust = read_json(&project.join(".workspace-trusted"))?;
            let workspace = PathBuf::from(trust["workspacePath"].as_str()?);
            Some((project.join("agent-transcripts"), workspace))
        })
        .collect();
    for dir in child_dirs(chats).flat_map(|group| child_dirs(&group)) {
        let store = dir.join("store.db");
        let Some(id) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !store.is_file() {
            continue;
        }
        let sidecar = read_json(&dir.join("meta.json"));
        let chat_cwd = sidecar
            .as_ref()
            .and_then(|meta| meta["cwd"].as_str())
            .map(PathBuf::from)
            .or_else(|| {
                workspaces
                    .iter()
                    .find(|(transcripts, _)| transcripts.join(id).is_dir())
                    .map(|(_, workspace)| workspace.clone())
            });
        let Some(chat_cwd) = chat_cwd.filter(|found| cwd.is_none_or(|cwd| cwd == found)) else {
            continue;
        };
        let Some(meta) = sidecar.or_else(|| agent_store::cursor_sidecar(&store).ok()) else {
            continue;
        };
        if meta["hasConversation"] != true || meta["isSubagent"] == true {
            continue;
        }
        records.push(SessionRecord {
            title: meta["title"].as_str().unwrap_or(id).to_owned(),
            id: id.to_owned(),
            cwd: chat_cwd,
            modified: modified_at(&meta["updatedAtMs"], &store),
            entry_count: None,
            source: SessionSource::Cursor(store),
        });
    }
}

/// Lists the sessions of both current Grok builds: 2.x saves in
/// `agent-host/sessions/<id>`, and 1.x in `sessions/<encoded cwd>/<id>`.
fn add_grok_records(records: &mut Vec<SessionRecord>, grok: &Path, cwd: Option<&Path>) {
    let mut ids = HashSet::new();
    for dir in child_dirs(&grok.join("agent-host/sessions")) {
        let store = dir.join("session.sqlite");
        let Some(meta) = read_json(&dir.join("meta.json")) else {
            continue;
        };
        let (Some(id), Some(session_cwd)) = (
            meta["sessionId"].as_str(),
            meta["workspacePaths"][0].as_str().map(PathBuf::from),
        ) else {
            continue;
        };
        if !store.is_file() || cwd.is_some_and(|cwd| cwd != session_cwd) {
            continue;
        }
        ids.insert(id.to_owned());
        records.push(SessionRecord {
            title: meta["title"].as_str().unwrap_or(id).to_owned(),
            id: id.to_owned(),
            cwd: session_cwd,
            modified: modified_at(&meta["updatedAtMs"], &store),
            entry_count: None,
            source: SessionSource::Grok(store),
        });
    }
    for dir in child_dirs(&grok.join("sessions")).flat_map(|group| child_dirs(&group)) {
        let updates = dir.join("updates.jsonl");
        let Some(summary) = read_json(&dir.join("summary.json")) else {
            continue;
        };
        let (Some(id), Some(session_cwd)) = (
            summary["info"]["id"].as_str(),
            summary["info"]["cwd"].as_str().map(PathBuf::from),
        ) else {
            continue;
        };
        let hidden = summary["hidden"].as_bool().unwrap_or_else(|| {
            summary["session_kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("subagent"))
        });
        // A session in both layouts is listed once, from 2.x.
        if hidden
            || ids.contains(id)
            || !updates.is_file()
            || cwd.is_some_and(|cwd| cwd != session_cwd)
        {
            continue;
        }
        let title = [&summary["generated_title"], &summary["session_summary"]]
            .into_iter()
            .filter_map(Value::as_str)
            .find(|title| !title.trim().is_empty())
            .unwrap_or(id);
        records.push(SessionRecord {
            title: title.to_owned(),
            id: id.to_owned(),
            cwd: session_cwd,
            modified: modified_at(&Value::Null, &updates),
            entry_count: None,
            source: SessionSource::GrokUpdates(updates),
        });
    }
}

/// Lists `conversations/<id>.db`. A title is in `annotations/<id>.pbtxt`.
fn add_antigravity_records(records: &mut Vec<SessionRecord>, root: &Path, cwd: Option<&Path>) {
    let stores = std::fs::read_dir(root.join("conversations"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "db"));
    for store in stores {
        let Some(id) = store.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(Some((session_cwd, prompt))) = antigravity::describe(&store) else {
            continue;
        };
        if cwd.is_some_and(|cwd| cwd != session_cwd) {
            continue;
        }
        let title = std::fs::read_to_string(root.join(format!("annotations/{id}.pbtxt")))
            .ok()
            .and_then(|annotations| antigravity::title(&annotations))
            .unwrap_or(prompt);
        records.push(SessionRecord {
            title,
            id: id.to_owned(),
            cwd: session_cwd,
            modified: modified_at(&Value::Null, &store),
            entry_count: None,
            source: SessionSource::Antigravity(store),
        });
    }
}

fn add_opencode_records(records: &mut Vec<SessionRecord>, store: &Path, cwd: Option<&Path>) {
    // SQLite would report a missing file as an error.
    let listings = if store.is_file() {
        opencode::list(store).unwrap_or_default()
    } else {
        Vec::new()
    };
    for item in listings {
        if cwd.is_some_and(|cwd| cwd != item.cwd) {
            continue;
        }
        records.push(SessionRecord {
            id: item.session.id.clone(),
            title: item.title,
            cwd: item.cwd,
            modified: SystemTime::UNIX_EPOCH + Duration::from_millis(item.updated_ms),
            entry_count: None,
            source: SessionSource::OpenCode(item.session),
        });
    }
}

/// `workspace.yaml` of a Copilot CLI session.
#[derive(Deserialize)]
struct CopilotWorkspace {
    cwd: PathBuf,
    /// Absent until the first prompt.
    name: Option<String>,
}

/// Lists `session-state/<id>`. `events.jsonl` is absent without a prompt.
fn add_copilot_records(records: &mut Vec<SessionRecord>, sessions: &Path, cwd: Option<&Path>) {
    for dir in child_dirs(sessions) {
        let events = dir.join("events.jsonl");
        let Some(id) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(workspace) = std::fs::read_to_string(dir.join("workspace.yaml"))
            .ok()
            .and_then(|text| serde_saphyr::from_str::<CopilotWorkspace>(&text).ok())
        else {
            continue;
        };
        if !events.is_file() || cwd.is_some_and(|cwd| cwd != workspace.cwd) {
            continue;
        }
        records.push(SessionRecord {
            title: workspace.name.unwrap_or_else(|| id.to_owned()),
            id: id.to_owned(),
            cwd: workspace.cwd,
            modified: modified_at(&Value::Null, &events),
            entry_count: None,
            source: SessionSource::Copilot(events),
        });
    }
}

fn child_dirs(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The recorded time of the last change, or the file time without one.
fn modified_at(updated_ms: &Value, file: &Path) -> SystemTime {
    match updated_ms.as_u64() {
        Some(ms) => SystemTime::UNIX_EPOCH + Duration::from_millis(ms),
        None => std::fs::metadata(file)
            .and_then(|value| value.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH),
    }
}

fn jsonl_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().and_then(|value| value.to_str()) == Some("jsonl") {
                files.push(path);
            }
        }
    }
    files
}

fn parse_jsonl(
    path: &Path,
    convert: fn(&Value) -> Option<AgentMessage>,
) -> Result<Vec<AgentMessage>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = String::new();
    let mut messages = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if let Ok(value) = serde_json::from_str(&line)
            && let Some(message) = convert(&value)
        {
            messages.push(message);
        }
    }
    Ok(messages)
}

fn claude_metadata(path: &Path, cwd_filter: Option<&Path>) -> Option<SessionMetadata> {
    scan_jsonl_metadata(
        path,
        cwd_filter,
        |value| {
            Some((
                value.get("sessionId")?.as_str()?.to_owned(),
                PathBuf::from(value.get("cwd")?.as_str()?),
            ))
        },
        claude_message,
    )
}

fn codex_metadata(path: &Path, cwd_filter: Option<&Path>) -> Option<SessionMetadata> {
    scan_jsonl_metadata(
        path,
        cwd_filter,
        |value| {
            let meta = value
                .get("payload")
                .filter(|_| value.get("type").and_then(Value::as_str) == Some("session_meta"))?;
            Some((
                meta.get("id")?.as_str()?.to_owned(),
                PathBuf::from(meta.get("cwd")?.as_str()?),
            ))
        },
        codex_message,
    )
}

fn scan_jsonl_metadata(
    path: &Path,
    cwd_filter: Option<&Path>,
    metadata: fn(&Value) -> Option<(String, PathBuf)>,
    convert: fn(&Value) -> Option<AgentMessage>,
) -> Option<SessionMetadata> {
    let file = File::open(path).ok()?;
    let mut session = None;
    let mut title = None;
    for line in BufReader::new(file).lines().map_while(|line| line.ok()) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if session.is_none()
            && let Some((id, cwd)) = metadata(&value)
        {
            if let Some(filter) = cwd_filter
                && cwd != filter
            {
                return None;
            }
            session = Some((id, cwd));
        }
        if title.is_none()
            && let Some(AgentMessage::User(user)) = convert(&value)
        {
            title = Some(user.content.as_text().chars().take(120).collect());
        }
        if session.is_some() && title.is_some() {
            break;
        }
    }
    let (id, cwd) = session?;
    Some(SessionMetadata {
        title: title.unwrap_or_else(|| id.clone()),
        id,
        cwd,
    })
}

fn claude_message(value: &Value) -> Option<AgentMessage> {
    let role = value.get("type")?.as_str()?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let content = value.get("message")?.get("content")?;
    let text = content_text(content, &["text", "thinking"]);
    message(role, text, "claude-code")
}

fn codex_message(value: &Value) -> Option<AgentMessage> {
    if value.get("type")?.as_str()? != "response_item" {
        return None;
    }
    let payload = value.get("payload")?;
    if payload.get("type")?.as_str()? != "message" {
        return None;
    }
    let role = payload.get("role")?.as_str()?;
    let kinds = if role == "user" {
        ["input_text"].as_slice()
    } else {
        ["output_text"].as_slice()
    };
    let text = content_text(payload.get("content")?, kinds);
    if role == "user" && is_codex_context(&text) {
        return None;
    }
    message(role, text, "codex")
}

/// A rewind truncates the file, so all events in it are current.
fn copilot_message(event: &Value) -> Option<AgentMessage> {
    let data = event.get("data")?;
    let role = match event.get("type")?.as_str()? {
        "user.message" => "user",
        "assistant.message" => "assistant",
        _ => return None,
    };
    // These are from a subagent, a skill, another agent, or autopilot.
    let origin = data["source"].as_str().unwrap_or_default();
    if event.get("agentId").is_some()
        || data.get("parentToolCallId").is_some()
        || data["isAutopilotContinuation"] == true
        || origin.starts_with("skill-")
        || origin.starts_with("agent-")
    {
        return None;
    }
    message(role, data["content"].as_str()?.to_owned(), "github-copilot")
}

fn is_codex_context(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("# AGENTS.md instructions for ")
        || text.starts_with("<environment_context>")
        || text.starts_with("<permissions instructions>")
        || text.starts_with("<collaboration_mode>")
        || text.starts_with("<model_switch>")
        || text.starts_with("<turn_aborted>")
}

fn content_text(content: &Value, kinds: &[&str]) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| {
            block
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.contains(&kind))
        })
        .filter_map(|block| {
            block
                .get("text")
                .or_else(|| block.get("thinking"))
                .and_then(Value::as_str)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn message(role: &str, text: String, source: &str) -> Option<AgentMessage> {
    if text.trim().is_empty() {
        return None;
    }
    match role {
        "user" => Some(AgentMessage::user(text)),
        "assistant" => {
            let mut assistant = AssistantMessage::empty("import", source, source);
            assistant.content.push(ContentBlock::text(text));
            assistant.stop_reason = StopReason::Stop;
            Some(AgentMessage::Assistant(assistant))
        }
        _ => None,
    }
}

fn compact_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_and_codex_rows_import_text_only() {
        let claude = serde_json::json!({
            "type": "assistant",
            "message": {"content": [
                {"type": "thinking", "thinking": "hidden shape"},
                {"type": "text", "text": "answer"},
                {"type": "tool_use", "name": "Read"}
            ]}
        });
        assert!(
            matches!(claude_message(&claude), Some(AgentMessage::Assistant(message)) if message.text() == "hidden shape\nanswer")
        );

        let codex = serde_json::json!({
            "type": "response_item",
            "payload": {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "question"}
            ]}
        });
        assert!(
            matches!(codex_message(&codex), Some(AgentMessage::User(message)) if message.content.as_text() == "question")
        );
    }

    #[test]
    fn codex_context_is_not_a_session_title() {
        let context = serde_json::json!({
            "type": "response_item",
            "payload": {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "# AGENTS.md instructions for /project\n\n<INSTRUCTIONS>"}
            ]}
        });
        assert!(codex_message(&context).is_none());
        assert_eq!(compact_title("one\n\n two   three"), "one two three");
    }

    #[test]
    fn foreign_metadata_uses_stored_cwd_and_title() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude.jsonl");
        std::fs::write(
            &claude,
            concat!(
                "{\"type\":\"queue-operation\"}\n",
                "{\"type\":\"user\",\"sessionId\":\"claude-id\",\"cwd\":\"/project\",\"message\":{\"content\":\"hello\"}}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"answer\"}]}}\n"
            ),
        )
        .unwrap();
        let metadata = claude_metadata(&claude, None).unwrap();
        assert_eq!(metadata.id, "claude-id");
        assert_eq!(metadata.title, "hello");
        assert_eq!(metadata.cwd, Path::new("/project"));
        assert!(claude_metadata(&claude, Some(Path::new("/project"))).is_some());
        assert!(claude_metadata(&claude, Some(Path::new("/other"))).is_none());

        let codex = dir.path().join("codex.jsonl");
        std::fs::write(
            &codex,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-id\",\"cwd\":\"/other\"}}\n",
                "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"task\"}]}}\n"
            ),
        )
        .unwrap();
        let metadata = codex_metadata(&codex, None).unwrap();
        assert_eq!(metadata.id, "codex-id");
        assert_eq!(metadata.title, "task");
        assert_eq!(metadata.cwd, Path::new("/other"));
    }

    #[test]
    fn cursor_chats_use_the_sidecar_or_the_store_and_the_trusted_project() {
        let dir = tempfile::tempdir().unwrap();
        let chats = dir.path().join("chats");
        let projects = dir.path().join("projects");
        let chat = |id: &str, sidecar: Option<Value>| {
            let chat = chats.join("hash").join(id);
            std::fs::create_dir_all(&chat).unwrap();
            agent_store::fixtures::cursor_store(&chat.join("store.db"), "Old chat");
            if let Some(sidecar) = sidecar {
                std::fs::write(chat.join("meta.json"), sidecar.to_string()).unwrap();
            }
        };
        chat(
            "new",
            Some(serde_json::json!({
                "hasConversation": true, "title": "New chat", "updatedAtMs": 5000, "cwd": "/project"
            })),
        );
        chat(
            "empty",
            Some(serde_json::json!({"hasConversation": false, "cwd": "/project"})),
        );
        chat("old", None);
        chat("unknown-folder", None);
        std::fs::create_dir_all(projects.join("other/agent-transcripts/old")).unwrap();
        std::fs::write(
            projects.join("other/.workspace-trusted"),
            r#"{"workspacePath":"/other"}"#,
        )
        .unwrap();

        let mut records = Vec::new();
        add_cursor_records(&mut records, &chats, &projects, None);
        records.sort_by(|left, right| left.id.cmp(&right.id));
        let found: Vec<_> = records
            .iter()
            .map(|record| {
                (
                    record.id.as_str(),
                    record.title.as_str(),
                    record.cwd.as_path(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("new", "New chat", Path::new("/project")),
                ("old", "Old chat", Path::new("/other")),
            ]
        );
        assert_eq!(
            records[0].modified,
            SystemTime::UNIX_EPOCH + Duration::from_secs(5)
        );

        records.clear();
        add_cursor_records(&mut records, &chats, &projects, Some(Path::new("/other")));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "old");
    }

    #[test]
    fn grok_lists_both_layouts_once() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: String| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("agent-host/sessions/a/session.sqlite", String::new());
        write(
            "agent-host/sessions/a/meta.json",
            serde_json::json!({
                "sessionId": "a", "title": "Two", "updatedAtMs": 1, "workspacePaths": ["/project"]
            })
            .to_string(),
        );
        for (id, kind) in [("a", "new"), ("b", "new"), ("c", "subagent_fork")] {
            write(
                &format!("sessions/%2Fproject/{id}/updates.jsonl"),
                String::new(),
            );
            write(
                &format!("sessions/%2Fproject/{id}/summary.json"),
                serde_json::json!({
                    "info": {"id": id, "cwd": "/project"},
                    "session_summary": "One", "generated_title": " ", "session_kind": kind
                })
                .to_string(),
            );
        }

        let mut records = Vec::new();
        add_grok_records(&mut records, dir.path(), Some(Path::new("/project")));
        let found: Vec<_> = records
            .iter()
            .map(|record| (record.id.as_str(), record.title.as_str()))
            .collect();
        assert_eq!(found, [("a", "Two"), ("b", "One")]);

        records.clear();
        add_grok_records(&mut records, dir.path(), Some(Path::new("/other")));
        assert!(records.is_empty());
    }

    #[test]
    fn antigravity_lists_titles_or_first_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let other = dir.path().join("other");
        for folder in ["conversations", "annotations"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for (id, folder) in [
            ("named", &project),
            ("unnamed", &project),
            ("other", &other),
        ] {
            let path = dir.path().join(format!("conversations/{id}.db"));
            antigravity::fixtures::put_prompt(
                &antigravity::fixtures::store(&path, folder),
                "question",
            );
        }
        std::fs::write(
            dir.path().join("annotations/named.pbtxt"),
            r#"title:"My chat"  marked_as_unread:false"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("conversations/damaged.db"), "not a store").unwrap();

        let mut records = Vec::new();
        add_antigravity_records(&mut records, dir.path(), Some(&project));
        records.sort_by(|left, right| left.id.cmp(&right.id));
        let found: Vec<_> = records
            .iter()
            .map(|record| (record.id.as_str(), record.title.as_str()))
            .collect();
        assert_eq!(found, [("named", "My chat"), ("unnamed", "question")]);

        records.clear();
        add_antigravity_records(&mut records, dir.path(), None);
        assert_eq!(records.len(), 3);
    }

    #[test]
    fn copilot_lists_named_sessions_and_imports_only_the_main_chat() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("id");
        std::fs::create_dir(&session).unwrap();
        std::fs::write(
            session.join("workspace.yaml"),
            "id: id\ncwd: /project\nclient_name: github/cli\nname: 'My chat: it''s #1'\nuser_named: true\n",
        )
        .unwrap();
        let list = |cwd: &str| {
            let mut records = Vec::new();
            add_copilot_records(&mut records, dir.path(), Some(Path::new(cwd)));
            records
        };
        assert!(list("/project").is_empty(), "no prompt yet");

        // The first, second and last lines are from Copilot CLI 1.0.129, with fewer fields.
        std::fs::write(
            session.join("events.jsonl"),
            r#"{"type":"session.start","data":{"sessionId":"id","version":1,"producer":"copilot-agent","copilotVersion":"1.0.129"},"id":"1"}
{"type":"user.message","data":{"content":"first question","hasSubmittedTask":true,"transformedContent":"<current_datetime>2026-12-28</current_datetime>\n\nfirst question","delivery":"idle","turnId":"0"},"id":"2","parentId":"1"}
{"type":"user.message","data":{"content":"skill text","source":"skill-pdf"},"id":"3"}
{"type":"user.message","data":{"content":"continue","isAutopilotContinuation":true},"id":"4"}
{"type":"assistant.message","data":{"content":"from a subagent"},"agentId":"a","id":"5"}
{"type":"assistant.message","data":{"content":"from an old subagent","parentToolCallId":"t"},"id":"6"}
{"type":"assistant.message","data":{"content":"","toolRequests":[{"name":"bash"}]},"id":"7"}
{"type":"assistant.message","data":{"messageId":"m","model":"mock","content":"ANSWER to turn ONE","toolRequests":[],"turnId":"0","outputTokens":5},"id":"8","parentId":"2"}
"#,
        )
        .unwrap();
        assert!(list("/other").is_empty());
        let records = list("/project");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, "My chat: it's #1");
        let messages = import(&records[0].source).unwrap();
        assert!(matches!(
            messages.as_slice(),
            [AgentMessage::User(user), AgentMessage::Assistant(answer)]
                if user.content.as_text() == "first question" && answer.text() == "ANSWER to turn ONE"
        ));
    }
}
