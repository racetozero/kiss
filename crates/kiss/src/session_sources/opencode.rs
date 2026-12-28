//! Reads the sessions of OpenCode 1.x and 2.x.
//!
//! Both keep all sessions in `opencode.db`, but in different tables: 1.x in
//! `session`, `message` and `part`, and 2.x in `session_v2`, `session_message`
//! and `session_part`. The first start of 2.x copies the 1.x sessions once. If
//! the user runs both, each writes only its own tables, so the newer copy of a
//! session is the correct one.

use super::{agent_store, content_text, message};
use anyhow::Result;
use kiss_agent::AgentMessage;
use rusqlite::Connection;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tables {
    V1,
    V2,
}

#[derive(Debug, Clone)]
pub(crate) struct Session {
    store: PathBuf,
    pub(super) id: String,
    tables: Tables,
}

pub(super) struct Listing {
    pub(super) session: Session,
    pub(super) title: String,
    pub(super) cwd: PathBuf,
    pub(super) updated_ms: u64,
}

/// Lists the sessions that OpenCode shows: not archived, and not a subagent.
/// Sessions without a prompt are left out.
pub(super) fn list(path: &Path) -> Result<Vec<Listing>> {
    let store = agent_store::open(path)?;
    let (v1, v2) = (
        has_table(&store, "session")?,
        has_table(&store, "session_v2")?,
    );
    let mut listings = Vec::new();
    if v2 {
        let newest = if v1 {
            "NOT EXISTS (SELECT 1 FROM session o WHERE o.id = s.id AND o.time_updated > s.time_updated)"
        } else {
            "true"
        };
        // A new session gets its title after the first answer.
        let sql = format!(
            "SELECT s.id, s.directory, s.time_updated, COALESCE(NULLIF(s.title, ''),
                 (SELECT json_extract(m.data, '$.text') FROM session_message m
                  WHERE m.session_id = s.id AND m.type = 'user' ORDER BY m.seq LIMIT 1), s.id)
             FROM session_v2 s
             WHERE s.parent_id IS NULL AND s.time_archived IS NULL AND {newest}
                 AND EXISTS (SELECT 1 FROM session_message m
                             WHERE m.session_id = s.id AND m.type = 'user')"
        );
        add_listings(&mut listings, &store, path, Tables::V2, &sql)?;
    }
    if v1 {
        // After the copy, an old session without a 2.x row was deleted in 2.x.
        let newest = if v2 {
            "CASE WHEN EXISTS (SELECT 1 FROM session_v2 n WHERE n.id = s.id)
                 THEN s.time_updated > (SELECT n.time_updated FROM session_v2 n WHERE n.id = s.id)
                 ELSE s.time_updated > COALESCE((SELECT time_updated FROM kv
                     WHERE key = 'migration.v1-v2' AND json_extract(value, '$.phase') = 'completed'), -1)
             END"
        } else {
            "true"
        };
        let sql = format!(
            "SELECT s.id, s.directory, s.time_updated, s.title FROM session s
             WHERE s.parent_id IS NULL AND s.time_archived IS NULL AND {newest}
                 AND EXISTS (SELECT 1 FROM message m WHERE m.session_id = s.id
                             AND json_extract(m.data, '$.role') = 'user')"
        );
        add_listings(&mut listings, &store, path, Tables::V1, &sql)?;
    }
    Ok(listings)
}

fn has_table(store: &Connection, name: &str) -> rusqlite::Result<bool> {
    store.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn add_listings(
    listings: &mut Vec<Listing>,
    store: &Connection,
    path: &Path,
    tables: Tables,
    sql: &str,
) -> Result<()> {
    let mut statement = store.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        listings.push(Listing {
            session: Session {
                store: path.to_owned(),
                id: row.get(0)?,
                tables,
            },
            cwd: PathBuf::from(row.get::<_, String>(1)?),
            updated_ms: row.get::<_, i64>(2)?.max(0) as u64,
            title: row.get(3)?,
        });
    }
    Ok(())
}

pub(super) fn messages(session: &Session) -> Result<Vec<AgentMessage>> {
    let store = agent_store::open(&session.store)?;
    let messages = match session.tables {
        Tables::V1 => v1_messages(&store, &session.id)?,
        Tables::V2 => v2_messages(&store, &session.id)?,
    };
    Ok(messages
        .into_iter()
        .filter_map(|(role, text)| message(&role, text, "opencode"))
        .collect())
}

/// Reads the text parts. Synthetic and ignored parts are not from the user or
/// the model. `/undo` hides a message, and all after it, until the next prompt;
/// it can also hide only the last parts of a message.
fn v1_messages(store: &Connection, id: &str) -> Result<Vec<(String, String)>> {
    let mut statement = store.prepare(
        "SELECT m.id, json_extract(m.data, '$.role'), json_extract(p.data, '$.text')
         FROM session s
             JOIN message m ON m.session_id = s.id
             JOIN part p ON p.message_id = m.id
             LEFT JOIN message u ON u.id = json_extract(s.revert, '$.messageID')
         WHERE s.id = ?1
             AND json_extract(p.data, '$.type') = 'text'
             AND NOT COALESCE(json_extract(p.data, '$.synthetic'), false)
             AND NOT COALESCE(json_extract(p.data, '$.ignored'), false)
             AND (u.id IS NULL
                 OR (m.time_created, m.id) < (u.time_created, u.id)
                 OR (m.id = u.id AND p.id < json_extract(s.revert, '$.partID')))
         ORDER BY m.time_created, m.id, p.id",
    )?;
    let mut rows = statement.query([id])?;
    let mut messages: Vec<(String, String)> = Vec::new();
    let mut last = String::new();
    while let Some(row) = rows.next()? {
        let message: String = row.get(0)?;
        let text: String = row.get(2)?;
        match messages.last_mut() {
            Some((_, joined)) if last == message => {
                joined.push('\n');
                joined.push_str(&text);
            }
            _ => messages.push((row.get(1)?, text)),
        }
        last = message;
    }
    Ok(messages)
}

/// Reads prompts from their messages, and answers from the parts. Releases
/// before October 2026 saved the parts of an answer in the message itself.
fn v2_messages(store: &Connection, id: &str) -> Result<Vec<(String, String)>> {
    let mut parts = if has_table(store, "session_part")? {
        Some(store.prepare(
            "SELECT data FROM session_part WHERE message_id = ?1 AND type = 'text' ORDER BY ordinal",
        )?)
    } else {
        None
    };
    let mut statement = store.prepare(
        "SELECT m.id, m.type, m.data FROM session_v2 s
             JOIN session_message m ON m.session_id = s.id
             LEFT JOIN session_message u ON u.id = json_extract(s.revert, '$.messageID')
         WHERE s.id = ?1 AND m.type IN ('user', 'assistant') AND (u.id IS NULL OR m.seq < u.seq)
         ORDER BY m.seq",
    )?;
    let mut rows = statement.query([id])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let role: String = row.get(1)?;
        let mut data: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let text = if role == "user" {
            data["text"].as_str().unwrap_or_default().to_owned()
        } else {
            let mut content = Vec::new();
            if let Some(parts) = &mut parts {
                let mut rows = parts.query([row.get::<_, String>(0)?])?;
                while let Some(part) = rows.next()? {
                    content.push(serde_json::from_str(&part.get::<_, String>(0)?)?);
                }
            }
            if let Value::Array(inline) = data["content"].take() {
                content.extend(inline);
            }
            content_text(&Value::Array(content), &["text"])
        };
        messages.push((role, text));
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns of OpenCode 1.19.6 that KISS reads.
    const V1: &str = "
        CREATE TABLE session (id text PRIMARY KEY, parent_id text, directory text NOT NULL,
            title text NOT NULL, revert text, time_updated integer NOT NULL, time_archived integer);
        CREATE TABLE message (id text PRIMARY KEY, session_id text NOT NULL,
            time_created integer NOT NULL, data text NOT NULL);
        CREATE TABLE part (id text PRIMARY KEY, message_id text NOT NULL, data text NOT NULL);
        INSERT INTO session VALUES ('one', NULL, '/project', 'First', NULL, 10, NULL);
        INSERT INTO message VALUES
            ('m1', 'one', 1, '{\"role\":\"user\"}'), ('m2', 'one', 2, '{\"role\":\"assistant\"}'),
            ('m0', 'one', 3, '{\"role\":\"user\"}'), ('m4', 'one', 4, '{\"role\":\"assistant\"}');
        INSERT INTO part VALUES
            ('p1', 'm1', '{\"type\":\"text\",\"text\":\"question\"}'),
            ('p2', 'm1', '{\"type\":\"text\",\"text\":\"a file\",\"synthetic\":true}'),
            ('p3', 'm2', '{\"type\":\"reasoning\",\"text\":\"hidden\"}'),
            ('p4', 'm2', '{\"type\":\"text\",\"text\":\"looking\"}'),
            ('p5', 'm2', '{\"type\":\"tool\",\"tool\":\"bash\"}'),
            ('p6', 'm2', '{\"type\":\"text\",\"text\":\"found\"}'),
            ('p7', 'm0', '{\"type\":\"text\",\"text\":\"next\"}'),
            ('p8', 'm0', '{\"type\":\"text\",\"text\":\"not sent\",\"ignored\":true}'),
            ('p9', 'm4', '{\"type\":\"text\",\"text\":\"last answer\"}');";

    /// The columns of OpenCode 2.6.7 that KISS reads.
    const V2: &str = "
        CREATE TABLE session_v2 (id text PRIMARY KEY, parent_id text, directory text NOT NULL,
            title text, revert text, time_updated integer NOT NULL, time_archived integer);
        CREATE TABLE session_message (id text PRIMARY KEY, session_id text NOT NULL,
            type text NOT NULL, seq integer NOT NULL, data text NOT NULL);
        CREATE TABLE kv (key text PRIMARY KEY, value text NOT NULL, time_updated integer NOT NULL);
        INSERT INTO session_v2 VALUES ('two', NULL, '/project', NULL, NULL, 20, NULL);
        INSERT INTO session_message VALUES
            ('n1', 'two', 'user', 4, '{\"text\":\"question\"}'),
            ('n2', 'two', 'assistant', 7, '{\"content\":[{\"type\":\"text\",\"text\":\"inline\"}]}'),
            ('n3', 'two', 'synthetic', 8, '{\"text\":\"not from the user\"}'),
            ('n4', 'two', 'idle', 9, '{\"outcome\":\"succeeded\"}'),
            ('n5', 'two', 'user', 12, '{\"text\":\"next\"}'),
            ('n6', 'two', 'assistant', 13, '{\"content\":[]}');";

    const V2_PARTS: &str = "
        CREATE TABLE session_part (message_id text NOT NULL, ordinal integer NOT NULL,
            type text NOT NULL, data text NOT NULL, PRIMARY KEY (message_id, ordinal));
        INSERT INTO session_part VALUES
            ('n6', 2, 'text', '{\"type\":\"text\",\"text\":\"found\"}'),
            ('n6', 0, 'text', '{\"type\":\"text\",\"text\":\"looking\"}'),
            ('n6', 1, 'tool', '{\"type\":\"tool\",\"name\":\"shell\"}');";

    fn store(sql: &[&str]) -> (tempfile::TempDir, PathBuf, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.db");
        let store = Connection::open(&path).unwrap();
        store.execute_batch(&sql.concat()).unwrap();
        (dir, path, store)
    }

    fn listed(path: &Path) -> Vec<(String, String, Tables)> {
        let mut listed: Vec<_> = list(path)
            .unwrap()
            .into_iter()
            .map(|item| (item.session.id, item.title, item.session.tables))
            .collect();
        listed.sort_by(|left, right| left.0.cmp(&right.0));
        listed
    }

    fn import(path: &Path, id: &str, tables: Tables) -> Vec<String> {
        messages(&Session {
            store: path.to_owned(),
            id: id.into(),
            tables,
        })
        .unwrap()
        .iter()
        .map(|message| match message {
            AgentMessage::User(user) => format!("user: {}", user.content.as_text()),
            AgentMessage::Assistant(answer) => format!("assistant: {}", answer.text()),
            _ => panic!("an import has only user and assistant messages"),
        })
        .collect()
    }

    #[test]
    fn version_1_imports_text_parts_up_to_an_undo() {
        let (_dir, path, store) = store(&[V1]);
        assert_eq!(listed(&path), [("one".into(), "First".into(), Tables::V1)]);
        let all = [
            "user: question",
            "assistant: looking\nfound",
            "user: next",
            "assistant: last answer",
        ];
        assert_eq!(import(&path, "one", Tables::V1), all);

        let undo = |revert: &str| {
            store
                .execute("UPDATE session SET revert = ?1", [revert])
                .unwrap();
            import(&path, "one", Tables::V1)
        };
        assert_eq!(undo(r#"{"messageID":"m0"}"#), all[..2]);
        assert_eq!(
            undo(r#"{"messageID":"m2","partID":"p5"}"#),
            ["user: question", "assistant: looking"]
        );
    }

    #[test]
    fn version_2_imports_prompts_and_answers_up_to_an_undo() {
        let (_dir, path, store) = store(&[V2]);
        // Without a title, the first prompt is the title.
        assert_eq!(
            listed(&path),
            [("two".into(), "question".into(), Tables::V2)]
        );
        let early = ["user: question", "assistant: inline", "user: next"];
        assert_eq!(import(&path, "two", Tables::V2), early);

        store.execute_batch(V2_PARTS).unwrap();
        assert_eq!(
            import(&path, "two", Tables::V2),
            [&early[..], &["assistant: looking\nfound"]].concat()
        );
        store
            .execute(
                "UPDATE session_v2 SET revert = '{\"messageID\":\"n5\"}'",
                [],
            )
            .unwrap();
        assert_eq!(import(&path, "two", Tables::V2), early[..2]);
    }

    #[test]
    fn hidden_sessions_are_not_listed() {
        for (sql, table, prompt) in [
            (
                V1,
                "session",
                "UPDATE message SET data = '{\"role\":\"assistant\"}'",
            ),
            (
                V2,
                "session_v2",
                "DELETE FROM session_message WHERE type = 'user'",
            ),
        ] {
            for hide in [
                &format!("UPDATE {table} SET parent_id = 'parent'"),
                &format!("UPDATE {table} SET time_archived = 1"),
                prompt,
            ] {
                let (_dir, path, store) = store(&[sql]);
                assert_eq!(listed(&path).len(), 1);
                store.execute(hide, []).unwrap();
                assert!(listed(&path).is_empty(), "{hide}");
            }
        }
    }

    #[test]
    fn the_newer_copy_of_a_session_is_listed_when_both_versions_run() {
        let (_dir, path, store) = store(&[V1, V2]);
        let one = |title: &str, tables| ("one".to_owned(), title.to_owned(), tables);
        let two = ("two".to_owned(), "question".to_owned(), Tables::V2);
        // 2.x did not copy the session yet.
        assert_eq!(listed(&path), [one("First", Tables::V1), two.clone()]);

        // The copy has the same time.
        store
            .execute_batch(
                "INSERT INTO session_v2 VALUES ('one', NULL, '/project', 'Copy', NULL, 10, NULL);
                 INSERT INTO session_message VALUES ('c1', 'one', 'user', 1, '{\"text\":\"question\"}');
                 INSERT INTO kv VALUES ('migration.v1-v2', '{\"phase\":\"completed\"}', 15);",
            )
            .unwrap();
        assert_eq!(listed(&path), [one("Copy", Tables::V2), two.clone()]);

        // 1.x continued it after the copy.
        store
            .execute("UPDATE session SET time_updated = 30", [])
            .unwrap();
        assert_eq!(listed(&path), [one("First", Tables::V1), two.clone()]);

        // 1.x made it after the copy, and then: 2.x deleted it.
        store
            .execute("DELETE FROM session_v2 WHERE id = 'one'", [])
            .unwrap();
        assert_eq!(listed(&path), [one("First", Tables::V1), two.clone()]);
        store
            .execute("UPDATE session SET time_updated = 10", [])
            .unwrap();
        assert_eq!(listed(&path), [two]);
    }
}
