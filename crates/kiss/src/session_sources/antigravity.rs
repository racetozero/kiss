//! Reads the conversations of Antigravity CLI (`agy`).
//!
//! Each conversation is one SQLite file with a row for each step. The rows hold
//! protobuf messages of Google's `exa.cortex_pb`; the field numbers are from the
//! descriptors in the 1.6.4 binary. A rewind deletes rows, and a fork copies
//! them. The JSONL transcripts that `agy` also writes can lack steps, so they
//! are not used.

use super::{agent_store, message};
use anyhow::Result;
use kiss_agent::AgentMessage;
use prost::Message;
use rusqlite::OptionalExtension;
use std::path::{Path, PathBuf};
use url::Url;

// Only the fields that KISS needs. The decoder skips all others.

/// `CortexTrajectoryMetadata`
#[derive(Message)]
struct Metadata {
    #[prost(message, repeated, tag = "1")]
    workspaces: Vec<Workspace>,
    /// Set in the conversation of a subagent.
    #[prost(string, tag = "5")]
    parent_conversation_id: String,
    #[prost(string, repeated, tag = "7")]
    workspace_uris: Vec<String>,
    #[prost(message, optional, tag = "12")]
    source: Option<Source>,
}

#[derive(Message)]
struct Workspace {
    #[prost(string, tag = "1")]
    folder_uri: String,
}

#[derive(Message)]
struct Source {
    #[prost(bool, tag = "3")]
    hide_from_conversation_list: bool,
}

#[derive(Message)]
struct Step {
    #[prost(message, optional, tag = "19")]
    user_input: Option<UserInput>,
    #[prost(message, optional, tag = "20")]
    planner_response: Option<PlannerResponse>,
}

#[derive(Message)]
struct UserInput {
    #[prost(string, tag = "2")]
    user_response: String,
    #[prost(message, repeated, tag = "3")]
    items: Vec<Item>,
}

#[derive(Message)]
struct Item {
    /// Empty for a file or another reference.
    #[prost(string, tag = "1")]
    text: String,
}

#[derive(Message)]
struct PlannerResponse {
    #[prost(string, tag = "1")]
    response: String,
}

/// `CORTEX_TRAJECTORY_TYPE_SIDE_QUESTION`
const SIDE_QUESTION: u32 = 22;

/// The folder of a conversation, and its first prompt. None when `agy` does not
/// list the conversation, or when it has no prompt or no local folder.
pub(super) fn describe(path: &Path) -> Result<Option<(PathBuf, String)>> {
    let store = agent_store::open(path)?;
    let metadata: Vec<u8> = store.query_row(
        "SELECT data FROM trajectory_metadata_blob WHERE id = 'main'",
        [],
        |row| row.get(0),
    )?;
    let metadata = Metadata::decode(metadata.as_slice())?;
    let side_question: bool = store.query_row(
        "SELECT EXISTS (SELECT 1 FROM trajectory_meta WHERE trajectory_type = ?1)",
        [SIDE_QUESTION],
        |row| row.get(0),
    )?;
    if side_question
        || !metadata.parent_conversation_id.is_empty()
        || metadata
            .source
            .is_some_and(|source| source.hide_from_conversation_list)
    {
        return Ok(None);
    }
    let folder = metadata
        .workspace_uris
        .iter()
        .chain(metadata.workspaces.iter().map(|item| &item.folder_uri))
        .find_map(|uri| Url::parse(uri).ok()?.to_file_path().ok());
    let prompt: Option<Vec<u8>> = store
        .query_row(
            "SELECT step_payload FROM steps WHERE step_type = 14 ORDER BY idx LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let (Some(folder), Some(prompt)) = (folder, prompt) else {
        return Ok(None);
    };
    let prompt = Step::decode(prompt.as_slice())?.user_input.map(user_text);
    Ok(Some((folder, prompt.unwrap_or_default())))
}

pub(super) fn messages(path: &Path) -> Result<Vec<AgentMessage>> {
    let store = agent_store::open(path)?;
    // Types 14 and 15 are the prompts and the answers.
    let mut statement = store.prepare(
        "SELECT step_format, step_payload FROM steps WHERE step_type IN (14, 15) ORDER BY idx",
    )?;
    let mut rows = statement.query([])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let format: i64 = row.get(0)?;
        anyhow::ensure!(
            format == 0,
            "Antigravity saved this conversation in step format {format}, and KISS reads format 0. Update KISS, then run /resume again"
        );
        let payload: Vec<u8> = row.get(1)?;
        let step = Step::decode(payload.as_slice())?;
        if let Some(input) = step.user_input {
            messages.extend(message("user", user_text(input), "antigravity"));
        }
        if let Some(answer) = step.planner_response {
            messages.extend(message("assistant", answer.response, "antigravity"));
        }
    }
    Ok(messages)
}

fn user_text(input: UserInput) -> String {
    if input.user_response.is_empty() {
        input.items.into_iter().map(|item| item.text).collect()
    } else {
        input.user_response
    }
}

/// The title in `annotations/<id>.pbtxt`, a protobuf in text form. The title has
/// the lowest field number, so it comes first.
pub(super) fn title(annotations: &str) -> Option<String> {
    let mut chars = annotations
        .trim_start()
        .strip_prefix("title:")?
        .trim_start()
        .strip_prefix('"')?
        .chars();
    let mut title = String::new();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => title.push(match chars.next()? {
                'n' | 'r' | 't' => ' ',
                escaped => escaped,
            }),
            other => title.push(other),
        }
    }
    (!title.trim().is_empty()).then_some(title)
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::*;
    use rusqlite::Connection;

    /// Makes a store with the tables of `agy` 1.6.4.
    pub(in crate::session_sources) fn store(path: &Path, folder: &Path) -> Connection {
        let store = Connection::open(path).unwrap();
        store
            .execute_batch(
                "CREATE TABLE steps (idx integer, step_type integer NOT NULL DEFAULT 0,
                     step_payload blob, step_format integer NOT NULL DEFAULT 0, PRIMARY KEY (idx));
                 CREATE TABLE trajectory_meta (trajectory_id TEXT PRIMARY KEY, cascade_id TEXT,
                     trajectory_type INTEGER, source INTEGER);
                 CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY DEFAULT 'main', data BLOB);
                 INSERT INTO trajectory_meta VALUES ('t', 'c', 4, 17);",
            )
            .unwrap();
        put_metadata(
            &store,
            Metadata {
                workspace_uris: vec![Url::from_file_path(folder).unwrap().into()],
                ..Metadata::default()
            },
        );
        store
    }

    pub(super) fn put_metadata(store: &Connection, metadata: Metadata) {
        store
            .execute(
                "INSERT OR REPLACE INTO trajectory_metadata_blob VALUES ('main', ?1)",
                [metadata.encode_to_vec()],
            )
            .unwrap();
    }

    pub(super) fn put_step(store: &Connection, step_type: u32, step: Step) {
        store
            .execute(
                "INSERT INTO steps (step_type, step_payload) VALUES (?1, ?2)",
                (step_type, step.encode_to_vec()),
            )
            .unwrap();
    }

    pub(in crate::session_sources) fn put_prompt(store: &Connection, text: &str) {
        let user_input = Some(UserInput {
            user_response: text.into(),
            items: vec![Item { text: text.into() }],
        });
        put_step(
            store,
            14,
            Step {
                user_input,
                planner_response: None,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fixtures::{put_metadata, put_prompt, put_step, store};

    fn answer(text: &str) -> Step {
        Step {
            user_input: None,
            planner_response: Some(PlannerResponse {
                response: text.into(),
            }),
        }
    }

    #[test]
    fn prompts_and_answers_import_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let store = store(&path, dir.path());
        put_prompt(&store, "question");
        // An answer with only a tool call has no text.
        put_step(&store, 15, answer(""));
        // The result of a tool.
        put_step(&store, 132, answer("not an answer"));
        put_step(&store, 15, answer("found"));
        let items = ["see ", "", "this"].map(|text| Item { text: text.into() });
        let user_input = Some(UserInput {
            user_response: String::new(),
            items: items.into(),
        });
        put_step(
            &store,
            14,
            Step {
                user_input,
                planner_response: None,
            },
        );
        put_step(&store, 15, answer("last answer"));

        let texts: Vec<String> = messages(&path)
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
                "assistant: found",
                "user: see this",
                "assistant: last answer",
            ]
        );

        store
            .execute("UPDATE steps SET step_format = 1", [])
            .unwrap();
        let error = messages(&path).unwrap_err().to_string();
        assert!(error.contains("step format 1") && error.contains("Update KISS"));
    }

    #[test]
    fn only_conversations_that_agy_lists_are_described() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("a project");
        let path = dir.path().join("chat.db");
        let store = store(&path, &folder);
        assert!(describe(&path).unwrap().is_none(), "no prompt yet");
        put_prompt(&store, "question");
        let listed = Some((folder.clone(), "question".to_owned()));
        assert_eq!(describe(&path).unwrap(), listed);

        let uri: String = Url::from_file_path(&folder).unwrap().into();
        // The folder can also be in the older field.
        put_metadata(
            &store,
            Metadata {
                workspaces: vec![Workspace {
                    folder_uri: uri.clone(),
                }],
                ..Metadata::default()
            },
        );
        assert_eq!(describe(&path).unwrap(), listed);

        let workspace_uris = vec![uri];
        for hidden in [
            Metadata::default(),
            Metadata {
                parent_conversation_id: "parent".into(),
                workspace_uris: workspace_uris.clone(),
                ..Metadata::default()
            },
            Metadata {
                source: Some(Source {
                    hide_from_conversation_list: true,
                }),
                workspace_uris: workspace_uris.clone(),
                ..Metadata::default()
            },
        ] {
            put_metadata(&store, hidden);
            assert!(describe(&path).unwrap().is_none());
        }

        put_metadata(
            &store,
            Metadata {
                workspace_uris,
                ..Metadata::default()
            },
        );
        store
            .execute("UPDATE trajectory_meta SET trajectory_type = 22", [])
            .unwrap();
        assert!(describe(&path).unwrap().is_none(), "a side question");
    }

    #[test]
    fn the_title_is_read_from_the_annotations() {
        // Written by `agy` 1.6.4.
        assert_eq!(
            title(r#"title:"My \"forked\" chat é"  last_user_view_time:{seconds:1798487927  nanos:396171000}  marked_as_unread:false"#)
                .unwrap(),
            r#"My "forked" chat é"#
        );
        assert_eq!(title(r#"title: "a\nb\\c""#).unwrap(), r"a b\c");
        for none in [
            "",
            r#"title:"""#,
            r#"title:"cut short"#,
            r#"last_user_view_time:{seconds:1}  group_id:"title:""#,
        ] {
            assert_eq!(title(none), None, "{none}");
        }
    }
}
