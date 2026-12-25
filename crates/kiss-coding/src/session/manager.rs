//! SessionManager: append-only JSONL tree with leaf tracking, branching,
//! context building, and pi-compatible on-disk layout.

use super::entry::{
    EntryBase, SESSION_VERSION, SessionEntry, SessionHeader, iso_now, new_entry_id,
};
use anyhow::{Context as _, Result};
use kiss_agent::{AgentMessage, BranchSummaryMessage, CompactionSummaryMessage, CustomMessage};
use kiss_ai::{Model, ThinkingLevel, Usage};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek as _, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const LISTING_CACHE_LIMIT: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl FileVersion {
    fn from_metadata(metadata: &std::fs::Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

#[derive(Default)]
struct ListingCache {
    rows: HashMap<PathBuf, (FileVersion, SessionListing)>,
    order: VecDeque<PathBuf>,
}

static LISTING_CACHE: OnceLock<Mutex<ListingCache>> = OnceLock::new();

pub struct SessionManager {
    header: SessionHeader,
    entries: Vec<Slot>,
    index: HashMap<String, usize>,
    /// Sum of all provider usage in the session, kept as entries arrive.
    usage: Usage,
    /// A read-only handle on the session file, for entries that are not in
    /// memory. Only saved sessions have one.
    reader: Option<File>,
    /// The length of the session file as this session wrote or read it.
    file_end: u64,
    /// The last block read from the session file. A restored transcript
    /// reads history in file order, so one read serves many entries.
    read_ahead: Mutex<Option<(u64, Box<[u8]>)>>,
    /// The session file as this session last wrote or read it. A different
    /// file on disk means another program changed it.
    revision: Option<FileVersion>,
    /// Line positions found by scanning the file again after another
    /// program changed it, as Codex reloads a changed rollout.
    relocation: Mutex<Option<Relocation>>,
    /// Whether an opened session still holds history that its context does
    /// not use. See [`Self::release_history`].
    history_held: bool,
    leaf_id: Option<String>,
    context_revision: u64,
    file: Option<PathBuf>,
    append_file: Option<File>,
    /// Why the last write failed, while the file is behind the session in
    /// memory. The next append rewrites the whole file to catch up.
    save_error: Option<String>,
    /// Whether `take_save_error` already returned the current failure.
    save_error_reported: bool,
    session_dir: PathBuf,
    cwd: PathBuf,
}

/// The kind of a session entry, known without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Message,
    ModelChange,
    ThinkingLevelChange,
    Usage,
    Compaction,
    BranchSummary,
    Custom,
    CustomMessage,
    Label,
    SessionInfo,
}

impl EntryKind {
    fn of(entry: &SessionEntry) -> Self {
        match entry {
            SessionEntry::Message { .. } => Self::Message,
            SessionEntry::ModelChange { .. } => Self::ModelChange,
            SessionEntry::ThinkingLevelChange { .. } => Self::ThinkingLevelChange,
            SessionEntry::Usage { .. } => Self::Usage,
            SessionEntry::Compaction { .. } => Self::Compaction,
            SessionEntry::BranchSummary { .. } => Self::BranchSummary,
            SessionEntry::Custom { .. } => Self::Custom,
            SessionEntry::CustomMessage { .. } => Self::CustomMessage,
            SessionEntry::Label { .. } => Self::Label,
            SessionEntry::SessionInfo { .. } => Self::SessionInfo,
        }
    }

    /// The `type` of the entry in the session file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::ModelChange => "model_change",
            Self::ThinkingLevelChange => "thinking_level_change",
            Self::Usage => "usage",
            Self::Compaction => "compaction",
            Self::BranchSummary => "branch_summary",
            Self::Custom => "custom",
            Self::CustomMessage => "custom_message",
            Self::Label => "label",
            Self::SessionInfo => "session_info",
        }
    }

    /// Small entries that whole-session scans read stay in memory.
    fn stays_resident(self) -> bool {
        matches!(
            self,
            Self::ModelChange
                | Self::ThinkingLevelChange
                | Self::Usage
                | Self::Custom
                | Self::Label
                | Self::SessionInfo
        )
    }
}

/// One session entry. In a saved session, an entry outside the active
/// context leaves memory once it is in the file; `line` finds it there.
/// Most of a long, compacted session is such history.
struct Slot {
    id: Box<str>,
    parent: Option<Box<str>>,
    kind: EntryKind,
    /// The role of a message entry, and whether an assistant message has
    /// thinking text: what a restored transcript needs without the payload.
    role: Option<MessageRole>,
    has_thinking: bool,
    /// Byte offset and length of the entry's line in the session file.
    line: Option<(u64, u32)>,
    entry: Option<Box<SessionEntry>>,
}

/// Where entry lines are in a session file that another program changed.
struct Relocation {
    revision: Option<FileVersion>,
    reader: File,
    lines: HashMap<Box<str>, (u64, u32)>,
}

impl Relocation {
    /// Scan `path` and record the line of every entry by its id.
    fn scan(path: &Path) -> std::io::Result<Self> {
        #[derive(serde::Deserialize)]
        struct Id {
            id: String,
        }
        let reader = File::open(path)?;
        let revision = FileVersion::from_metadata(&reader.metadata()?).ok();
        let mut lines = HashMap::new();
        let mut buffered = BufReader::with_capacity(64 * 1024, reader.try_clone()?);
        let mut line = Vec::new();
        let mut offset = 0u64;
        loop {
            line.clear();
            let read = buffered.read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }
            let content = line.strip_suffix(b"\n").unwrap_or(&line);
            let content = content.strip_suffix(b"\r").unwrap_or(content);
            if let Ok(entry) = serde_json::from_slice::<Id>(content)
                && let Ok(length) = u32::try_from(content.len())
            {
                lines.insert(entry.id.into_boxed_str(), (offset, length));
            }
            offset += read as u64;
        }
        Ok(Self {
            revision,
            reader,
            lines,
        })
    }
}

fn file_version(path: &Path) -> Option<FileVersion> {
    std::fs::metadata(path)
        .and_then(|metadata| FileVersion::from_metadata(&metadata))
        .ok()
}

/// Read exactly `buffer.len()` bytes at `offset`, without moving a cursor
/// that another read depends on.
fn read_at(file: &File, offset: u64, buffer: &mut [u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buffer, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buffer.len() {
            match file.seek_read(&mut buffer[done..], offset + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                read => done += read,
            }
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, offset, buffer);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Add the provider usage that `entry` records to `totals`.
fn add_usage(totals: &mut Usage, entry: &SessionEntry) {
    match entry {
        SessionEntry::Message {
            message: AgentMessage::Assistant(assistant),
            ..
        } => totals.add(&assistant.usage),
        SessionEntry::Compaction {
            usage: Some(usage), ..
        }
        | SessionEntry::BranchSummary {
            usage: Some(usage), ..
        }
        | SessionEntry::Usage { usage, .. } => totals.add(usage),
        _ => {}
    }
}

/// Slug a working directory the way pi does: `/a/b` -> `--a-b--`.
pub fn cwd_slug(cwd: &Path) -> String {
    let s = cwd.display().to_string().replace(['/', '\\', ':'], "-");
    format!("-{s}-")
}

/// Where sessions are saved: `explicit` (a CLI flag or SDK option), else
/// `KISS_SESSION_DIR`, else the `sessionDir` setting, else the default
/// under the agent directory. A leading `~` is expanded.
pub fn session_dir(explicit: Option<&str>, settings: &crate::Settings) -> PathBuf {
    explicit
        .map(str::to_owned)
        .or_else(|| std::env::var("KISS_SESSION_DIR").ok())
        .or_else(|| settings.session_dir.clone())
        .filter(|path| !path.trim().is_empty())
        .map(|path| kiss_ai::paths::expand_home(&path))
        .unwrap_or_else(default_session_dir)
}

pub fn default_session_dir() -> PathBuf {
    kiss_ai::paths::agent_dir()
        .unwrap_or_else(|| PathBuf::from(".kiss/agent"))
        .join("sessions")
}

#[derive(Debug, Clone)]
pub struct SessionListing {
    pub path: PathBuf,
    pub id: String,
    pub name: Option<String>,
    pub first_message: Option<String>,
    pub cwd: String,
    pub modified: std::time::SystemTime,
    pub entry_count: usize,
}

impl SessionManager {
    // ----- creation -----------------------------------------------------

    pub fn create(cwd: &Path, session_dir: Option<PathBuf>) -> Result<Self> {
        let session_dir = session_dir.unwrap_or_else(default_session_dir);
        let mut manager = Self::in_memory(cwd);
        manager.session_dir = session_dir;
        manager.assign_new_file()?;
        Ok(manager)
    }

    pub fn in_memory(cwd: &Path) -> Self {
        SessionManager {
            header: SessionHeader {
                entry_type: "session".into(),
                version: SESSION_VERSION,
                id: uuid::Uuid::new_v4().to_string(),
                timestamp: iso_now(),
                cwd: cwd.display().to_string(),
                parent_session: None,
                extra: Map::new(),
            },
            entries: Vec::new(),
            index: HashMap::new(),
            usage: Usage::default(),
            reader: None,
            file_end: 0,
            read_ahead: Mutex::new(None),
            revision: None,
            relocation: Mutex::new(None),
            history_held: false,
            leaf_id: None,
            context_revision: 0,
            file: None,
            append_file: None,
            save_error: None,
            save_error_reported: false,
            session_dir: default_session_dir(),
            cwd: cwd.to_path_buf(),
        }
    }

    /// Restore an in-memory session from entries managed by an SDK caller.
    pub fn in_memory_with_entries(cwd: &Path, entries: Vec<SessionEntry>) -> Self {
        let mut manager = Self::in_memory(cwd);
        for entry in entries {
            manager.insert_entry(entry);
        }
        manager.leaf_id = manager.entries.last().map(|slot| slot.id.to_string());
        manager
    }

    /// Open the session at `path` and save the sessions made from it
    /// (`/new`, `/fork`, `/clone`) in `session_dir`. The file can be
    /// outside `session_dir`, as with `kiss --session <path>`.
    pub fn open_in(path: &Path, session_dir: PathBuf) -> Result<Self> {
        let mut manager = Self::open(path)?;
        manager.session_dir = session_dir;
        Ok(manager)
    }

    /// Open the session at `path`. Sessions made from it are saved in the
    /// session folder two levels above the file. Use [`Self::open_in`] when
    /// the configured session folder is known.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("open session {}", path.display()))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let large_line_capacity = reader.get_ref().metadata()?.len().min(16 * 1024 * 1024) as usize;
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                anyhow::bail!(
                    "The session file {} is empty. Select a JSONL session with a session header, or start a new session.",
                    path.display()
                );
            }
            if !line.trim().is_empty() {
                break;
            }
        }
        let mut needs_trailing_newline = !line.ends_with('\n');
        // The byte offset of the next line in the file.
        let mut position = reader.stream_position()?;
        let header: SessionHeader = serde_json::from_str(&line).context("parse session header")?;
        let cwd = PathBuf::from(&header.cwd);
        let mut manager = SessionManager {
            header,
            entries: Vec::new(),
            index: HashMap::new(),
            usage: Usage::default(),
            reader: None,
            file_end: 0,
            read_ahead: Mutex::new(None),
            revision: None,
            relocation: Mutex::new(None),
            history_held: false,
            leaf_id: None,
            context_revision: 0,
            file: Some(path.to_path_buf()),
            append_file: None,
            save_error: None,
            save_error_reported: false,
            session_dir: path
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(default_session_dir),
            cwd,
        };
        let mut all_entries_valid = true;
        loop {
            line.clear();
            // Long records reserve once instead of copying a growing line repeatedly.
            let buffer_capacity = reader.capacity();
            let available = reader.fill_buf()?;
            if available.len() >= buffer_capacity / 2 && !available.contains(&b'\n') {
                line.reserve(large_line_capacity);
            }
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            let offset = position;
            position += read as u64;
            needs_trailing_newline = !line.ends_with('\n');
            if line.trim().is_empty() {
                continue;
            }
            let length = line.trim_end_matches(['\n', '\r']).len();
            match serde_json::from_str::<SessionEntry>(&line) {
                // Loading grows the vector by doubling, the fastest way, and
                // returns the spare capacity once at the end.
                Ok(entry) => {
                    let line = u32::try_from(length).ok().map(|length| (offset, length));
                    manager.push_slot(entry, line);
                }
                Err(err) => {
                    all_entries_valid = false;
                    eprintln!("warning: skipping malformed session line: {err}");
                }
            }
        }
        manager.context_revision = manager.entries.len() as u64;
        if manager.entries.capacity() - manager.entries.len() > manager.entries.len() / 8 {
            manager.entries.shrink_to_fit();
        }
        manager.leaf_id = manager.entries.last().map(|slot| slot.id.to_string());
        if needs_trailing_newline && all_entries_valid {
            let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
            file.write_all(b"\n")?;
            position += 1;
        }
        manager.file_end = position;
        manager.reader = Some(File::open(path)?);
        manager.revision = file_version(path);
        manager.reopen_append_file()?;
        // A caller that shows the history first reads it from memory; the
        // caller releases it afterwards with `release_history`.
        manager.history_held = true;
        Ok(manager)
    }

    pub fn continue_recent(cwd: &Path, session_dir: Option<PathBuf>) -> Result<Self> {
        let dir = session_dir.clone().unwrap_or_else(default_session_dir);
        let listings = Self::list(cwd, &dir)?;
        match listings.first() {
            Some(listing) => Self::open_in(&listing.path, dir),
            None => Self::create(cwd, session_dir),
        }
    }

    pub fn create_sibling(&self) -> Result<Self> {
        self.create_sibling_in(&self.cwd.clone())
    }

    /// A new, empty session for `cwd` stored like this one: in the same
    /// folder when this one is saved, in memory when it is not.
    pub fn create_sibling_in(&self, cwd: &Path) -> Result<Self> {
        if self.is_persisted() {
            Self::create(cwd, Some(self.session_dir.clone()))
        } else {
            let mut manager = Self::in_memory(cwd);
            manager.session_dir = self.session_dir.clone();
            Ok(manager)
        }
    }

    /// Fork the session at `source` into a new session for `cwd`, stored
    /// like this one.
    pub fn fork_like(&self, source: &Path, cwd: &Path) -> Result<Self> {
        let origin = Self::open(source)?;
        let mut manager = self.create_sibling_in(cwd)?;
        manager.adopt(&origin, source)?;
        Ok(manager)
    }

    /// Create a child session in the same working directory and session store.
    pub fn create_child(&self) -> Result<Self> {
        let mut manager = self.create_sibling()?;
        manager.header.parent_session = Some(
            self.file
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| format!("session:{}", self.header.id)),
        );
        Ok(manager)
    }

    /// Fork: copy the source session's entries into a new file for `cwd`.
    pub fn fork_from(source: &Path, cwd: &Path, session_dir: Option<PathBuf>) -> Result<Self> {
        let origin = Self::open(source)?;
        let mut manager = Self::create(cwd, session_dir)?;
        manager.adopt(&origin, source)?;
        Ok(manager)
    }

    /// Take every entry of `origin`, read from `source`, into this new session.
    fn adopt(&mut self, origin: &Self, source: &Path) -> Result<()> {
        self.header.parent_session = Some(source.display().to_string());
        for entry in origin.entries() {
            self.insert_entry(entry?.into_owned());
        }
        self.leaf_id = origin.leaf_id.clone();
        self.rewrite_file()
    }

    /// Copy one active branch into a new session file.
    ///
    /// `through` selects the last entry to inspect. When `include_through` is
    /// false, the new session ends at that entry's parent. This lets an
    /// interactive caller put a selected user message back in the editor.
    pub fn fork_active_branch(&self, through: Option<&str>, include_through: bool) -> Result<Self> {
        if let Some(entry_id) = through
            && !self.has_entry(entry_id)
        {
            anyhow::bail!("unknown entry id {entry_id}");
        }

        let mut branch = self.branch_entries(through)?;
        if !include_through && through.is_some() {
            branch.pop();
        }

        let mut manager = self.create_sibling()?;
        manager.header.parent_session = self.file.as_ref().map(|path| path.display().to_string());
        manager.entries.clear();
        manager.index.clear();
        manager.usage = Usage::default();
        manager.leaf_id = None;
        for entry in branch {
            let entry = entry.into_owned();
            manager.leaf_id = Some(entry.id().to_string());
            manager.insert_entry(entry);
        }
        manager.rewrite_file()?;
        Ok(manager)
    }

    // ----- listing ------------------------------------------------------

    pub fn list(cwd: &Path, session_dir: &Path) -> Result<Vec<SessionListing>> {
        let dir = session_dir.join(cwd_slug(cwd));
        let mut out = Self::list_dir(&dir)?;
        out.sort_by_key(|listing| std::cmp::Reverse(listing.modified));
        Ok(out)
    }

    pub fn list_all(session_dir: &Path) -> Result<Vec<SessionListing>> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(session_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    out.extend(Self::list_dir(&entry.path())?);
                }
            }
        }
        out.sort_by_key(|listing| std::cmp::Reverse(listing.modified));
        Ok(out)
    }

    fn list_dir(dir: &Path) -> Result<Vec<SessionListing>> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(out);
        };
        for file in entries.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(listing) = Self::peek(&path) {
                out.push(listing);
            }
        }
        Ok(out)
    }

    /// Reuse unchanged listing rows. JSONL remains authoritative.
    fn peek(path: &Path) -> Option<SessionListing> {
        let version = FileVersion::from_metadata(&std::fs::metadata(path).ok()?).ok()?;
        let cache = LISTING_CACHE.get_or_init(|| Mutex::new(ListingCache::default()));
        if cfg!(unix)
            && let Ok(cache) = cache.lock()
            && let Some((cached_version, listing)) = cache.rows.get(path)
            && *cached_version == version
        {
            // Unix ctime also invalidates permission changes. Other platforms
            // scan the file until they have an equally strong generation key.
            return Some(listing.clone());
        }
        let mut reader = BufReader::with_capacity(64 * 1024, File::open(path).ok()?);
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if !line.trim().is_empty() {
                break;
            }
        }
        let header: SessionHeader = serde_json::from_str(&line).ok()?;
        let mut name = None;
        let mut first_message = None;
        let mut entry_count = 0usize;
        loop {
            line.clear();
            if reader.read_line(&mut line).ok()? == 0 {
                break;
            }
            if line.trim().is_empty() {
                continue;
            }
            entry_count += 1;
            if name.is_none()
                && line.contains("\"session_info\"")
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["type"] == "session_info"
            {
                name = v["name"].as_str().map(String::from);
            }
            if first_message.is_none()
                && line.contains("\"message\"")
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["type"] == "message"
                && v["message"]["role"] == "user"
            {
                let content = &v["message"]["content"];
                let text = content.as_str().map(String::from).or_else(|| {
                    content
                        .as_array()
                        .and_then(|a| a.iter().find(|b| b["type"] == "text"))
                        .and_then(|b| b["text"].as_str().map(String::from))
                });
                first_message = text.map(|t| t.chars().take(120).collect());
            }
        }
        if entry_count == 0 {
            return None;
        }
        let listing = SessionListing {
            path: path.to_path_buf(),
            id: header.id,
            name,
            first_message,
            cwd: header.cwd,
            modified: version.modified,
            entry_count,
        };
        // A concurrent append or path replacement must not certify a stale row.
        if cfg!(unix)
            && FileVersion::from_metadata(&reader.get_ref().metadata().ok()?).ok()? == version
            && FileVersion::from_metadata(&std::fs::metadata(path).ok()?).ok()? == version
            && let Ok(mut cache) = cache.lock()
        {
            if !cache.rows.contains_key(path) {
                if cache.rows.len() == LISTING_CACHE_LIMIT
                    && let Some(oldest) = cache.order.pop_front()
                {
                    cache.rows.remove(&oldest);
                }
                cache.order.push_back(path.to_path_buf());
            }
            cache
                .rows
                .insert(path.to_path_buf(), (version, listing.clone()));
        }
        Some(listing)
    }

    /// Find a session file by partial UUID across all projects.
    /// A session file named by `reference`: an existing file path, or the
    /// one session in `session_dir` whose id starts with it. No match and
    /// several matches are errors that say what to pass instead.
    pub fn resolve_reference(session_dir: &Path, reference: &str) -> Result<PathBuf> {
        let path = PathBuf::from(reference);
        if path.is_file() {
            return Ok(path);
        }
        let matches = Self::list_all(session_dir)?
            .into_iter()
            .filter(|listing| listing.id.starts_with(reference))
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [listing] => Ok(listing.path.clone()),
            [] => anyhow::bail!(
                "session '{reference}' was not found in {}. Use an existing session ID prefix or a JSONL session file path",
                session_dir.display()
            ),
            _ => anyhow::bail!(
                "session prefix '{reference}' matched more than one session. Use more ID characters or a JSONL session file path"
            ),
        }
    }

    // ----- appends ------------------------------------------------------

    /// An entry id that neither this session nor `pending` (entries about
    /// to be added) uses. Ids are 8 hex digits, as in pi, so a collision is
    /// rare, but it would make a parent id point at two entries.
    fn unused_entry_id(&self, pending: &[SessionEntry]) -> String {
        loop {
            let id = new_entry_id();
            if !self.index.contains_key(&id) && !pending.iter().any(|entry| entry.id() == id) {
                return id;
            }
        }
    }

    fn make_base(&self) -> EntryBase {
        EntryBase {
            id: self.unused_entry_id(&[]),
            parent_id: self.leaf_id.clone(),
            timestamp: iso_now(),
        }
    }

    pub fn append_message(&mut self, message: AgentMessage) -> Result<String> {
        self.append_entry(|base| SessionEntry::Message {
            base,
            message,
            extra: Map::new(),
        })
    }

    pub fn append_messages_with_session_info<I>(&mut self, messages: I, name: &str) -> Result<()>
    where
        I: IntoIterator<Item = AgentMessage>,
    {
        let mut parent_id = self.leaf_id.clone();
        let mut entries = Vec::new();
        for message in messages {
            let entry = SessionEntry::Message {
                base: EntryBase {
                    id: self.unused_entry_id(&entries),
                    parent_id: parent_id.clone(),
                    timestamp: iso_now(),
                },
                message,
                extra: Map::new(),
            };
            parent_id = Some(entry.id().to_string());
            entries.push(entry);
        }
        entries.push(SessionEntry::SessionInfo {
            base: EntryBase {
                id: self.unused_entry_id(&entries),
                parent_id,
                timestamp: iso_now(),
            },
            name: Some(name.to_string()),
            extra: Map::new(),
        });
        self.append_entries(entries)
    }

    /// Add entries to the session. They are part of the live session even
    /// when the file cannot be written: the failure is kept for
    /// `take_save_error`, and the next append rewrites the whole file, so a
    /// partly written line never stays in it. A usage entry does not move the
    /// leaf, so a request that ends during a turn or a tree navigation cannot
    /// change the conversation path.
    fn append_entries(&mut self, entries: Vec<SessionEntry>) -> Result<()> {
        let mut lines = Vec::new();
        let mut lengths = Vec::with_capacity(entries.len());
        // A session without a file needs no lines.
        if self.file.is_some() {
            for entry in &entries {
                let start = lines.len();
                serde_json::to_writer(&mut lines, entry)?;
                lengths.push(lines.len() - start);
                lines.push(b'\n');
            }
        }
        let first = self.entries.len();
        let compacted = entries
            .iter()
            .any(|entry| matches!(entry, SessionEntry::Compaction { .. }));
        for entry in entries {
            if !matches!(entry, SessionEntry::Usage { .. }) {
                self.leaf_id = Some(entry.id().to_string());
            }
            self.insert_entry(entry);
        }
        let written = if self.save_error.is_some() {
            self.rewrite_file()
        } else if lines.is_empty() {
            Ok(())
        } else {
            self.append_lines(&lines).map(|start| {
                if let Some(mut offset) = start {
                    for (slot, length) in self.entries[first..].iter_mut().zip(lengths) {
                        slot.line = u32::try_from(length).ok().map(|length| (offset, length));
                        offset += length as u64 + 1;
                    }
                }
            })
        };
        match written {
            Ok(()) => {
                self.save_error = None;
                self.save_error_reported = false;
            }
            Err(error) => self.save_error = Some(format!("{error:#}")),
        }
        if compacted {
            self.settle();
        }
        Ok(())
    }

    /// The reason the session file is behind, once per failure, for the
    /// owner to report. Later appends retry the write.
    pub fn take_save_error(&mut self) -> Option<String> {
        if self.save_error_reported {
            return None;
        }
        self.save_error_reported = self.save_error.is_some();
        self.save_error.clone()
    }

    pub fn append_model_change(&mut self, provider: &str, model_id: &str) -> Result<String> {
        let (provider, model_id) = (provider.to_string(), model_id.to_string());
        self.append_entry(|base| SessionEntry::ModelChange {
            base,
            provider,
            model_id,
            extra: Map::new(),
        })
    }

    pub fn append_thinking_level_change(&mut self, level: ThinkingLevel) -> Result<String> {
        self.append_entry(|base| SessionEntry::ThinkingLevelChange {
            base,
            thinking_level: level,
            extra: Map::new(),
        })
    }

    pub fn append_usage(
        &mut self,
        kind: &str,
        provider: &str,
        model: &str,
        usage: Usage,
        note: Option<String>,
    ) -> Result<String> {
        let (kind, provider, model) = (kind.to_string(), provider.to_string(), model.to_string());
        self.append_entry(|base| SessionEntry::Usage {
            base,
            kind,
            provider,
            model,
            usage,
            note,
            extra: Map::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_compaction(
        &mut self,
        summary: String,
        tokens_before: u64,
        retained_tail: Vec<AgentMessage>,
        usage: Option<Usage>,
        details: Option<Value>,
    ) -> Result<String> {
        self.append_entry(|base| SessionEntry::Compaction {
            base,
            summary,
            tokens_before,
            first_kept_entry_id: None,
            retained_tail: Some(retained_tail),
            usage,
            details,
            extra: Map::new(),
        })
    }

    pub fn append_session_info(&mut self, name: &str) -> Result<String> {
        let name = name.to_string();
        self.append_entry(|base| SessionEntry::SessionInfo {
            base,
            name: Some(name),
            extra: Map::new(),
        })
    }

    pub fn append_label(&mut self, target_id: &str, label: Option<String>) -> Result<String> {
        let target_id = target_id.to_string();
        self.append_entry(|base| SessionEntry::Label {
            base,
            target_id,
            label,
            extra: Map::new(),
        })
    }

    pub fn append_custom(&mut self, custom_type: &str, data: Option<Value>) -> Result<String> {
        let custom_type = custom_type.to_string();
        self.append_entry(|base| SessionEntry::Custom {
            base,
            custom_type,
            data,
            extra: Map::new(),
        })
    }

    fn append_entry(&mut self, make: impl FnOnce(EntryBase) -> SessionEntry) -> Result<String> {
        let entry = make(self.make_base());
        let id = entry.id().to_string();
        self.append_entries(vec![entry])?;
        Ok(id)
    }

    fn insert_entry(&mut self, entry: SessionEntry) {
        if self.entries.len() == self.entries.capacity() {
            // Doubling a vector of thousands of entries leaves up to half of
            // it empty. Growth by an eighth stays amortized O(1).
            self.entries.reserve_exact((self.entries.len() / 8).max(16));
        }
        self.push_slot(entry, None);
        self.context_revision = self.context_revision.wrapping_add(1);
    }

    fn push_slot(&mut self, entry: SessionEntry, line: Option<(u64, u32)>) {
        add_usage(&mut self.usage, &entry);
        self.index
            .insert(entry.id().to_string(), self.entries.len());
        let (role, has_thinking) = match &entry {
            SessionEntry::Message { message, .. } => (
                Some(MessageRole::of(message)),
                matches!(message, AgentMessage::Assistant(assistant) if assistant.content.iter().any(
                    |block| matches!(block, kiss_ai::ContentBlock::Thinking { thinking, .. } if !thinking.is_empty())
                )),
            ),
            _ => (None, false),
        };
        self.entries.push(Slot {
            id: entry.id().into(),
            parent: entry.parent_id().map(Into::into),
            kind: EntryKind::of(&entry),
            role,
            has_thinking,
            line,
            entry: Some(Box::new(entry)),
        });
    }

    /// The entry at `index`, from memory or from the session file.
    fn load(&self, index: usize) -> Result<Cow<'_, SessionEntry>> {
        let slot = &self.entries[index];
        if let Some(entry) = &slot.entry {
            return Ok(Cow::Borrowed(entry));
        }
        let entry = self.read_entry_line(index, |bytes| {
            serde_json::from_slice::<SessionEntry>(bytes)
                .ok()
                .filter(|entry| entry.id() == &*slot.id)
        })?;
        Ok(Cow::Owned(entry))
    }

    /// The JSON line of an entry that is in the session file. Callers check
    /// that it is the entry and call [`Self::relocate`] when it is not.
    fn line_bytes(&self, index: usize) -> Result<Vec<u8>> {
        let slot = &self.entries[index];
        let relocation = self
            .relocation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(relocation) = relocation.as_ref() {
            let Some(&(offset, length)) = relocation.lines.get(&slot.id) else {
                return Err(self.removed(&slot.id));
            };
            let mut bytes = vec![0; length as usize];
            read_at(&relocation.reader, offset, &mut bytes)
                .with_context(|| self.changed_on_disk(&slot.id))?;
            return Ok(bytes);
        }
        drop(relocation);
        let (Some((offset, length)), Some(reader)) = (slot.line, &self.reader) else {
            anyhow::bail!(
                "KISS has no saved copy of session entry {}. This is a bug in KISS; report it with the session file.",
                slot.id
            );
        };
        let end = offset + u64::from(length);
        let block = self
            .read_ahead
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((start, bytes)) = block.as_ref()
            && *start <= offset
            && end <= start + bytes.len() as u64
        {
            let from = (offset - start) as usize;
            return Ok(bytes[from..from + length as usize].to_vec());
        }
        drop(block);
        // A new block reads the disk: look for a change by another program
        // first, and find the entries again if there was one.
        if self.file.as_deref().and_then(file_version) != self.revision {
            self.relocate()?;
            return self.line_bytes(index);
        }
        const READ_AHEAD: u64 = 256 * 1024;
        let size = (u64::from(length).max(READ_AHEAD))
            .min(self.file_end.saturating_sub(offset).max(u64::from(length)));
        let mut bytes = vec![0; size as usize];
        read_at(reader, offset, &mut bytes).with_context(|| self.changed_on_disk(&slot.id))?;
        let line = bytes[..length as usize].to_vec();
        *self
            .read_ahead
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some((offset, bytes.into_boxed_slice()));
        Ok(line)
    }

    /// Scan the session file again and find each entry by its id, as after
    /// another program changed the file. Later reads use what it found.
    fn relocate(&self) -> Result<()> {
        let path = self
            .file
            .as_deref()
            .context("a session in memory has no file to scan")?;
        let relocation = Relocation::scan(path).with_context(|| {
            format!(
                "KISS could not read the session file {} again after it changed. Restore the file, or open the session again with /resume.",
                path.display()
            )
        })?;
        *self
            .relocation
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(relocation);
        *self
            .read_ahead
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        Ok(())
    }

    /// Take what a scan found into the slots, so entries that this session
    /// appends next are found the usual way. Entries that the scan did not
    /// find have no saved line any more.
    fn adopt_relocation(&mut self) {
        let Some(relocation) = self
            .relocation
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        else {
            return;
        };
        for slot in &mut self.entries {
            slot.line = relocation.lines.get(&slot.id).copied();
        }
        self.file_end = relocation
            .reader
            .metadata()
            .map_or(self.file_end, |metadata| metadata.len());
        self.revision = relocation.revision;
        self.reader = Some(relocation.reader);
    }

    /// Whether a relocation exists that already reflects the file on disk.
    fn relocated_to_current(&self) -> bool {
        let current = self.file.as_deref().and_then(file_version);
        self.relocation
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|relocation| current.is_some() && relocation.revision == current)
    }

    /// Read the line of `index` and parse it with `parse`, which returns
    /// `None` when the line is not this entry. A wrong line makes the file
    /// be scanned again once.
    fn read_entry_line<T>(&self, index: usize, parse: impl Fn(&[u8]) -> Option<T>) -> Result<T> {
        if let Some(value) = parse(&self.line_bytes(index)?) {
            return Ok(value);
        }
        if !self.relocated_to_current() {
            self.relocate()?;
            if let Some(value) = parse(&self.line_bytes(index)?) {
                return Ok(value);
            }
        }
        Err(anyhow::anyhow!(
            self.changed_on_disk(&self.entries[index].id)
        ))
    }

    fn removed(&self, id: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "Session entry {id} is no longer in {}: another program removed it. Restore the file, or open the session again with /resume to use the file as it is now.",
            self.file.as_deref().map_or_else(
                || "the session file".into(),
                |path| path.display().to_string()
            )
        )
    }

    fn changed_on_disk(&self, id: &str) -> String {
        format!(
            "KISS could not read session entry {id} from {}: the file changed or was removed after KISS opened it. Restore the file, or open the session again with /resume to use the file as it is now.",
            self.file.as_deref().map_or_else(
                || "the session file".into(),
                |path| path.display().to_string()
            )
        )
    }

    /// Drop the saved history that the active context does not use from
    /// memory; it is read from the session file when needed. An opened
    /// session keeps it until this call, or until the context changes, so
    /// that showing the restored transcript does not read the file again.
    /// Calls after the first return at once.
    pub fn release_history(&mut self) {
        if self.history_held {
            self.settle();
        }
    }

    /// An entry that the active context or a scan keeps in memory.
    fn resident(&self, index: usize) -> &SessionEntry {
        self.entries[index]
            .entry
            .as_deref()
            .expect("context entries and small entries stay in memory")
    }

    /// Entry indices on the path from `from` (or the leaf) to the root, root
    /// first.
    fn branch_indices(&self, from: Option<&str>) -> Vec<usize> {
        let mut out = Vec::new();
        let mut cursor = from.or(self.leaf_id.as_deref());
        while let Some(index) = cursor.and_then(|id| self.index.get(id).copied()) {
            out.push(index);
            cursor = self.entries[index].parent.as_deref();
        }
        out.reverse();
        out
    }

    /// Indices of the active context: the active path, from the latest
    /// compaction on (with the kept entries of a legacy compaction).
    fn context_indices<'a>(
        &'a self,
        load: impl Fn(usize) -> Result<Cow<'a, SessionEntry>>,
    ) -> Result<Vec<usize>> {
        let path = self.branch_indices(None);
        let Some(position) = path
            .iter()
            .rposition(|&index| self.entries[index].kind == EntryKind::Compaction)
        else {
            return Ok(path);
        };
        let compaction = load(path[position])?;
        let SessionEntry::Compaction {
            retained_tail,
            first_kept_entry_id,
            ..
        } = &*compaction
        else {
            unreachable!("the slot kind is compaction");
        };
        let mut out = vec![path[position]];
        if retained_tail.is_none()
            && let Some(first_kept) = first_kept_entry_id
            && let Some(start) = path
                .iter()
                .position(|&index| &*self.entries[index].id == first_kept.as_str())
        {
            out.extend(&path[start..position]);
        }
        out.extend(&path[position + 1..]);
        Ok(out)
    }

    /// Drop from memory the saved entries that the active context does not
    /// use. Call it after the context can have become smaller.
    fn settle(&mut self) {
        self.adopt_relocation();
        self.history_held = false;
        if self.reader.is_none() {
            return;
        }
        let Ok(live) = self.context_indices(|index| self.load(index)) else {
            return;
        };
        let live: HashSet<usize> = live.into_iter().collect();
        for (index, slot) in self.entries.iter_mut().enumerate() {
            if slot.line.is_some() && !slot.kind.stays_resident() && !live.contains(&index) {
                slot.entry = None;
            }
        }
    }

    /// Append `lines` to the session file. Returns the offset of the first
    /// line, or `None` for a session in memory.
    fn append_lines(&mut self, lines: &[u8]) -> Result<Option<u64>> {
        if self.file.is_none() {
            return Ok(None);
        }
        self.adopt_relocation();
        if self.append_file.is_none() {
            let path = self.file.as_ref().expect("a persisted session has a path");
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let is_new = !path.exists();
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
            if is_new {
                let header = serde_json::to_string(&self.header)?;
                writeln!(file, "{header}")?;
                self.file_end = header.len() as u64 + 1;
            }
            if self.reader.is_none() {
                self.reader = Some(File::open(path)?);
                self.revision = file_version(path);
            }
            self.append_file = Some(file);
        }
        // A change by another program since this session last saw the file
        // must stay visible after this session's own append. A replaced
        // file needs a new handle, or the lines go to the old one.
        let on_disk = self.file.as_deref().and_then(file_version);
        let changed = on_disk != self.revision;
        let handle = self
            .append_file
            .as_ref()
            .and_then(|file| file.metadata().ok())
            .and_then(|metadata| FileVersion::from_metadata(&metadata).ok());
        if on_disk.is_some() && handle != on_disk {
            self.reopen_append_file()?;
        }
        let file = self
            .append_file
            .as_mut()
            .expect("a persisted session has an append file");
        file.write_all(lines)?;
        file.flush()?;
        file.sync_data()?;
        // Another process can append to the same file, so the offset comes
        // from the file, not from what this session wrote before.
        let end = file.stream_position()?;
        self.file_end = end;
        if !changed {
            self.revision = self.file.as_deref().and_then(file_version);
        }
        Ok(Some(end - lines.len() as u64))
    }

    fn reopen_append_file(&mut self) -> Result<()> {
        self.append_file = match &self.file {
            Some(path) => Some(std::fs::OpenOptions::new().append(true).open(path)?),
            None => None,
        };
        Ok(())
    }

    fn assign_new_file(&mut self) -> Result<()> {
        let dir = self.session_dir.join(cwd_slug(&self.cwd));
        let stamp = jiff::Timestamp::now().strftime("%Y-%m-%d-%H-%M-%S");
        let path = dir.join(format!("{stamp}_{}.jsonl", self.header.id));
        self.file = Some(path);
        Ok(())
    }

    /// Rewrite the whole file (header + entries). Used at creation and fork.
    fn rewrite_file(&mut self) -> Result<()> {
        let Some(path) = self.file.clone() else {
            return Ok(());
        };
        if self.entries.is_empty() && !path.exists() {
            return Ok(());
        }
        self.append_file = None;
        let mut out = serde_json::to_string(&self.header)?.into_bytes();
        out.push(b'\n');
        // Entries that are not in memory are copied as their saved lines.
        let mut lines = Vec::with_capacity(self.entries.len());
        for index in 0..self.entries.len() {
            let start = out.len();
            match &self.entries[index].entry {
                Some(entry) => serde_json::to_writer(&mut out, entry)?,
                None => {
                    // Copy a saved line only when it is still this entry.
                    #[derive(serde::Deserialize)]
                    struct Id {
                        id: String,
                    }
                    let slot = &self.entries[index];
                    let bytes = self.read_entry_line(index, |bytes| {
                        serde_json::from_slice::<Id>(bytes)
                            .ok()
                            .filter(|line| line.id == *slot.id)
                            .map(|_| bytes.to_vec())
                    })?;
                    out.extend(bytes);
                }
            }
            lines.push((start as u64, u32::try_from(out.len() - start).ok()));
            out.push(b'\n');
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let parent = path
            .parent()
            .context("session file has no parent directory")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&out)?;
        temporary.as_file().sync_all()?;
        // Windows cannot rename over a file that this process holds open,
        // and a relocation holds a handle of its own. A later read scans
        // the file again if the rename fails.
        self.reader = None;
        *self
            .relocation
            .get_mut()
            .unwrap_or_else(|error| error.into_inner()) = None;
        let persisted = temporary.persist(&path).map_err(|error| error.error);
        if let Err(error) = persisted {
            self.reader = File::open(&path).ok();
            return Err(error.into());
        }
        for (slot, (offset, length)) in self.entries.iter_mut().zip(lines) {
            slot.line = length.map(|length| (offset, length));
        }
        self.file_end = out.len() as u64;
        self.revision = file_version(&path);
        *self
            .read_ahead
            .get_mut()
            .unwrap_or_else(|error| error.into_inner()) = None;
        self.reader = Some(File::open(&path)?);
        self.reopen_append_file()?;
        // Hold what is in memory until the caller has shown it, as after open.
        self.history_held = true;
        Ok(())
    }

    // ----- tree ---------------------------------------------------------

    /// The entry with `id`. Entries outside the active context of a saved
    /// session are read from its file, which can fail.
    pub fn get_entry(&self, id: &str) -> Result<Option<Cow<'_, SessionEntry>>> {
        self.index
            .get(id)
            .map(|&index| self.load(index))
            .transpose()
    }

    /// The message of a message entry. For history on disk this parses only
    /// the message, which is faster than reading the whole entry.
    pub fn message(&self, id: &str) -> Result<Option<Cow<'_, AgentMessage>>> {
        let Some(&index) = self.index.get(id) else {
            return Ok(None);
        };
        let slot = &self.entries[index];
        if slot.kind != EntryKind::Message {
            return Ok(None);
        }
        if let Some(entry) = &slot.entry {
            return Ok(match &**entry {
                SessionEntry::Message { message, .. } => Some(Cow::Borrowed(message)),
                _ => None,
            });
        }
        #[derive(serde::Deserialize)]
        struct MessageLine {
            id: String,
            message: AgentMessage,
        }
        let line = self.read_entry_line(index, |bytes| {
            serde_json::from_slice::<MessageLine>(bytes)
                .ok()
                .filter(|line| line.id == *slot.id)
        })?;
        Ok(Some(Cow::Owned(line.message)))
    }

    pub fn has_entry(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// The entry at `index` in file order.
    pub fn entry_at(&self, index: usize) -> Result<Option<Cow<'_, SessionEntry>>> {
        (index < self.entries.len())
            .then(|| self.load(index))
            .transpose()
    }

    /// Every entry in file order. Saved history is read from the file one
    /// entry at a time.
    pub fn entries(&self) -> impl Iterator<Item = Result<Cow<'_, SessionEntry>>> + '_ {
        (0..self.entries.len()).map(|index| self.load(index))
    }

    /// Entry ids in file order.
    pub fn entry_ids(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.iter().map(|slot| &*slot.id)
    }

    pub fn leaf_id(&self) -> Option<&str> {
        self.leaf_id.as_deref()
    }

    /// Monotonic value for cache invalidation after context or tree changes.
    pub fn context_revision(&self) -> u64 {
        self.context_revision
    }

    /// Move the leaf to an earlier entry (in-place branching).
    pub fn branch(&mut self, entry_id: &str) -> Result<()> {
        if !self.has_entry(entry_id) {
            anyhow::bail!("unknown entry id {entry_id}");
        }
        let old_leaf = self.leaf_id.replace(entry_id.to_string());
        // The new context must be in memory before the leaf moves.
        let loaded = self
            .context_indices(|index| self.load(index))
            .and_then(|live| {
                live.into_iter()
                    .filter(|&index| self.entries[index].entry.is_none())
                    .map(|index| Ok((index, self.load(index)?.into_owned())))
                    .collect::<Result<Vec<_>>>()
            });
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                self.leaf_id = old_leaf;
                return Err(error);
            }
        };
        for (index, entry) in loaded {
            self.entries[index].entry = Some(Box::new(entry));
        }
        self.settle();
        self.context_revision = self.context_revision.wrapping_add(1);
        Ok(())
    }

    /// Reset the leaf to before any entries.
    pub fn reset_leaf(&mut self) {
        self.leaf_id = None;
        self.settle();
        self.context_revision = self.context_revision.wrapping_add(1);
    }

    /// Branch to `entry_id` and record a summary of the abandoned path.
    pub fn branch_with_summary(
        &mut self,
        entry_id: Option<&str>,
        from_id: &str,
        summary: String,
        usage: Option<Usage>,
        details: Option<Value>,
    ) -> Result<String> {
        if let Some(entry_id) = entry_id {
            self.branch(entry_id)?;
        } else {
            self.reset_leaf();
        }
        let from_id = from_id.to_string();
        self.append_entry(|base| SessionEntry::BranchSummary {
            base,
            from_id,
            summary,
            usage,
            details,
            extra: Map::new(),
        })
    }

    pub fn children(&self, parent_id: Option<&str>) -> Result<Vec<Cow<'_, SessionEntry>>> {
        (0..self.entries.len())
            .filter(|&index| self.entries[index].parent.as_deref() == parent_id)
            .map(|index| self.load(index))
            .collect()
    }

    /// Walk leaf -> root. Returns entries in root-first order.
    pub fn branch_entries(&self, from: Option<&str>) -> Result<Vec<Cow<'_, SessionEntry>>> {
        self.branch_indices(from)
            .into_iter()
            .map(|index| self.load(index))
            .collect()
    }

    /// What is known about each entry on the path from `from` (or the leaf)
    /// to the root without reading it, root first.
    pub fn branch_info(&self, from: Option<&str>) -> Vec<EntryInfo<'_>> {
        self.branch_indices(from)
            .into_iter()
            .map(|index| self.info(index))
            .collect()
    }

    /// What is known about every entry without reading it, in file order.
    pub fn entry_infos(&self) -> impl Iterator<Item = EntryInfo<'_>> + '_ {
        (0..self.entries.len()).map(|index| self.info(index))
    }

    fn info(&self, index: usize) -> EntryInfo<'_> {
        let slot = &self.entries[index];
        EntryInfo {
            id: &slot.id,
            kind: slot.kind,
            role: slot.role,
            has_thinking: slot.has_thinking,
        }
    }

    /// Entry ids on the path from `from` (or the leaf) to the root, root first.
    pub fn branch_ids(&self, from: Option<&str>) -> Vec<&str> {
        self.branch_indices(from)
            .into_iter()
            .map(|index| &*self.entries[index].id)
            .collect()
    }

    /// LLM messages on one branch after an optional common ancestor.
    pub fn branch_messages_after(
        &self,
        from: &str,
        ancestor: Option<&str>,
    ) -> Result<Vec<AgentMessage>> {
        let path = self.branch_entries(Some(from))?;
        let start = ancestor
            .and_then(|ancestor| path.iter().position(|entry| entry.id() == ancestor))
            .map_or(0, |position| position + 1);
        let mut messages = Vec::new();
        for entry in &path[start..] {
            match &**entry {
                SessionEntry::Message { message, .. } => messages.push(message.clone()),
                SessionEntry::Compaction {
                    summary,
                    tokens_before,
                    base,
                    ..
                } => messages.push(AgentMessage::CompactionSummary(CompactionSummaryMessage {
                    summary: summary.clone(),
                    tokens_before: *tokens_before,
                    timestamp: base
                        .timestamp
                        .parse::<jiff::Timestamp>()
                        .map(|time| time.as_millisecond())
                        .unwrap_or_else(|_| kiss_ai::now_ms()),
                })),
                SessionEntry::BranchSummary {
                    summary,
                    from_id,
                    base,
                    ..
                } => messages.push(AgentMessage::BranchSummary(BranchSummaryMessage {
                    summary: summary.clone(),
                    from_id: from_id.clone(),
                    timestamp: base
                        .timestamp
                        .parse::<jiff::Timestamp>()
                        .map(|time| time.as_millisecond())
                        .unwrap_or_else(|_| kiss_ai::now_ms()),
                })),
                SessionEntry::CustomMessage {
                    custom_type,
                    content,
                    display,
                    details,
                    base,
                    ..
                } => messages.push(AgentMessage::Custom(CustomMessage {
                    custom_type: custom_type.clone(),
                    content: content.clone(),
                    display: *display,
                    details: details.clone(),
                    timestamp: base
                        .timestamp
                        .parse::<jiff::Timestamp>()
                        .map(|time| time.as_millisecond())
                        .unwrap_or_else(|_| kiss_ai::now_ms()),
                })),
                _ => {}
            }
        }
        Ok(messages)
    }

    /// Latest session name on the active path.
    pub fn session_name(&self) -> Option<String> {
        // The footer asks in every frame, and most sessions have no name.
        if !self
            .entries
            .iter()
            .any(|entry| entry.kind == EntryKind::SessionInfo)
        {
            return None;
        }
        self.branch_indices(None)
            .into_iter()
            .rev()
            .filter(|&index| self.entries[index].kind == EntryKind::SessionInfo)
            .find_map(|index| match self.resident(index) {
                SessionEntry::SessionInfo { name, .. } => name.clone(),
                _ => None,
            })
    }

    pub fn label_of(&self, target: &str) -> Option<String> {
        // Labels apply tree-wide. Last write wins.
        (0..self.entries.len())
            .rev()
            .filter(|&index| self.entries[index].kind == EntryKind::Label)
            .find_map(|index| match self.resident(index) {
                SessionEntry::Label {
                    target_id, label, ..
                } if target_id == target => Some(label.clone()),
                _ => None,
            })
            .flatten()
    }

    // ----- context building --------------------------------------------

    /// When the latest compaction on the active branch ran, in milliseconds.
    /// Replies from before it report usage for the history it replaced.
    pub(crate) fn latest_compaction_ms(&self) -> Option<i64> {
        self.branch_indices(None)
            .into_iter()
            .rev()
            .find(|&index| self.entries[index].kind == EntryKind::Compaction)
            .and_then(|index| match self.resident(index) {
                SessionEntry::Compaction { base, .. } => Some(entry_timestamp(base)),
                _ => None,
            })
    }

    /// Active-branch entries with compaction applied: on a compaction with a
    /// retained tail, the checkpoint replaces everything before it.
    pub fn build_context_entries(&self) -> Vec<&SessionEntry> {
        self.context_indices(|index| Ok(Cow::Borrowed(self.resident(index))))
            .expect("resident entries do not fail to load")
            .into_iter()
            .map(|index| self.resident(index))
            .collect()
    }

    /// Saved model and thinking level on the full active branch.
    pub fn session_settings(&self) -> (Option<(String, String)>, Option<ThinkingLevel>) {
        // Model/thinking come from the full active path.
        let mut model: Option<(String, String)> = None;
        let mut thinking: Option<ThinkingLevel> = None;
        for index in self.branch_indices(None) {
            if !matches!(
                self.entries[index].kind,
                EntryKind::ModelChange | EntryKind::ThinkingLevelChange
            ) {
                continue;
            }
            match self.resident(index) {
                SessionEntry::ModelChange {
                    provider, model_id, ..
                } => {
                    model = Some((provider.clone(), model_id.clone()));
                }
                SessionEntry::ThinkingLevelChange { thinking_level, .. } => {
                    thinking = Some(*thinking_level)
                }
                _ => {}
            }
        }

        (model, thinking)
    }

    /// Count active context messages without copying their content.
    pub fn context_message_count(&self) -> usize {
        self.build_context_entries()
            .iter()
            .map(|entry| match entry {
                SessionEntry::Message { .. }
                | SessionEntry::BranchSummary { .. }
                | SessionEntry::CustomMessage { .. } => 1,
                SessionEntry::Compaction {
                    summary,
                    retained_tail,
                    ..
                } => usize::from(!summary.is_empty()) + retained_tail.as_ref().map_or(0, Vec::len),
                _ => 0,
            })
            .sum()
    }

    /// Messages, model and thinking level for the next model call.
    pub fn build_session_context(&self) -> SessionContext {
        let (model, thinking_level) = self.session_settings();
        SessionContext {
            messages: self.context_messages().map(Cow::into_owned).collect(),
            model,
            thinking_level,
        }
    }

    pub(crate) fn context_messages(
        &self,
    ) -> impl DoubleEndedIterator<Item = Cow<'_, AgentMessage>> {
        self.build_context_entries().into_iter().flat_map(|entry| {
            let message = match entry {
                SessionEntry::Message { message, .. } => Some(Cow::Borrowed(message)),
                SessionEntry::Compaction {
                    summary,
                    tokens_before,
                    base,
                    ..
                } if !summary.is_empty() => Some(Cow::Owned(AgentMessage::CompactionSummary(
                    CompactionSummaryMessage {
                        summary: summary.clone(),
                        tokens_before: *tokens_before,
                        timestamp: entry_timestamp(base),
                    },
                ))),
                _ => context_message_from_entry(entry).map(Cow::Owned),
            };
            let tail = match entry {
                SessionEntry::Compaction { retained_tail, .. } => {
                    retained_tail.as_deref().unwrap_or(&[])
                }
                _ => &[],
            };
            message.into_iter().chain(tail.iter().map(Cow::Borrowed))
        })
    }

    /// Restore provider-native OpenAI history from the latest compaction on
    /// the active branch. Completed turns from another model are excluded.
    pub fn build_openai_compaction_context(
        &self,
        model: &Model,
    ) -> Option<OpenAICompactionContext> {
        let path: Vec<&SessionEntry> = self
            .context_indices(|index| Ok(Cow::Borrowed(self.resident(index))))
            .expect("resident entries do not fail to load")
            .into_iter()
            .map(|index| self.resident(index))
            .collect();
        let compaction_pos = path
            .iter()
            .rposition(|entry| matches!(entry, SessionEntry::Compaction { .. }))?;
        let SessionEntry::Compaction {
            details: Some(details),
            ..
        } = path[compaction_pos]
        else {
            return None;
        };
        let remote = details.get("remoteCompaction")?.as_object()?;
        if remote.get("version")?.as_u64()? != 2
            || remote.get("provider")?.as_str()? != "openai-responses-compaction"
            || remote.get("modelKey")?.as_str()?
                != kiss_ai::api::openai_compaction::model_key(model)
        {
            return None;
        }
        let replacement_history = remote
            .get("replacementHistory")?
            .as_array()?
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str).is_some())
            .cloned()
            .collect::<Vec<_>>();
        if replacement_history.is_empty()
            || !replacement_history
                .iter()
                .any(|item| item["type"] == "compaction")
        {
            return None;
        }

        let mut messages = Vec::new();
        let mut pending = Vec::new();
        for entry in &path[compaction_pos + 1..] {
            let Some(message) = context_message_from_entry(entry) else {
                continue;
            };
            match &message {
                AgentMessage::Assistant(assistant) => {
                    if assistant.provider == model.provider && assistant.model == model.id {
                        messages.append(&mut pending);
                        messages.push(message);
                    } else {
                        pending.clear();
                    }
                }
                _ => pending.push(message),
            }
        }
        // Pending messages are the current unfinished turn. They have not yet
        // received an assistant completion from a possibly different model.
        messages.append(&mut pending);
        Some(OpenAICompactionContext {
            replacement_history,
            messages,
        })
    }

    // ----- info ---------------------------------------------------------

    pub fn header(&self) -> &SessionHeader {
        &self.header
    }

    pub fn session_id(&self) -> &str {
        &self.header.id
    }

    pub fn session_file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The stored working directory of a saved session, when that folder no
    /// longer exists (for example after the project folder was renamed).
    pub fn missing_cwd(&self) -> Option<&Path> {
        (self.file.is_some() && !self.cwd.as_os_str().is_empty() && !self.cwd.exists())
            .then_some(self.cwd.as_path())
    }

    /// Run this session in `cwd` without changing the stored working
    /// directory, so the next open asks again. Use [`Self::fork_from`] to
    /// move the session to `cwd` for good.
    pub fn continue_in(&mut self, cwd: &Path) {
        self.cwd = cwd.to_path_buf();
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn is_persisted(&self) -> bool {
        self.file.is_some()
    }

    /// Sum every provider operation recorded in this append-only session.
    pub fn usage_totals(&self) -> Usage {
        self.usage
    }

    /// Serialize the full append-only session file format.
    pub fn to_jsonl(&self) -> Result<String> {
        let mut output = serde_json::to_string(&self.header)?;
        output.push('\n');
        for entry in self.entries() {
            output.push_str(&serde_json::to_string(&entry?)?);
            output.push('\n');
        }
        Ok(output)
    }
}

/// The role of a message entry, known without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
    ToolResult,
    BashExecution,
    Custom,
    BranchSummary,
    CompactionSummary,
}

impl MessageRole {
    fn of(message: &AgentMessage) -> Self {
        match message {
            AgentMessage::User(_) => Self::User,
            AgentMessage::Assistant(_) => Self::Assistant,
            AgentMessage::ToolResult(_) => Self::ToolResult,
            AgentMessage::BashExecution(_) => Self::BashExecution,
            AgentMessage::Custom(_) => Self::Custom,
            AgentMessage::BranchSummary(_) => Self::BranchSummary,
            AgentMessage::CompactionSummary(_) => Self::CompactionSummary,
        }
    }
}

/// An entry as far as the session knows it without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryInfo<'a> {
    pub id: &'a str,
    pub kind: EntryKind,
    /// The role of a message entry.
    pub role: Option<MessageRole>,
    /// Whether an assistant message has non-empty thinking text.
    pub has_thinking: bool,
}

#[derive(Debug, Clone)]
pub struct SessionContext {
    pub messages: Vec<AgentMessage>,
    pub model: Option<(String, String)>,
    pub thinking_level: Option<ThinkingLevel>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenAICompactionContext {
    pub replacement_history: Vec<Value>,
    pub messages: Vec<AgentMessage>,
}

fn context_message_from_entry(entry: &SessionEntry) -> Option<AgentMessage> {
    match entry {
        SessionEntry::Message { message, .. } => Some(message.clone()),
        SessionEntry::BranchSummary {
            summary,
            from_id,
            base,
            ..
        } => Some(AgentMessage::BranchSummary(BranchSummaryMessage {
            summary: summary.clone(),
            from_id: from_id.clone(),
            timestamp: entry_timestamp(base),
        })),
        SessionEntry::CustomMessage {
            custom_type,
            content,
            display,
            details,
            base,
            ..
        } => Some(AgentMessage::Custom(CustomMessage {
            custom_type: custom_type.clone(),
            content: content.clone(),
            display: *display,
            details: details.clone(),
            timestamp: entry_timestamp(base),
        })),
        _ => None,
    }
}

fn entry_timestamp(base: &EntryBase) -> i64 {
    base.timestamp
        .parse::<jiff::Timestamp>()
        .map(|time| time.as_millisecond())
        .unwrap_or_else(|_| kiss_ai::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiss_ai::{AssistantMessage, ContentBlock, ModelCost, StopReason};
    use std::collections::BTreeMap;

    fn manager() -> SessionManager {
        SessionManager::in_memory(Path::new("/tmp/project"))
    }

    fn openai_model() -> Model {
        Model {
            id: "gpt-test".into(),
            name: "GPT test".into(),
            api: "openai-responses".into(),
            provider: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            reasoning: true,
            input: vec!["text".into()],
            cost: ModelCost::default(),
            prompt_cache: None,
            context_window: 100_000,
            max_tokens: 1_000,
            compat: None,
            thinking_level_map: BTreeMap::new(),
            headers: BTreeMap::new(),
            sampling_params: Default::default(),
            sampling_params_by_thinking_level: Default::default(),
        }
    }

    fn assistant(provider: &str, model: &str, text: &str) -> AgentMessage {
        let mut message = AssistantMessage::empty("openai-responses", provider, model);
        message.content.push(ContentBlock::text(text));
        message.stop_reason = StopReason::Stop;
        AgentMessage::Assistant(message)
    }

    /// How many entries are in memory; the rest are read from the file.
    fn resident_entries(manager: &SessionManager) -> usize {
        manager
            .entries
            .iter()
            .filter(|slot| slot.entry.is_some())
            .count()
    }

    /// Everything a caller can observe through the public API, so a paged
    /// session can be compared with a resident one.
    fn observable(manager: &SessionManager) -> Value {
        serde_json::json!({
            "context": manager.build_session_context().messages,
            "contextEntries": manager.build_context_entries(),
            "count": manager.context_message_count(),
            "settings": format!("{:?}", manager.session_settings()),
            "name": manager.session_name(),
            "usage": manager.usage_totals(),
            "branch": manager.branch_entries(None).unwrap(),
            "entries": manager.entries().collect::<Result<Vec<_>>>().unwrap(),
            "leaf": manager.leaf_id(),
            "compacted": manager.latest_compaction_ms(),
        })
    }

    /// A saved session pages its history out; every observable result must
    /// stay the same as for the same entries kept in memory, through
    /// appends, compactions, branches, summaries, labels, reopening,
    /// forking, and a rewrite after a failed write.
    #[test]
    fn paged_sessions_match_resident_sessions() {
        let mut paged_somewhere = false;
        for seed in 1..=12_u64 {
            let dir = tempfile::tempdir().unwrap();
            let mut paged =
                SessionManager::create(Path::new("/work"), Some(dir.path().to_path_buf())).unwrap();
            let mut seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut next = move |bound: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % bound as u64) as usize
            };
            for step in 0..120 {
                let ids: Vec<String> = paged.entry_ids().map(str::to_string).collect();
                match next(12) {
                    0..=3 => {
                        paged
                            .append_message(AgentMessage::user(format!("question {step}")))
                            .unwrap();
                    }
                    4 | 5 => {
                        let mut message =
                            AssistantMessage::empty("anthropic-messages", "anthropic", "m");
                        message.content.push(ContentBlock::Thinking {
                            thinking: format!("plan {step}"),
                            thinking_signature: None,
                            redacted: false,
                        });
                        message
                            .content
                            .push(ContentBlock::text(format!("answer {step}")));
                        message.usage.input = step as u64;
                        message.usage.cost.total = step as f64 / 7.0;
                        paged
                            .append_message(AgentMessage::Assistant(message))
                            .unwrap();
                    }
                    6 => {
                        let tail = paged
                            .build_session_context()
                            .messages
                            .into_iter()
                            .rev()
                            .take(2)
                            .rev()
                            .collect();
                        paged
                            .append_compaction(format!("summary {step}"), 10, tail, None, None)
                            .unwrap();
                    }
                    7 if !ids.is_empty() => paged.branch(&ids[next(ids.len())]).unwrap(),
                    8 if !ids.is_empty() => {
                        let from = paged.leaf_id().unwrap_or(&ids[0]).to_string();
                        let target = (next(3) > 0).then(|| ids[next(ids.len())].clone());
                        paged
                            .branch_with_summary(
                                target.as_deref(),
                                &from,
                                "left".into(),
                                None,
                                None,
                            )
                            .unwrap();
                    }
                    9 if !ids.is_empty() => {
                        paged
                            .append_label(&ids[next(ids.len())], Some(format!("label {step}")))
                            .unwrap();
                        paged.append_session_info(&format!("name {step}")).unwrap();
                    }
                    10 if !ids.is_empty() => {
                        let leaf = paged.leaf_id().map(str::to_string);
                        paged = SessionManager::open(paged.session_file().unwrap()).unwrap();
                        if next(2) == 0 {
                            paged.release_history();
                        }
                        // A reopened session continues from its last entry.
                        if let Some(leaf) = leaf {
                            paged.branch(&leaf).unwrap();
                        }
                    }
                    11 if next(4) == 0 => {
                        paged = paged.fork_active_branch(None, true).unwrap();
                    }
                    11 => {
                        // A failed write makes the next append rewrite the file.
                        paged.save_error = Some("injected".into());
                        paged
                            .append_message(AgentMessage::user(format!("after failure {step}")))
                            .unwrap();
                        assert!(paged.save_error.is_none());
                    }
                    _ => {}
                }
                paged_somewhere |= resident_entries(&paged) < paged.entry_count();
                let entries: Vec<SessionEntry> = paged
                    .entries()
                    .map(|entry| entry.unwrap().into_owned())
                    .collect();
                let mut resident =
                    SessionManager::in_memory_with_entries(Path::new("/work"), entries);
                match paged.leaf_id() {
                    Some(leaf) => resident.branch(leaf).unwrap(),
                    None => resident.reset_leaf(),
                }
                assert_eq!(observable(&paged), observable(&resident), "step {step}");
                // The file holds exactly the session, entry for entry.
                if paged.entry_count() > 0 {
                    assert_eq!(
                        paged.to_jsonl().unwrap(),
                        std::fs::read_to_string(paged.session_file().unwrap()).unwrap(),
                        "step {step}"
                    );
                }
            }
        }
        assert!(paged_somewhere, "no entry ever left memory");
    }

    #[test]
    fn compacted_history_leaves_memory_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager =
            SessionManager::create(Path::new("/work"), Some(dir.path().to_path_buf())).unwrap();
        let mut first = String::new();
        for index in 0..100 {
            let id = manager
                .append_message(AgentMessage::user(format!("old work {index}")))
                .unwrap();
            if index == 0 {
                first = id;
            }
        }
        manager
            .append_compaction("done".into(), 1, Vec::new(), None, None)
            .unwrap();
        manager.append_message(AgentMessage::user("new")).unwrap();
        assert_eq!(manager.entry_count(), 102);
        assert_eq!(resident_entries(&manager), 2, "only the context stays");
        let mut reopened = SessionManager::open(manager.session_file().unwrap()).unwrap();
        assert_eq!(
            resident_entries(&reopened),
            102,
            "an opened session holds history"
        );
        reopened.release_history();
        assert_eq!(resident_entries(&reopened), 2);
        let entry = reopened.get_entry(&first).unwrap().unwrap();
        assert!(matches!(
            &*entry,
            SessionEntry::Message { message: AgentMessage::User(user), .. }
                if user.content.as_text() == "old work 0"
        ));
        assert_eq!(reopened.context_message_count(), 2);
    }

    #[test]
    fn a_legacy_compaction_keeps_its_kept_entries_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.jsonl");
        let message = |id: &str, parent: Option<&str>, text: &str| {
            serde_json::json!({"type": "message", "id": id, "parentId": parent,
                "timestamp": "2026-01-01T00:00:00Z",
                "message": {"role": "user", "content": text, "timestamp": 0}})
            .to_string()
        };
        let lines = [
            serde_json::json!({"type": "session", "version": 3, "id": "s",
                "timestamp": "2026-01-01T00:00:00Z", "cwd": "/work"})
            .to_string(),
            message("a", None, "dropped"),
            message("b", Some("a"), "kept"),
            serde_json::json!({"type": "compaction", "id": "c", "parentId": "b",
                "timestamp": "2026-01-01T00:00:00Z", "summary": "earlier",
                "tokensBefore": 1, "firstKeptEntryId": "b"})
            .to_string(),
            message("d", Some("c"), "after"),
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut manager = SessionManager::open(&path).unwrap();
        manager.release_history();
        assert_eq!(resident_entries(&manager), 3, "b, c, and d stay in memory");
        let texts: Vec<String> = manager
            .build_session_context()
            .messages
            .iter()
            .filter_map(|message| match message {
                AgentMessage::User(user) => Some(user.content.as_text()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["kept", "after"]);
        assert!(matches!(
            manager.get_entry("a").unwrap().as_deref(),
            Some(SessionEntry::Message { .. })
        ));
    }

    /// Two processes can append to one session file (for example two
    /// terminals that continue it). Each must find its own lines.
    #[test]
    fn appends_from_another_process_do_not_move_saved_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut first =
            SessionManager::create(Path::new("/work"), Some(dir.path().to_path_buf())).unwrap();
        first.append_message(AgentMessage::user("start")).unwrap();
        let mut second = SessionManager::open(first.session_file().unwrap()).unwrap();
        second.release_history();
        let mut mine = Vec::new();
        for index in 0..20 {
            mine.push(
                first
                    .append_message(AgentMessage::user(format!("first {index}")))
                    .unwrap(),
            );
            second
                .append_message(AgentMessage::user(format!(
                    "second {index} {}",
                    "x".repeat(index)
                )))
                .unwrap();
        }
        first
            .append_compaction("done".into(), 1, Vec::new(), None, None)
            .unwrap();
        assert!(resident_entries(&first) < first.entry_count());
        for (index, id) in mine.iter().enumerate() {
            let entry = first.get_entry(id).unwrap().unwrap();
            assert!(matches!(
                &*entry,
                SessionEntry::Message { message: AgentMessage::User(user), .. }
                    if user.content.as_text() == format!("first {index}")
            ));
        }
        // A rewrite after a failed write copies the right lines. Windows
        // cannot replace a file that another process holds open, so the
        // other process ends first. The scan after its appends holds a
        // handle too, which the rewrite must close before it renames.
        assert!(first.relocation.lock().unwrap().is_some());
        drop(second);
        first.save_error = Some("injected".into());
        first.append_message(AgentMessage::user("after")).unwrap();
        assert!(first.save_error.is_none());
        let reopened = SessionManager::open(first.session_file().unwrap()).unwrap();
        assert_eq!(reopened.to_jsonl().unwrap(), first.to_jsonl().unwrap());
    }

    /// Another program can rewrite the session file, for example with
    /// other formatting or extra lines. Saved history is found again by id
    /// and read from the new file, as Codex reloads a changed rollout.
    #[test]
    fn a_rewritten_session_file_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager =
            SessionManager::create(Path::new("/work"), Some(dir.path().to_path_buf())).unwrap();
        let mut ids = Vec::new();
        for index in 0..30 {
            ids.push(
                manager
                    .append_message(AgentMessage::user(format!("old {index}")))
                    .unwrap(),
            );
        }
        manager
            .append_compaction("done".into(), 1, Vec::new(), None, None)
            .unwrap();
        assert!(resident_entries(&manager) < manager.entry_count());
        let path = manager.session_file().unwrap().to_path_buf();

        // Pretty-printing is not JSONL, so reformat each line and add blank
        // lines and a foreign record: every offset moves.
        let original = std::fs::read_to_string(&path).unwrap();
        let mut rewritten = String::from("{\"type\":\"note\",\"text\":\"added by an editor\"}\n\n");
        for line in original.lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            let line = serde_json::to_string(&value)
                .unwrap()
                .replace("old 7", "old 7 (edited)");
            rewritten.push_str(&format!("{line}\n\n"));
        }
        // Replace the file by rename, as editors do.
        let temporary = dir.path().join("rewrite.tmp");
        std::fs::write(&temporary, rewritten).unwrap();
        std::fs::rename(&temporary, &path).unwrap();

        for (index, id) in ids.iter().enumerate() {
            let entry = manager.get_entry(id).unwrap().unwrap();
            let expected = if index == 7 {
                "old 7 (edited)".to_string()
            } else {
                format!("old {index}")
            };
            assert!(
                matches!(
                    &*entry,
                    SessionEntry::Message { message: AgentMessage::User(user), .. }
                        if user.content.as_text() == expected
                ),
                "entry {index}"
            );
        }
        // Appends after the change are found too, and the file stays whole.
        let new = manager.append_message(AgentMessage::user("new")).unwrap();
        manager
            .append_compaction("again".into(), 1, Vec::new(), None, None)
            .unwrap();
        assert!(manager.get_entry(&new).unwrap().is_some());
        assert!(manager.get_entry(&ids[0]).unwrap().is_some());
        manager.save_error = Some("injected".into());
        manager.append_message(AgentMessage::user("after")).unwrap();
        assert!(manager.save_error.is_none());
        let reopened = SessionManager::open(&path).unwrap();
        assert_eq!(reopened.entry_count(), manager.entry_count());
    }

    #[test]
    fn a_changed_session_file_is_reported_not_misread() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager =
            SessionManager::create(Path::new("/work"), Some(dir.path().to_path_buf())).unwrap();
        let old = manager.append_message(AgentMessage::user("old")).unwrap();
        manager
            .append_compaction("done".into(), 1, Vec::new(), None, None)
            .unwrap();
        let leaf = manager.leaf_id().unwrap().to_string();
        let path = manager.session_file().unwrap().to_path_buf();
        // Another program truncates the file.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(10)
            .unwrap();
        let error = manager.get_entry(&old).unwrap_err();
        assert!(format!("{error:#}").contains("no longer in"), "{error:#}");
        // Moving into history that cannot be read keeps the current leaf.
        assert!(manager.branch(&old).is_err());
        assert_eq!(manager.leaf_id(), Some(leaf.as_str()));
        assert_eq!(manager.context_message_count(), 1);
    }

    fn remote_details(model: &Model) -> Value {
        kiss_ai::api::openai_compaction::build_remote_compaction_details(
            model,
            &kiss_ai::api::openai_compaction::RemoteCompactionResult {
                replacement_history: vec![
                    serde_json::json!({
                        "type": "message",
                        "role": "user",
                        "content": [{"type": "input_text", "text": "old request"}]
                    }),
                    serde_json::json!({
                        "type": "compaction",
                        "encrypted_content": "opaque"
                    }),
                ],
                usage: None,
            },
        )
    }

    #[test]
    fn linear_appends_build_context() {
        let mut m = manager();
        m.append_message(AgentMessage::user("one")).unwrap();
        m.append_message(AgentMessage::user("two")).unwrap();
        let ctx = m.build_session_context();
        assert_eq!(ctx.messages.len(), 2);
    }

    #[test]
    fn usage_totals_include_saved_provider_operations() {
        let mut manager = manager();
        let mut answer = AssistantMessage::empty("openai-responses", "openai", "gpt-test");
        answer.usage = Usage {
            input: 20,
            cache_read: 80,
            cache_read_available: true,
            ..Default::default()
        };
        manager
            .append_message(AgentMessage::Assistant(answer))
            .unwrap();
        manager
            .append_compaction(
                "summary".into(),
                100,
                Vec::new(),
                Some(Usage {
                    input: 10,
                    ..Default::default()
                }),
                None,
            )
            .unwrap();

        let totals = manager.usage_totals();
        assert_eq!(totals.input, 30);
        assert_eq!(totals.cache_read, 80);
        assert!(totals.cache_read_available);
    }

    #[test]
    fn a_session_whose_folder_is_gone_can_continue_or_fork_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("renamed-away");
        std::fs::create_dir_all(&old).unwrap();
        let sessions = dir.path().join("sessions");
        let mut original = SessionManager::create(&old, Some(sessions.clone())).unwrap();
        original.append_message(AgentMessage::user("one")).unwrap();
        let path = original.session_file().unwrap().to_path_buf();
        assert_eq!(SessionManager::open(&path).unwrap().missing_cwd(), None);
        std::fs::remove_dir(&old).unwrap();

        let here = dir.path().join("here");
        std::fs::create_dir_all(&here).unwrap();
        let mut reopened = SessionManager::open(&path).unwrap();
        assert_eq!(reopened.missing_cwd(), Some(old.as_path()));
        reopened.continue_in(&here);
        assert_eq!(reopened.cwd(), here);
        reopened.append_message(AgentMessage::user("two")).unwrap();
        // Continue does not store the choice.
        assert_eq!(
            SessionManager::open(&path).unwrap().missing_cwd(),
            Some(old.as_path())
        );

        let fork = SessionManager::fork_from(&path, &here, Some(sessions)).unwrap();
        assert_ne!(fork.session_id(), reopened.session_id());
        assert_eq!(fork.cwd(), here);
        assert_eq!(fork.build_session_context().messages.len(), 2);
        assert_eq!(fork.missing_cwd(), None);
    }

    #[test]
    fn batched_messages_with_info_persist_as_one_branch() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        let mut m = SessionManager::create(&cwd, Some(dir.path().join("sessions"))).unwrap();
        m.append_messages_with_session_info(
            [AgentMessage::user("one"), assistant("test", "test", "two")],
            "imported",
        )
        .unwrap();

        let reopened = SessionManager::open(m.session_file().unwrap()).unwrap();
        assert_eq!(reopened.entry_count(), 3);
        assert_eq!(reopened.branch_entries(None).unwrap().len(), 3);
        assert_eq!(reopened.session_name().as_deref(), Some("imported"));
    }

    #[test]
    fn branching_moves_leaf() {
        let mut m = manager();
        let a = m.append_message(AgentMessage::user("a")).unwrap();
        let _b = m.append_message(AgentMessage::user("b")).unwrap();
        m.branch(&a).unwrap();
        let c = m.append_message(AgentMessage::user("c")).unwrap();
        let path: Vec<String> = m.branch_ids(None).into_iter().map(str::to_string).collect();
        assert_eq!(path, vec![a, c]);
        assert_eq!(
            m.children(path.first().map(String::as_str)).unwrap().len(),
            2
        );
        assert_eq!(m.context_message_count(), 2);
    }

    #[test]
    fn a_session_opened_from_another_folder_saves_new_sessions_in_the_session_dir() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        let sessions = dir.path().join("sessions");
        let mut source = SessionManager::create(&cwd, Some(dir.path().join("elsewhere"))).unwrap();
        source.append_message(AgentMessage::user("hello")).unwrap();
        let path = source.session_file().unwrap().to_path_buf();

        let opened = SessionManager::open_in(&path, sessions.clone()).unwrap();
        let mut sibling = opened.create_sibling().unwrap();
        sibling.append_message(AgentMessage::user("next")).unwrap();
        assert!(sibling.session_file().unwrap().starts_with(&sessions));
    }

    #[test]
    fn branch_summary_can_move_to_root() {
        let mut m = manager();
        let first = m.append_message(AgentMessage::user("first")).unwrap();
        let second = m.append_message(AgentMessage::user("second")).unwrap();
        let messages = m.branch_messages_after(&second, Some(&first)).unwrap();
        assert!(matches!(
            messages.as_slice(),
            [AgentMessage::User(user)] if user.content.as_text() == "second"
        ));

        let summary = m
            .branch_with_summary(None, &second, "old work".into(), None, None)
            .unwrap();
        assert_eq!(m.leaf_id(), Some(summary.as_str()));
        assert_eq!(m.get_entry(&summary).unwrap().unwrap().parent_id(), None);
        assert_eq!(m.context_message_count(), 1);
    }

    #[test]
    fn compaction_with_retained_tail_replaces_history() {
        let mut m = manager();
        m.append_message(AgentMessage::user("old1")).unwrap();
        m.append_message(AgentMessage::user("old2")).unwrap();
        m.append_compaction(
            "summary of old".into(),
            5000,
            vec![AgentMessage::user("kept")],
            None,
            None,
        )
        .unwrap();
        m.append_message(AgentMessage::user("new")).unwrap();
        let ctx = m.build_session_context();
        let texts: Vec<String> = ctx
            .messages
            .iter()
            .map(|msg| match msg {
                AgentMessage::User(u) => u.content.as_text(),
                AgentMessage::CompactionSummary(c) => format!("summary:{}", c.summary),
                other => other.role().to_string(),
            })
            .collect();
        assert_eq!(texts, vec!["summary:summary of old", "kept", "new"]);
        assert_eq!(m.context_message_count(), 3);
    }

    #[test]
    fn empty_summary_checkpoint_replays_only_verbatim_history() {
        let mut manager = manager();
        manager
            .append_message(AgentMessage::user("discarded"))
            .unwrap();
        let retained = vec![AgentMessage::user("verbatim")];
        manager
            .append_compaction(String::new(), 100, retained.clone(), None, None)
            .unwrap();

        assert_eq!(manager.build_session_context().messages, retained);
        assert_eq!(manager.context_message_count(), 1);
    }

    #[test]
    fn matching_openai_model_restores_remote_history_and_trailing_turns() {
        let model = openai_model();
        let mut manager = manager();
        manager.append_message(AgentMessage::user("old")).unwrap();
        manager
            .append_compaction(
                "portable summary".into(),
                2_000,
                vec![AgentMessage::user("local tail")],
                None,
                Some(remote_details(&model)),
            )
            .unwrap();
        manager
            .append_message(AgentMessage::user("after compaction"))
            .unwrap();
        manager
            .append_message(assistant("openai", "gpt-test", "continued"))
            .unwrap();

        let restored = manager.build_openai_compaction_context(&model).unwrap();
        assert_eq!(restored.replacement_history.len(), 2);
        assert_eq!(restored.replacement_history[1]["type"], "compaction");
        assert_eq!(restored.messages.len(), 2);
        assert!(matches!(
            &restored.messages[0],
            AgentMessage::User(user) if user.content.as_text() == "after compaction"
        ));
    }

    #[test]
    fn remote_history_drops_other_model_turns_but_keeps_current_prompt() {
        let model = openai_model();
        let mut manager = manager();
        manager
            .append_compaction(
                "portable summary".into(),
                2_000,
                vec![],
                None,
                Some(remote_details(&model)),
            )
            .unwrap();
        manager
            .append_message(AgentMessage::user("question for Claude"))
            .unwrap();
        manager
            .append_message(assistant("anthropic", "claude-test", "Claude answer"))
            .unwrap();
        manager
            .append_message(AgentMessage::user("back to OpenAI"))
            .unwrap();

        let restored = manager.build_openai_compaction_context(&model).unwrap();
        assert_eq!(restored.messages.len(), 1);
        assert!(matches!(
            &restored.messages[0],
            AgentMessage::User(user) if user.content.as_text() == "back to OpenAI"
        ));

        let mut other_model = model.clone();
        other_model.id = "gpt-other".into();
        assert!(
            manager
                .build_openai_compaction_context(&other_model)
                .is_none()
        );
    }

    #[test]
    fn a_failed_write_keeps_the_entry_and_the_next_write_saves_it() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let sessions = dir.path().join("sessions");
        let mut m = SessionManager::create(&cwd, Some(sessions.clone())).unwrap();
        let path = m.session_file().unwrap().to_path_buf();
        // A file where the session directory should be makes the write fail.
        std::fs::write(&sessions, "").unwrap();
        m.append_message(AgentMessage::user("first")).unwrap();
        assert_eq!(m.entry_count(), 1);
        assert!(m.take_save_error().is_some());
        assert!(m.take_save_error().is_none(), "a failure is reported once");

        std::fs::remove_file(&sessions).unwrap();
        m.append_message(AgentMessage::user("second")).unwrap();
        let reopened = SessionManager::open(&path).unwrap();
        assert_eq!(reopened.entry_count(), 2);
    }

    #[test]
    fn persist_and_reopen_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let mut m = SessionManager::create(&cwd, Some(dir.path().join("sessions"))).unwrap();
        m.append_message(AgentMessage::user("persisted")).unwrap();
        m.append_session_info("my task").unwrap();
        let path = m.session_file().unwrap().to_path_buf();

        let reopened = SessionManager::open(&path).unwrap();
        assert_eq!(reopened.entry_count(), 2);
        assert_eq!(reopened.session_name().as_deref(), Some("my task"));
        let listings = SessionManager::list(&cwd, &dir.path().join("sessions")).unwrap();
        assert_eq!(listings.len(), 1);
        assert_eq!(listings[0].name.as_deref(), Some("my task"));
    }

    #[test]
    fn empty_session_is_lazy_and_header_only_files_are_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        let sessions = dir.path().join("sessions");
        let mut manager = SessionManager::create(&cwd, Some(sessions.clone())).unwrap();
        let path = manager.session_file().unwrap().to_path_buf();
        assert!(!path.exists());

        let legacy = path.with_file_name("legacy.jsonl");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            format!("{}\n", serde_json::to_string(manager.header()).unwrap()),
        )
        .unwrap();
        assert!(SessionManager::list(&cwd, &sessions).unwrap().is_empty());

        manager
            .append_message(AgentMessage::user("first message"))
            .unwrap();
        assert!(path.exists());
        assert_eq!(SessionManager::list(&cwd, &sessions).unwrap().len(), 1);
    }

    #[test]
    fn child_session_records_its_parent() {
        let parent = manager();
        let child = parent.create_child().unwrap();
        assert_eq!(
            child.header().parent_session.as_deref(),
            Some(format!("session:{}", parent.session_id()).as_str())
        );

        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let parent = SessionManager::create(&cwd, Some(dir.path().join("sessions"))).unwrap();
        let parent_file = parent.session_file().unwrap().display().to_string();
        let mut child = parent.create_child().unwrap();
        assert!(!child.session_file().unwrap().exists());
        child
            .append_message(AgentMessage::user("child work"))
            .unwrap();
        let reopened = SessionManager::open(child.session_file().unwrap()).unwrap();
        assert_eq!(
            reopened.header().parent_session.as_deref(),
            Some(parent_file.as_str())
        );
    }

    #[test]
    fn scalar_count_preserves_legacy_tail_and_hidden_custom_messages() {
        let mut m = manager();
        m.append_message(AgentMessage::user("discarded")).unwrap();
        let kept = m.append_message(AgentMessage::user("kept")).unwrap();
        m.append_entry(|base| SessionEntry::Compaction {
            base,
            summary: "legacy summary".into(),
            tokens_before: 100,
            first_kept_entry_id: Some(kept),
            retained_tail: None,
            usage: None,
            details: None,
            extra: Map::new(),
        })
        .unwrap();
        m.append_custom("extension-state", None).unwrap();
        m.append_entry(|base| SessionEntry::CustomMessage {
            base,
            custom_type: "hidden".into(),
            content: serde_json::from_value(serde_json::json!("")).unwrap(),
            display: false,
            details: None,
            extra: Map::new(),
        })
        .unwrap();
        assert_eq!(m.context_message_count(), 3);
        let context = m.build_session_context();
        assert_eq!(context.messages.len(), 3);
        assert!(
            matches!(&context.messages[1], AgentMessage::User(user) if user.content.as_text() == "kept")
        );
        assert!(
            matches!(&context.messages[0], AgentMessage::CompactionSummary(summary) if summary.summary == "legacy summary")
        );
        assert!(matches!(&context.messages[2], AgentMessage::Custom(message) if !message.display));
    }

    #[test]
    fn model_and_thinking_tracked() {
        let mut m = manager();
        m.append_model_change("anthropic", "claude-sonnet-4-5")
            .unwrap();
        m.append_thinking_level_change(ThinkingLevel::High).unwrap();
        let ctx = m.build_session_context();
        assert_eq!(
            ctx.model,
            Some(("anthropic".into(), "claude-sonnet-4-5".into()))
        );
        assert_eq!(ctx.thinking_level, Some(ThinkingLevel::High));
        assert!(ctx.messages.is_empty());
        m.append_compaction(String::new(), 0, Vec::new(), None, None)
            .unwrap();
        assert_eq!(
            m.session_settings(),
            (
                Some(("anthropic".into(), "claude-sonnet-4-5".into())),
                Some(ThinkingLevel::High)
            )
        );
        assert_eq!(m.context_message_count(), 0);
    }

    #[test]
    fn active_branch_fork_excludes_selected_user_message_for_editing() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let mut source = SessionManager::create(&cwd, Some(dir.path().join("sessions"))).unwrap();
        let first = source.append_message(AgentMessage::user("first")).unwrap();
        let selected = source
            .append_message(AgentMessage::user("selected"))
            .unwrap();
        source
            .append_message(AgentMessage::user("abandoned"))
            .unwrap();

        let fork = source.fork_active_branch(Some(&selected), false).unwrap();
        assert_eq!(fork.leaf_id(), Some(first.as_str()));
        assert_eq!(fork.entry_count(), 1);
        assert_ne!(fork.session_id(), source.session_id());
        assert_eq!(
            fork.header().parent_session.as_deref(),
            source
                .session_file()
                .map(|path| path.to_string_lossy())
                .as_deref()
        );
    }

    #[test]
    fn jsonl_serialization_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("session.jsonl");
        let mut source = manager();
        source
            .append_message(AgentMessage::user("portable"))
            .unwrap();
        std::fs::write(&target, source.to_jsonl().unwrap()).unwrap();
        let reopened = SessionManager::open(&target).unwrap();
        assert_eq!(reopened.entry_count(), 1);
    }

    #[test]
    fn in_memory_session_restores_external_entries() {
        let mut original = SessionManager::in_memory(Path::new("/work"));
        original
            .append_message(AgentMessage::user("restored"))
            .unwrap();
        let restored = SessionManager::in_memory_with_entries(
            Path::new("/work"),
            original
                .entries()
                .map(|entry| entry.unwrap().into_owned())
                .collect(),
        );
        assert_eq!(
            restored.build_session_context().messages,
            original.build_session_context().messages
        );
        assert_eq!(restored.leaf_id(), original.leaf_id());
        assert!(!restored.is_persisted());
    }

    #[test]
    fn listing_cache_tracks_append_replacement_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        let sessions = dir.path().join("sessions");
        let mut manager = SessionManager::create(&cwd, Some(sessions.clone())).unwrap();
        manager.append_message(AgentMessage::user("first")).unwrap();
        let path = manager.session_file().unwrap().to_path_buf();
        for _ in 0..2 {
            let rows = SessionManager::list(&cwd, &sessions).unwrap();
            assert_eq!(rows[0].first_message.as_deref(), Some("first"));
            assert_eq!(rows[0].entry_count, 1);
        }
        manager.append_session_info("new name").unwrap();
        let rows = SessionManager::list(&cwd, &sessions).unwrap();
        assert_eq!(rows[0].name.as_deref(), Some("new name"));
        assert_eq!(rows[0].entry_count, 2);
        drop(manager);
        let mut replacement = SessionManager::in_memory(&cwd);
        replacement
            .append_message(AgentMessage::user("replacement"))
            .unwrap();
        let mut temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        temporary
            .write_all(replacement.to_jsonl().unwrap().as_bytes())
            .unwrap();
        temporary.persist(&path).unwrap();
        let rows = SessionManager::list(&cwd, &sessions).unwrap();
        assert_eq!(rows[0].first_message.as_deref(), Some("replacement"));
        assert_eq!(rows[0].name, None);
        assert_eq!(rows[0].entry_count, 1);
        std::fs::remove_file(path).unwrap();
        assert!(SessionManager::list(&cwd, &sessions).unwrap().is_empty());
    }

    #[test]
    fn open_repairs_missing_final_newline_before_append() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let mut source = SessionManager::create(&cwd, Some(dir.path().join("sessions"))).unwrap();
        source
            .append_message(AgentMessage::user("before repair"))
            .unwrap();
        let path = source.session_file().unwrap().to_path_buf();
        drop(source);

        let mut text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.pop(), Some('\n'));
        std::fs::write(&path, text).unwrap();

        let mut reopened = SessionManager::open(&path).unwrap();
        reopened
            .append_message(AgentMessage::user("after repair"))
            .unwrap();
        drop(reopened);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 3);
        for line in text.lines() {
            let _: Value = serde_json::from_str(line).unwrap();
        }
        assert_eq!(SessionManager::open(&path).unwrap().entry_count(), 2);
    }

    #[test]
    fn sibling_of_in_memory_session_stays_in_memory() {
        let source = manager();
        let sibling = source.create_sibling().unwrap();
        assert!(!sibling.is_persisted());
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_session_open_many_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many-records.jsonl");
        let mut manager = SessionManager::in_memory(dir.path());
        manager
            .append_message(AgentMessage::user("x".repeat(10 * 1024)))
            .unwrap();
        let fixture = manager.to_jsonl().unwrap();
        let mut lines = fixture.lines();
        let header = lines.next().unwrap();
        let mut entry: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        let mut file = std::io::BufWriter::new(File::create(&path).unwrap());
        writeln!(file, "{header}").unwrap();
        for index in 0..1024 {
            entry["id"] = serde_json::json!(format!("entry-{index}"));
            serde_json::to_writer(&mut file, &entry).unwrap();
            writeln!(file).unwrap();
        }
        file.flush().unwrap();
        kiss_bench::measure(
            "session_open_1024_records",
            11,
            1,
            "10mib_1024_records",
            || {
                let manager = SessionManager::open(&path).unwrap();
                assert_eq!(manager.entry_count(), 1024);
                manager.entry_count()
            },
        );
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_session_open_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        let sessions = dir.path().join("sessions");
        let mut manager = SessionManager::create(&cwd, Some(sessions.clone())).unwrap();
        let text = "x".repeat(10 * 1024 * 1024);
        manager.append_message(AgentMessage::user(text)).unwrap();
        let path = manager.session_file().unwrap().to_path_buf();
        drop(manager);
        kiss_bench::measure("session_open_10mib", 11, 1, "10mib_user_message", || {
            SessionManager::open(&path).unwrap().entry_count()
        });
        for index in 0..1000 {
            let mut manager = SessionManager::create(&cwd, Some(sessions.clone())).unwrap();
            manager
                .append_message(AgentMessage::user(format!("session {index}")))
                .unwrap();
            manager
                .append_session_info(&format!("name {index}"))
                .unwrap();
        }
        kiss_bench::measure(
            "session_list_1001",
            11,
            1,
            "1000_small_and_one_10mib",
            || SessionManager::list(&cwd, &sessions).unwrap().len(),
        );
        kiss_bench::measure_pair(
            ("session_list_uncached_1001", "session_list_cached_1001"),
            11,
            1,
            ("same_1001_files", "same_1001_files"),
            || {
                let mut cache = LISTING_CACHE.get().unwrap().lock().unwrap();
                cache.rows.clear();
                cache.order.clear();
                drop(cache);
                SessionManager::list(&cwd, &sessions).unwrap().len()
            },
            || SessionManager::list(&cwd, &sessions).unwrap().len(),
        );
    }

    #[test]
    #[ignore = "release-mode performance benchmark"]
    fn benchmark_performance_session_append() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let session_dir = dir.path().join("sessions");
        kiss_bench::measure(
            "session_append_500",
            11,
            1,
            "500_persisted_user_messages",
            || {
                let mut manager = SessionManager::create(&cwd, Some(session_dir.clone())).unwrap();
                for index in 0..500 {
                    manager
                        .append_message(AgentMessage::user(format!(
                            "message {index}: deterministic session append benchmark"
                        )))
                        .unwrap();
                }
                manager.entry_count()
            },
        );
    }
}
