//! Reads the conversation store that Cursor CLI and Grok Build 2.x share.
//!
//! Each session is one SQLite file of blobs, and each blob is named by its
//! SHA-256. A root blob lists the turns, a turn lists its user message and its
//! steps, and all of them are protobuf messages of Cursor's `agent.v1`. The
//! JSONL transcripts that both tools also write can lack the last answer, so
//! they are not used.

use super::message;
use anyhow::{Context, Result};
use kiss_agent::AgentMessage;
use prost::Message;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

// Only the fields that an import needs. The decoder skips all others.

#[derive(Message)]
struct ConversationState {
    #[prost(bytes = "vec", repeated, tag = "8")]
    turns: Vec<Vec<u8>>,
}

#[derive(Message)]
struct Turn {
    /// None for a shell command that the user ran.
    #[prost(message, optional, tag = "1")]
    agent: Option<AgentTurn>,
}

#[derive(Message)]
struct AgentTurn {
    #[prost(bytes = "vec", tag = "1")]
    user_message: Vec<u8>,
    #[prost(bytes = "vec", repeated, tag = "2")]
    steps: Vec<Vec<u8>>,
}

#[derive(Message)]
struct UserMessage {
    #[prost(string, tag = "1")]
    text: String,
    /// Holds the text when it is too long to store inline.
    #[prost(bytes = "vec", optional, tag = "18")]
    text_blob_id: Option<Vec<u8>>,
}

#[derive(Message)]
struct Step {
    /// None for a tool call or for thinking.
    #[prost(message, optional, tag = "1")]
    answer: Option<Answer>,
}

#[derive(Message)]
struct Answer {
    #[prost(string, tag = "1")]
    text: String,
}

/// The root of a Grok session with manifest version 2. The turn IDs are in rows
/// of their own, so that a new turn does not rewrite the whole list.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListRoot {
    /// The first row, and the row after the last one.
    turns: (u64, u64),
    /// The newest turn, which has no row yet.
    last_turn: Option<String>,
}

pub(super) fn cursor_messages(path: &Path) -> Result<Vec<AgentMessage>> {
    let store = open(path)?;
    let blob = |id: &str| -> Result<Vec<u8>> {
        store
            .query_row("SELECT data FROM blobs WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .with_context(|| format!("could not read blob {id} of the Cursor chat"))
    };
    let meta = cursor_meta(&store)?;
    let root = meta["latestRootBlobId"]
        .as_str()
        .context("the Cursor chat has no saved conversation")?;
    messages(root_turns(&blob(root)?)?, "cursor", blob)
}

pub(super) fn grok_messages(path: &Path) -> Result<Vec<AgentMessage>> {
    let store = open(path)?;
    let blob = |id: &str| -> Result<Vec<u8>> {
        store
            .query_row(
                "SELECT CAST(value AS BLOB) FROM cursorDiskKV WHERE key = 'agentKv:blob:' || ?1",
                [id],
                |row| row.get(0),
            )
            .with_context(|| format!("could not read blob {id} of the Grok Build session"))
    };
    let manifest: Vec<u8> = store
        .query_row(
            "SELECT CAST(value AS BLOB) FROM ItemTable WHERE key = 'agentHost:sessionManifest'",
            [],
            |row| row.get(0),
        )
        .context("the Grok Build session has no manifest")?;
    let manifest: Value = serde_json::from_slice(&manifest)?;
    let version = &manifest["manifestVersion"];
    anyhow::ensure!(
        matches!(version.as_u64(), Some(1 | 2)),
        "Grok Build saved this session in format {version}, and KISS reads formats 1 and 2. Update KISS, then run /resume again"
    );
    let root = manifest["latestRootBlobIdHex"]
        .as_str()
        .context("the Grok Build session has no saved conversation")?;
    let root = blob(root)?;
    let turns = if version == 1 {
        root_turns(&root)?
    } else {
        list_turns(&store, &root)?
    };
    messages(turns, "grok-build", blob)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn root_turns(root: &[u8]) -> Result<Vec<String>> {
    let turns = ConversationState::decode(root)?.turns;
    Ok(turns.iter().map(|id| hex(id)).collect())
}

/// Reads the turn IDs of a version 2 root: the length of a JSON header in four
/// little-endian bytes, the header, and fields that an import does not need.
fn list_turns(store: &Connection, root: &[u8]) -> Result<Vec<String>> {
    let header = root
        .split_first_chunk()
        .and_then(|(length, rest)| rest.get(..u32::from_le_bytes(*length) as usize))
        .context("the root of the Grok Build session is cut short")?;
    let ListRoot {
        turns: (start, end),
        last_turn,
    } = serde_json::from_slice(header)?;
    let key = |row: u64| format!("agentHost:turns:{row:012}");
    let mut turns = store
        .prepare(
            "SELECT CAST(value AS BLOB) FROM cursorDiskKV
             WHERE key >= ?1 AND key < ?2 ORDER BY key",
        )?
        .query_map([key(start), key(end)], |row| {
            row.get(0).map(|id: Vec<u8>| hex(&id))
        })?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    anyhow::ensure!(
        turns.len() as u64 == end.saturating_sub(start),
        "the Grok Build session lists {} turns but has {}",
        end.saturating_sub(start),
        turns.len()
    );
    turns.extend(last_turn);
    Ok(turns)
}

/// The fields of a chat's `meta.json`, for chats from before Cursor wrote it.
pub(super) fn cursor_sidecar(path: &Path) -> Result<Value> {
    let store = open(path)?;
    let meta = cursor_meta(&store)?;
    // A new chat points at an empty root.
    let has_conversation: bool = store.query_row(
        "SELECT EXISTS (SELECT 1 FROM blobs WHERE id = ?1 AND length(data) > 0)",
        [meta["latestRootBlobId"].as_str()],
        |row| row.get(0),
    )?;
    Ok(serde_json::json!({
        "title": meta["name"],
        "hasConversation": has_conversation,
        "isSubagent": !meta["subagentInfo"].is_null(),
    }))
}

/// Opens a store and leaves no files behind. SQLite creates `-wal` and `-shm`
/// files even for a reader. Without a `-wal` file, all data is in the store
/// itself, so it can be read as an immutable file.
pub(super) fn open(path: &Path) -> Result<Connection> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let mut uri = url::Url::from_file_path(path)
        .map_err(|()| anyhow::anyhow!("{} is not an absolute path", path.display()))?;
    if !Path::new(&wal).exists() {
        uri.set_query(Some("immutable=1"));
    }
    Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("could not open {}", path.display()))
}

/// Cursor saves the chat metadata as JSON in hexadecimal.
fn cursor_meta(store: &Connection) -> Result<Value> {
    let meta: Vec<u8> = store
        .query_row("SELECT unhex(value) FROM meta WHERE key = '0'", [], |row| {
            row.get(0)
        })
        .context("the Cursor chat has no readable metadata")?;
    Ok(serde_json::from_slice(&meta)?)
}

fn messages(
    turns: Vec<String>,
    source: &str,
    blob: impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<Vec<AgentMessage>> {
    let mut messages = Vec::new();
    for turn in turns {
        let Some(turn) = Turn::decode(blob(&turn)?.as_slice())?.agent else {
            continue;
        };
        let user = UserMessage::decode(blob(&hex(&turn.user_message))?.as_slice())?;
        let text = match user.text_blob_id {
            Some(id) if user.text.is_empty() => String::from_utf8(blob(&hex(&id))?)?,
            _ => user.text,
        };
        messages.extend(message("user", text, source));
        for step in turn.steps {
            if let Some(answer) = Step::decode(blob(&hex(&step))?.as_slice())?.answer {
                messages.extend(message("assistant", answer.text, source));
            }
        }
    }
    Ok(messages)
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::*;
    use sha2::{Digest, Sha256};

    /// The blobs of a session, and the ID of its root. The first turn has a
    /// tool call, the second is a shell command, and the last has a prompt in a
    /// blob of its own.
    fn conversation() -> (Vec<(String, Vec<u8>)>, String) {
        let mut blobs = Vec::new();
        let mut put = |data: Vec<u8>| {
            let id = Sha256::digest(&data).to_vec();
            blobs.push((hex(&id), data));
            id
        };
        let answer = |text: &str| {
            Step {
                answer: Some(Answer { text: text.into() }),
            }
            .encode_to_vec()
        };
        let first_user = put(UserMessage {
            text: "question".into(),
            text_blob_id: None,
        }
        .encode_to_vec());
        // Field 2 of a step is a tool call.
        let first_steps = vec![
            put(answer("looking")),
            put(vec![0x12, 0x00]),
            put(answer("found")),
        ];
        let long_text = put(b"long question".to_vec());
        let last_user = put(UserMessage {
            text: String::new(),
            text_blob_id: Some(long_text),
        }
        .encode_to_vec());
        let last_steps = vec![put(answer("last answer"))];
        let mut turns = [(first_user, first_steps), (last_user, last_steps)]
            .map(|(user_message, steps)| {
                put(Turn {
                    agent: Some(AgentTurn {
                        user_message,
                        steps,
                    }),
                }
                .encode_to_vec())
            })
            .to_vec();
        // Field 2 of a turn is a shell command.
        turns.insert(1, put(vec![0x12, 0x02, 0x0a, 0x00]));
        let root = hex(&put(ConversationState { turns }.encode_to_vec()));
        (blobs, root)
    }

    pub(in crate::session_sources) fn cursor_store(path: &Path, name: &str) {
        let (blobs, root) = conversation();
        let store = Connection::open(path).unwrap();
        store
            .execute_batch(
                "CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
        for blob in blobs {
            store
                .execute("INSERT INTO blobs VALUES (?1, ?2)", blob)
                .unwrap();
        }
        put_cursor_meta(
            &store,
            serde_json::json!({"name": name, "latestRootBlobId": root}),
        );
    }

    pub(super) fn put_cursor_meta(store: &Connection, meta: Value) {
        store
            .execute(
                "INSERT OR REPLACE INTO meta VALUES ('0', ?1)",
                [hex(meta.to_string().as_bytes())],
            )
            .unwrap();
    }

    pub(super) fn grok_store(path: &Path) {
        let (blobs, root) = conversation();
        let store = Connection::open(path).unwrap();
        store
            .execute_batch(
                "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
                 CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
            )
            .unwrap();
        for (id, data) in blobs {
            store
                .execute(
                    "INSERT INTO cursorDiskKV VALUES ('agentKv:blob:' || ?1, ?2)",
                    (id, data),
                )
                .unwrap();
        }
        put_manifest(&store, 1, &root);
    }

    fn put_manifest(store: &Connection, version: u64, root: &str) {
        let manifest = serde_json::json!({
            "manifestVersion": version, "latestRootBlobIdHex": root
        });
        store
            .execute(
                "INSERT INTO ItemTable VALUES ('agentHost:sessionManifest', ?1)",
                [manifest.to_string()],
            )
            .unwrap();
    }

    /// Changes a version 1 store to version 2. The rows of the turns start after
    /// the row of a turn that a rewind removed.
    pub(super) fn use_list_root(path: &Path) {
        let store = Connection::open(path).unwrap();
        let (blobs, root) = conversation();
        let (_, root) = blobs.iter().find(|(id, _)| *id == root).unwrap();
        let turns = ConversationState::decode(root.as_slice()).unwrap().turns;
        for (row, id) in [(0, &[0; 32][..]), (1, &turns[0]), (2, &turns[1])] {
            store
                .execute(
                    "INSERT INTO cursorDiskKV VALUES (?1, ?2)",
                    (format!("agentHost:turns:{row:012}"), id),
                )
                .unwrap();
        }
        let header = serde_json::json!({
            "version": 1, "promptPrefix": [], "summarySlot": [], "body": [0, 0],
            "lastTurn": hex(&turns[2]), "turns": [1, 3], "archives": [0, 0]
        })
        .to_string();
        let mut root = (header.len() as u32).to_le_bytes().to_vec();
        root.extend(header.as_bytes());
        root.extend(b"other fields");
        store
            .execute(
                "INSERT INTO cursorDiskKV VALUES ('agentKv:blob:list-root', ?1)",
                [root],
            )
            .unwrap();
        put_manifest(&store, 2, "list-root");
    }

    pub(super) fn use_unknown_format(path: &Path) {
        put_manifest(&Connection::open(path).unwrap(), 3, "list-root");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_stores_import_every_prompt_and_answer_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let cursor = dir.path().join("store.db");
        let grok = dir.path().join("session.sqlite");
        fixtures::cursor_store(&cursor, "Chat");
        fixtures::grok_store(&grok);
        let first_format = grok_messages(&grok);
        fixtures::use_list_root(&grok);
        for messages in [cursor_messages(&cursor), first_format, grok_messages(&grok)] {
            let texts: Vec<String> = messages
                .unwrap()
                .iter()
                .map(|message| match message {
                    AgentMessage::User(user) => format!("user: {}", user.content.as_text()),
                    AgentMessage::Assistant(answer) => format!("assistant: {}", answer.text()),
                    _ => panic!("an import has only user and assistant messages"),
                })
                .collect();
            assert_eq!(
                texts,
                [
                    "user: question",
                    "assistant: looking",
                    "assistant: found",
                    "user: long question",
                    "assistant: last answer",
                ]
            );
        }
    }

    #[test]
    fn a_newer_grok_format_tells_the_user_to_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sqlite");
        fixtures::grok_store(&path);
        fixtures::use_unknown_format(&path);
        let error = grok_messages(&path).unwrap_err().to_string();
        assert!(error.contains("format 3") && error.contains("Update KISS"));
    }

    #[test]
    fn a_damaged_session_is_an_error_and_not_a_shorter_session() {
        let dir = tempfile::tempdir().unwrap();
        let cursor = dir.path().join("store.db");
        fixtures::cursor_store(&cursor, "Chat");
        let deleted = Connection::open(&cursor)
            .unwrap()
            .execute(
                "DELETE FROM blobs WHERE data = CAST('long question' AS BLOB)",
                [],
            )
            .unwrap();
        assert_eq!(deleted, 1);
        let error = cursor_messages(&cursor).unwrap_err().to_string();
        assert!(error.contains("could not read blob"), "{error}");

        let grok = dir.path().join("session.sqlite");
        fixtures::grok_store(&grok);
        fixtures::use_list_root(&grok);
        Connection::open(&grok)
            .unwrap()
            .execute(
                "DELETE FROM cursorDiskKV WHERE key = 'agentHost:turns:000000000002'",
                [],
            )
            .unwrap();
        let error = grok_messages(&grok).unwrap_err().to_string();
        assert!(error.contains("lists 2 turns but has 1"), "{error}");
    }

    #[test]
    fn a_cursor_store_tells_if_it_has_a_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        fixtures::cursor_store(&path, "Chat");
        let sidecar = cursor_sidecar(&path).unwrap();
        assert_eq!(sidecar["title"], "Chat");
        assert_eq!(sidecar["hasConversation"], true);
        assert_eq!(sidecar["isSubagent"], false);

        // A new chat has an empty root.
        let store = Connection::open(&path).unwrap();
        store
            .execute("INSERT INTO blobs VALUES ('empty', x'')", [])
            .unwrap();
        fixtures::put_cursor_meta(
            &store,
            serde_json::json!({
                "name": "New Agent", "latestRootBlobId": "empty",
                "subagentInfo": {"parentAgentId": "parent"}
            }),
        );
        drop(store);
        let sidecar = cursor_sidecar(&path).unwrap();
        assert_eq!(sidecar["hasConversation"], false);
        assert_eq!(sidecar["isSubagent"], true);
    }

    #[test]
    fn an_import_reads_the_wal_and_leaves_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a #1 100%.db");
        fixtures::cursor_store(&path, "Chat");
        let files = || std::fs::read_dir(dir.path()).unwrap().count();

        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = WAL; DELETE FROM meta;")
            .unwrap();
        assert_eq!(files(), 3);
        assert!(cursor_messages(&path).is_err());
        drop(writer);
        assert_eq!(files(), 1);

        std::fs::remove_file(&path).unwrap();
        fixtures::cursor_store(&path, "Chat");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        drop(writer);
        assert_eq!(cursor_messages(&path).unwrap().len(), 5);
        assert_eq!(files(), 1);
    }
}
