//! Session files: scripted operations, opening, listing and timings.

use kiss_agent::AgentMessage;
use kiss_ai::{Model, ThinkingLevel, Usage};
use kiss_coding::export::{export_html, export_jsonl};
use kiss_coding::{SessionManager, session_dir};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

fn text(op: &Value, key: &str) -> Option<String> {
    op[key].as_str().map(String::from)
}

fn read<T: serde::de::DeserializeOwned>(op: &Value, key: &str) -> Option<T> {
    (!op[key].is_null()).then(|| serde_json::from_value(op[key].clone()).unwrap())
}

fn openai() -> Model {
    serde_json::from_str(r#"{"id":"gpt-test","name":"GPT","api":"openai-responses","provider":"openai","baseUrl":"https://api.openai.com/v1","reasoning":true,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":100000,"maxTokens":1000}"#).unwrap()
}

/// Everything that the public interface shows.
fn show(m: &SessionManager) {
    println!("header {}", json(m.header()));
    println!(
        "leaf {} count {} name {}",
        json(&m.leaf_id()),
        m.entry_count(),
        json(&m.session_name())
    );
    let (model, level) = m.session_settings();
    println!("model {} level {}", json(&model), json(&level));
    println!("usage {}", json(&m.usage_totals()));
    let context = m.build_session_context();
    println!("context {} {}", m.context_message_count(), json(&context.messages));
    println!("branch {}", json(&m.branch_ids(None)));
    for (index, info) in m.entry_infos().enumerate() {
        let children = m.children(Some(info.id)).map(|c| c.len()).unwrap_or(999);
        println!(
            "{index} {} {} {} children {children} label {}",
            info.kind.name(),
            info.role.map_or("-".into(), |role| format!("{role:?}")),
            info.has_thinking,
            json(&m.label_of(info.id))
        );
    }
    println!("roots {}", m.children(None).map(|c| c.len()).unwrap_or(999));
    if let Some(leaf) = m.leaf_id() {
        let ids = m.branch_ids(None);
        for ancestor in [None, ids.get(ids.len() / 2).copied()] {
            match m.branch_messages_after(leaf, ancestor) {
                Ok(messages) => println!("after {}", json(&messages)),
                Err(error) => println!("after error {error:#}"),
            }
        }
    }
    match m.build_openai_compaction_context(&openai()) {
        Some(c) => println!("openai {} {}", json(&c.replacement_history), json(&c.messages)),
        None => println!("openai none"),
    }
    match m.to_jsonl() {
        Ok(text) => print!("{text}"),
        Err(error) => println!("jsonl error {error:#}"),
    }
}

fn pick(m: &SessionManager, op: &Value, key: &str) -> Option<String> {
    let n = m.entry_count() as u64;
    let k = op[key].as_u64()?;
    (n > 0).then(|| m.entry_ids().nth((k % n) as usize).unwrap().to_string())
}

fn step(m: &mut SessionManager, op: &Value, dir: &Path) {
    let usage: Option<Usage> = read(op, "usage");
    match op["op"].as_str().unwrap() {
        "message" => {
            m.append_message(read(op, "message").unwrap()).unwrap();
        }
        "batch" => m
            .append_messages_with_session_info(
                read::<Vec<AgentMessage>>(op, "messages").unwrap(),
                &text(op, "name").unwrap(),
            )
            .unwrap(),
        "model" => {
            m.append_model_change(&text(op, "provider").unwrap(), &text(op, "model").unwrap())
                .unwrap();
        }
        "level" => {
            m.append_thinking_level_change(ThinkingLevel::parse(op["level"].as_str().unwrap()).unwrap())
                .unwrap();
        }
        "usage" => {
            m.append_usage(
                &text(op, "kind").unwrap(),
                &text(op, "provider").unwrap(),
                &text(op, "model").unwrap(),
                usage.unwrap(),
                text(op, "note"),
            )
            .unwrap();
        }
        "compact" => {
            let mut messages = m.build_session_context().messages;
            let keep = (op["tail"].as_u64().unwrap() as usize).min(messages.len());
            let tail = messages.split_off(messages.len() - keep);
            m.append_compaction(
                text(op, "summary").unwrap(),
                op["before"].as_u64().unwrap(),
                tail,
                usage,
                read(op, "details"),
            )
            .unwrap();
        }
        "branch" => {
            if let Some(id) = pick(m, op, "pick") {
                m.branch(&id).unwrap();
            }
        }
        "root" => m.reset_leaf(),
        "summary" => {
            if let Some(from) = pick(m, op, "from") {
                let to = pick(m, op, "pick");
                m.branch_with_summary(
                    to.as_deref(),
                    &from,
                    text(op, "summary").unwrap(),
                    usage,
                    read(op, "details"),
                )
                .unwrap();
            }
        }
        "label" => {
            if let Some(id) = pick(m, op, "pick") {
                m.append_label(&id, text(op, "label")).unwrap();
            }
        }
        "name" => {
            m.append_session_info(&text(op, "name").unwrap()).unwrap();
        }
        "custom" => {
            m.append_custom(&text(op, "kind").unwrap(), read(op, "data"))
                .unwrap();
        }
        "reopen" => {
            if m.is_persisted() && m.entry_count() > 0 {
                let path = m.session_file().unwrap().to_path_buf();
                *m = SessionManager::open_in(&path, dir.to_path_buf()).unwrap();
                if op["release"] == true {
                    m.release_history();
                }
            }
        }
        "fork_branch" => {
            let through = pick(m, op, "pick");
            *m = m
                .fork_active_branch(through.as_deref(), op["include"] == true)
                .unwrap();
        }
        "fork_from" => {
            if m.is_persisted() && m.entry_count() > 0 {
                let path = m.session_file().unwrap().to_path_buf();
                *m = SessionManager::fork_from(&path, Path::new("/other/place"), Some(dir.to_path_buf()))
                    .unwrap();
            }
        }
        "fork_like" => {
            if m.is_persisted() && m.entry_count() > 0 {
                let path = m.session_file().unwrap().to_path_buf();
                *m = m.fork_like(&path, Path::new("/third: place\\x")).unwrap();
            }
        }
        "child" => *m = m.create_child().unwrap(),
        other => panic!("unknown operation {other}"),
    }
}

/// Runs each case of `cases` and leaves its files in `dir/N`.
pub fn run(cases: &str, dir: &str) {
    for (index, line) in std::fs::read_to_string(cases).unwrap().lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        let folder = Path::new(dir).join(index.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        println!("case {index}");
        let mut m = if case["memory"] == true {
            SessionManager::in_memory(Path::new("/work"))
        } else {
            SessionManager::create(Path::new("/work"), Some(folder.clone())).unwrap()
        };
        for op in case["ops"].as_array().unwrap() {
            step(&mut m, op, &folder);
            if let Some(error) = m.take_save_error() {
                println!("save error {error}");
            }
        }
        show(&m);
        let system = (
            "You <are> \"kiss\" & more".to_string(),
            vec![("read".to_string(), "Read <files>".to_string()), ("x".into(), "".into())],
        );
        export_html(&m, &folder.join("export/plain.html"), None).unwrap();
        export_html(&m, &folder.join("export/system.html"), Some(&system)).unwrap();
        export_jsonl(&m, &folder.join("export/copy.jsonl")).unwrap();
    }
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            out.push(path);
        }
    }
}

/// Opens every session file below `dir`, shows it, and appends one entry.
pub fn open(dir: &str) {
    let mut paths = Vec::new();
    files(Path::new(dir), &mut paths);
    for path in paths {
        let name = path.strip_prefix(dir).unwrap().display().to_string();
        println!("file {name}");
        eprintln!("file {name}");
        let short = |text: String| text.replace(dir, "DIR");
        match SessionManager::open(&path) {
            Ok(mut m) => {
                println!("dir {}", short(m.session_dir().display().to_string()));
                show(&m);
                m.release_history();
                show(&m);
                println!("bytes {}", std::fs::read_to_string(&path).unwrap());
                // After a half written last line the Rust build appends to that line, and the entry
                // is lost for the next reader. The Blood build starts a line of its own.
                let cut = !std::fs::read(&path).unwrap().ends_with(b"\n");
                m.append_custom("oracle", None).unwrap();
                println!("size {}", std::fs::metadata(&path).unwrap().len() + u64::from(cut));
            }
            Err(error) => println!("error {}", short(format!("{error:#}"))),
        }
    }
}

/// Lists the sessions of each folder below `dir`, and resolves some references.
pub fn list(dir: &str, references: &str) {
    let show = |rows: Vec<kiss_coding::SessionListing>| {
        let mut lines: Vec<String> = rows
            .iter()
            .map(|row| {
                format!(
                    "{} {} {} {} {} {}",
                    row.path.strip_prefix(dir).unwrap().display(),
                    row.id,
                    json(&row.name),
                    json(&row.first_message),
                    row.cwd,
                    row.entry_count
                )
            })
            .collect();
        lines.sort();
        println!("{}", lines.join("\n"));
    };
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    folders.sort();
    for folder in &folders {
        println!("folder {}", folder.file_name().unwrap().to_str().unwrap());
        show(SessionManager::list(Path::new("/work"), folder).unwrap());
        show(SessionManager::list_all(folder).unwrap());
    }
    for reference in std::fs::read_to_string(references).unwrap().lines() {
        for folder in &folders {
            match SessionManager::resolve_reference(folder, reference) {
                Ok(path) => println!("{reference} {}", path.display().to_string().replace(dir, "DIR")),
                Err(error) => println!("{reference} error {}", format!("{error:#}").replace(dir, "DIR")),
            }
        }
    }
    let settings = kiss_coding::Settings { session_dir: Some("~/from-settings".into()), ..Default::default() };
    for explicit in [None, Some("~/x//y"), Some("/abs"), Some("  "), Some("rel/ative")] {
        println!("dir {}", session_dir(explicit, &settings).display());
    }
}

/// Reads each line of `path` as a time stamp.
pub fn times(path: &str) {
    for line in std::fs::read_to_string(path).unwrap().lines() {
        match line.parse::<jiff::Timestamp>() {
            Ok(time) => println!("{line} {}", time.as_millisecond()),
            Err(_) => println!("{line} none"),
        }
    }
}

fn median(mut run: impl FnMut()) -> f64 {
    let mut samples: Vec<f64> = (0..11)
        .map(|_| {
            let start = std::time::Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    samples.sort_by(f64::total_cmp);
    samples[5]
}

/// Timings in milliseconds; `what` is `open`, `page`, `list` or `append`.
pub fn bench(what: &str, path: &str) {
    let ms = match what {
        "open" => median(|| {
            std::hint::black_box(SessionManager::open(Path::new(path)).unwrap());
        }),
        "page" => median(|| {
            let mut m = SessionManager::open(Path::new(path)).unwrap();
            m.release_history();
            std::hint::black_box(m);
        }),
        // One process per run: the crate caches rows.
        "list" => {
            let start = std::time::Instant::now();
            println!("{} rows", SessionManager::list_all(Path::new(path)).unwrap().len());
            start.elapsed().as_secs_f64() * 1e3
        }
        "append" => {
            let mut m = SessionManager::create(Path::new("/work"), Some(PathBuf::from(path))).unwrap();
            let start = std::time::Instant::now();
            for index in 0..500 {
                m.append_message(AgentMessage::user(format!("message {index}: deterministic session append benchmark")))
                    .unwrap();
            }
            start.elapsed().as_secs_f64() * 1e3
        }
        // Holds one opened session, for reading the memory of the process.
        "hold" => {
            let mut m = SessionManager::open(Path::new(path)).unwrap();
            m.release_history();
            println!("ready {}", m.entry_count());
            std::thread::sleep(std::time::Duration::from_secs(3));
            0.0
        }
        other => panic!("unknown benchmark {other}"),
    };
    println!("{what} {ms:.3} ms");
}
