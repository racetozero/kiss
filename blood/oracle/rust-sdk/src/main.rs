//! Prints what the crate `kiss-sdk` makes of the lines of standard input. `blood/oracle/sdk-cases`
//! prints the same from the Blood package, and `blood/oracle/sdk_check.py` compares them.
//!
//! `requests` reads each line as a command, `answers` as something that the agent sent, `tools`
//! chooses tools, and `bench` measures the dispatcher and the RPC server.

use kiss_sdk::protocol::{Incoming, decode_line, decode_request};
use kiss_sdk::{Client, Command, Session, SessionOptions};
use std::io::BufRead as _;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

fn request(line: &str) -> String {
    match decode_request(line) {
        Ok(request) => format!(
            "ok {} {}",
            request.command.changes_session(),
            serde_json::to_string(&request).unwrap()
        ),
        Err(error) => format!("err {error}"),
    }
}

fn answer(line: &str) -> String {
    match decode_line(line) {
        Ok(Incoming::Response(response)) => {
            format!("response {}", serde_json::to_string(&response).unwrap())
        }
        Ok(Incoming::Event(event)) => format!("event {} {}", event.event_type(), event.to_line()),
        Err(error) => format!("err {error}"),
    }
}

/// Each line is `ALLOW|EXCLUDE|DEFAULTS` with words, and `-` for no list.
fn tools(line: &str) -> String {
    let lists: Vec<Option<Vec<String>>> = line
        .split('|')
        .map(|part| {
            (part != "-").then(|| {
                part.split(' ')
                    .filter(|word| !word.is_empty())
                    .map(str::to_string)
                    .collect()
            })
        })
        .collect();
    let exclude = lists[1].clone().unwrap_or_default();
    format!(
        "{} {}",
        kiss_sdk::tools::select_tool_names(
            lists[0].as_deref(),
            &exclude,
            false,
            lists[2].as_deref()
        )
        .join(" "),
        kiss_sdk::tools::includes_mcp_by_default(
            lists[0].as_deref(),
            &exclude,
            lists[2].as_deref()
        )
    )
}

async fn bench() {
    let directory = std::env::args().nth(2).expect("a directory");
    let provider = kiss_sdk::mock::MockProvider::start(&directory, kiss_sdk::mock::MockScript::text("ok"))
        .await
        .unwrap();
    let session = Session::create(SessionOptions {
        cwd: directory.into(),
        model: Some("mock/mock-1".into()),
        models_file: Some(provider.catalog_path()),
        no_context_files: true,
        ..Default::default()
    })
    .await
    .unwrap();
    for _ in 0..3 {
        let started = Instant::now();
        for _ in 0..100_000 {
            std::hint::black_box(session.execute(Command::Ping {}).await);
        }
        println!("dispatch {} ns", started.elapsed().as_nanos() / 100_000);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    client.set_nodelay(true).unwrap();
    let (server, _) = listener.accept().await.unwrap();
    server.set_nodelay(true).unwrap();
    let (input, output) = server.into_split();
    let task = tokio::spawn(kiss_sdk::rpc::serve_streams(session, input, output));
    let (read, mut write) = client.into_split();
    let mut read = tokio::io::BufReader::new(read);
    let mut codec = Client::new();
    for _ in 0..3 {
        let started = Instant::now();
        for _ in 0..10_000 {
            let (_, line) = codec.encode(Command::Ping {});
            write.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            let mut answer = String::new();
            read.read_line(&mut answer).await.unwrap();
        }
        println!("round trip {} ns", started.elapsed().as_nanos() / 10_000);
    }
    drop(write);
    task.await.unwrap().unwrap();
}

#[tokio::main]
async fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "bench" {
        return bench().await;
    }
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        println!(
            "{}",
            match mode.as_str() {
                "requests" => request(&line),
                "answers" => answer(&line),
                _ => tools(&line),
            }
        );
    }
}
