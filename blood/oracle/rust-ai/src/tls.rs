//! Servers that need TLS or HTTP/2, which the Blood tests cannot play themselves. Each one runs an
//! oracle program against itself, so both programs meet the same server.
//!
//! `matrix` is the port of `crates/kiss-ai/tests/provider_proxy.rs`: every provider goes through a
//! proxy, past it, or fails on a certificate that it must not trust. `cursor` plays scripted runs of
//! Cursor over HTTP/1 and HTTP/2, and prints what the program sent.

use base64::Engine as _;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const REACHED: &str = r#"{"message":"KISS_PROXY_REACHED","error":{"message":"KISS_PROXY_REACHED"}}"#;

/// A root certificate in a file, and a TLS server that has it.
struct Tls {
    acceptor: tokio_rustls::TlsAcceptor,
    directory: std::path::PathBuf,
}

impl Tls {
    fn new(trusted: bool, alpn: &[&[u8]]) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let names = ["localhost", "127.0.0.1", "provider-proxy.test", "github.com", "api.github.com", "ghe.test", "api.ghe.test", "copilot-api.ghe.test", "api.individual.githubcopilot.com", "api.test", "api.openai.com", "chatgpt.com"].map(String::from);
        let own = rcgen::generate_simple_self_signed(names.to_vec()).unwrap();
        let shown = if trusted { own.cert.clone() } else { rcgen::generate_simple_self_signed(vec!["unrelated-root.test".into()]).unwrap().cert };
        let directory = std::env::temp_dir().join(format!("kiss-oracle-tls-{}-{:?}", std::process::id(), std::time::Instant::now()).replace([' ', '{', '}', ':', ','], ""));
        std::fs::create_dir_all(&directory).unwrap();
        let text = base64::engine::general_purpose::STANDARD.encode(shown.der());
        let lines: Vec<&str> = text.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).unwrap()).collect();
        std::fs::write(directory.join("root.pem"), format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))).unwrap();
        let mut config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![own.cert.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(own.signing_key.serialize_der()).into())
            .unwrap();
        config.alpn_protocols = alpn.iter().map(|name| name.to_vec()).collect();
        Self { acceptor: Arc::new(config).into(), directory }
    }

    /// The program with an environment that knows only this server.
    fn command(&self, program: &str, args: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(program);
        command.kill_on_drop(true).args(args).env_clear();
        for (name, value) in [("PATH", "/usr/bin:/bin"), ("AWS_EC2_METADATA_DISABLED", "true"), ("AWS_ACCESS_KEY_ID", "test-access-key"), ("AWS_SECRET_ACCESS_KEY", "test-secret-key"), ("AWS_REGION", "us-east-1"), ("GOOGLE_CLOUD_PROJECT", "test-project"), ("GOOGLE_CLOUD_LOCATION", "us-central1")] {
            command.env(name, value);
        }
        command.env("HOME", &self.directory).env("SSL_CERT_FILE", self.directory.join("root.pem")).env("SSL_CERT_DIR", &self.directory);
        command
    }
}

impl Drop for Tls {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Reads the head of an HTTP/1 request: its first line and its headers.
async fn read_head(socket: &mut (impl tokio::io::AsyncRead + Unpin)) -> Option<(String, BTreeMap<String, String>)> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.ok()?);
    }
    let head = String::from_utf8(head).unwrap();
    let headers = head.lines().skip(1).filter_map(|line| line.split_once(':')).map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_string())).collect();
    Some((head.lines().next().unwrap().into(), headers))
}

fn case_number(path: &str, header: Option<&str>) -> Option<usize> {
    header.or_else(|| path.split("proxy-case-").nth(1)).and_then(|text| text.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
}

/// The requests of each case: over a WebSocket or not, and what is wrong with them.
#[derive(Default)]
struct Receipts {
    seen: BTreeMap<(usize, bool), usize>,
    problems: Vec<String>,
}

#[derive(Clone, Copy)]
struct Setup {
    proxy: bool,
    bypass: bool,
    trusted: bool,
    alpn: Option<&'static [u8]>,
    cursor: &'static str,
    disconnect: bool,
}

impl Setup {
    fn cursor_http2(&self) -> bool {
        self.cursor == "http2" || self.cursor == "auto" && (!self.proxy || self.alpn == Some(b"h2"))
    }

    fn record(&self, receipts: &Mutex<Receipts>, path: &str, header: Option<&str>, websocket: bool, http2: bool) {
        if path.contains("/GetUsableModels") {
            return;
        }
        let mut receipts = receipts.lock().unwrap();
        let Some(case) = case_number(path, header) else {
            receipts.problems.push(format!("a request without a case: {path}"));
            return;
        };
        *receipts.seen.entry((case, websocket)).or_default() += 1;
        if path.contains("/BidiAppend") && self.cursor_http2() {
            receipts.problems.push("HTTP/2 input went out again through BidiAppend".into());
        }
        if path.contains("AgentService/Run") && (path.contains("/RunSSE") == self.cursor_http2() || http2 != self.cursor_http2()) {
            receipts.problems.push(format!("a wrong way to run: {path} http2={http2}"));
        }
    }

    async fn serve(self, listener: TcpListener, tls: tokio_rustls::TlsAcceptor, receipts: Arc<Mutex<Receipts>>) {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (tls, receipts) = (tls.clone(), receipts.clone());
            tokio::spawn(async move {
                if self.proxy {
                    let (line, _) = read_head(&mut socket).await?;
                    if line != "CONNECT provider-proxy.test:443 HTTP/1.1" {
                        receipts.lock().unwrap().problems.push(format!("a wrong request to the proxy: {line}"));
                        return None;
                    }
                    socket.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.ok()?;
                }
                let handshake = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), socket).await.ok()?;
                let own = &tls.config().alpn_protocols;
                if self.proxy && !own.is_empty() && handshake.client_hello().alpn().is_some_and(|mut names| !names.any(|name| own.iter().any(|known| known == name))) {
                    // Some proxies that read TLS close without an alert when no protocol fits.
                    return None;
                }
                let mut socket = tokio::io::BufReader::new(handshake.into_stream(tls.config().clone()).await.ok()?);
                // The bytes tell the version, because the same port serves both.
                let preface = socket.fill_buf().await.ok()?;
                if preface.is_empty() {
                    return None;
                }
                if preface.starts_with(b"PRI * HTTP/2.0") {
                    self.serve_http2(socket, receipts).await
                } else {
                    self.serve_http1(socket, receipts).await
                }
            });
        }
    }

    async fn serve_http1(self, mut socket: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin, receipts: Arc<Mutex<Receipts>>) -> Option<()> {
        let (line, headers) = read_head(&mut socket).await?;
        let websocket = headers.contains_key("upgrade");
        self.record(&receipts, &line, headers.get("x-kiss-proxy-case").map(String::as_str), websocket, false);
        if websocket {
            let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(headers["sec-websocket-key"].as_bytes());
            let message = br#"{"type":"error","error":{"message":"KISS_PROXY_REACHED"}}"#;
            let mut out = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").into_bytes();
            out.extend([0x81, message.len() as u8]);
            out.extend(message);
            socket.write_all(&out).await.ok()?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            return None;
        }
        let head = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nx-amzn-errortype: ValidationException\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", REACHED.len());
        // Cursor can leave RunSSE when the append fails.
        socket.write_all((head + REACHED).as_bytes()).await.ok()?;
        socket.shutdown().await.ok()
    }

    async fn serve_http2(self, socket: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin, receipts: Arc<Mutex<Receipts>>) -> Option<()> {
        let mut connection = h2::server::handshake(socket).await.ok()?;
        while let Some(Ok((request, mut respond))) = connection.accept().await {
            let path = request.uri().path().to_string();
            self.record(&receipts, &path, request.headers().get("x-kiss-proxy-case").and_then(|v| v.to_str().ok()), false, true);
            if !path.ends_with("AgentService/Run") {
                let head = http::Response::builder().status(400).header("content-type", "application/json").header("x-amzn-errortype", "ValidationException").body(()).unwrap();
                let _ = respond.send_response(head, false).map(|mut out| out.send_data(REACHED.into(), true));
                continue;
            }
            // The first message must arrive while the request is still open.
            let mut input = request.into_body();
            let mut bytes = Vec::new();
            let whole = |bytes: &[u8]| bytes.len() >= 5 && bytes.len() >= 5 + u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
            while !whole(&bytes) {
                let chunk = tokio::select! {
                    chunk = input.data() => chunk,
                    // The connection must be polled for the stream to move.
                    _ = connection.accept() => None,
                };
                let Some(Ok(chunk)) = chunk else { return None };
                let _ = input.flow_control().release_capacity(chunk.len());
                bytes.extend_from_slice(&chunk);
            }
            if self.disconnect {
                // The prompt has arrived. Any request after this is one too many.
                return None;
            }
            let head = http::Response::builder().status(200).header("content-type", "application/connect+proto").body(()).unwrap();
            let mut out = respond.send_response(head, false).ok()?;
            let mut text = b"\x0a\x16\x0a\x14\x0a\x12".to_vec();
            text.extend(b"KISS_PROXY_REACHED");
            for payload in [text, b"\x0a\x02\x72\x00".to_vec()] {
                out.send_data([vec![0], (payload.len() as u32).to_be_bytes().to_vec(), payload].concat().into(), false).ok()?;
            }
            out.send_data(Vec::new().into(), true).ok()?;
        }
        Some(())
    }
}

/// Runs the ten setups of the Rust tests. Answers with the number of failures.
pub async fn matrix(program: &str) -> usize {
    let base = Setup { proxy: false, bypass: false, trusted: true, alpn: None, cursor: "auto", disconnect: false };
    let through = Setup { proxy: true, ..base };
    let setups = [
        ("providers use direct tls", base),
        ("providers use tls interception proxy without alpn", through),
        ("providers respect proxy bypass", Setup { bypass: true, ..base }),
        ("providers reject untrusted proxy certificates", Setup { trusted: false, ..through }),
        ("providers use tls interception proxy with http1 alpn", Setup { alpn: Some(b"http/1.1"), ..through }),
        ("cursor uses http1 through tls interception proxy", Setup { cursor: "http1", ..through }),
        ("cursor uses http1 through tls interception proxy, with alpn", Setup { cursor: "http1", alpn: Some(b"http/1.1"), ..through }),
        ("cursor uses http2 through tls interception proxy with h2 alpn, auto", Setup { alpn: Some(b"h2"), ..through }),
        ("cursor uses http2 through tls interception proxy with h2 alpn, http2", Setup { alpn: Some(b"h2"), cursor: "http2", ..through }),
        ("cursor forced http2 without proxy alpn rejects before input", Setup { cursor: "http2", ..through }),
        ("cursor transport overrides, http1", Setup { cursor: "http1", ..base }),
        ("cursor transport overrides, http2", Setup { cursor: "http2", ..base }),
        ("cursor transport overrides, invalid", Setup { cursor: "invalid", ..base }),
        ("cursor transport overrides, http2 on an http1 proxy", Setup { cursor: "http2", alpn: Some(b"http/1.1"), ..through }),
        ("cursor does not retry after input", Setup { disconnect: true, ..base }),
    ];
    let mut failures = 0;
    for (name, setup) in setups {
        let alpn: Vec<&[u8]> = match (setup.proxy, setup.alpn) {
            (false, _) => vec![b"h2", b"http/1.1"],
            (true, Some(b"h2")) => vec![b"h2", b"http/1.1"],
            (true, Some(protocol)) => vec![protocol],
            (true, None) => Vec::new(),
        };
        let tls = Tls::new(setup.trusted, &alpn);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let receipts: Arc<Mutex<Receipts>> = Default::default();
        let server = tokio::spawn(setup.serve(listener, tls.acceptor.clone(), receipts.clone()));
        let endpoint = if setup.proxy { "https://provider-proxy.test".to_string() } else { format!("https://{address}") };
        let mut command = tls.command(program, &["probe", &endpoint]);
        command.env("KISS_CURSOR_TRANSPORT", setup.cursor).env("NO_PROXY", if setup.bypass { "127.0.0.1,localhost" } else { "" });
        if setup.proxy {
            command.env("HTTPS_PROXY", format!("http://{address}"));
        } else if setup.bypass {
            command.env("HTTPS_PROXY", "http://127.0.0.1:1");
        }
        let done = tokio::time::timeout(Duration::from_secs(300), command.output()).await.expect("the probe hangs").unwrap();
        server.abort();
        let receipts = receipts.lock().unwrap();
        println!("# {name}");
        for problem in &receipts.problems {
            failures += 1;
            println!("PROBLEM {problem}");
        }
        for line in String::from_utf8_lossy(&done.stdout).lines() {
            let probe: Value = serde_json::from_str(line).unwrap();
            let case = probe["case"].as_u64().unwrap() as usize;
            let (provider, api, websocket) = (probe["provider"].as_str().unwrap(), probe["api"].as_str().unwrap(), probe["websocket"] == true);
            let error = probe["error"].as_str().unwrap();
            let requests: usize = receipts.seen.iter().filter(|((seen, _), _)| *seen == case).map(|(_, count)| count).sum();
            let reached = receipts.seen.contains_key(&(case, websocket)) && (api == "bedrock-converse-stream" || error.contains("KISS_PROXY_REACHED"));
            let good = if !setup.trusted {
                requests == 0 && error != "request timed out"
            } else if provider != "cursor" {
                reached
            } else if setup.cursor == "invalid" {
                requests == 0 && error.contains("Use auto, http1, or http2")
            } else if setup.cursor == "http2" && setup.proxy && setup.alpn != Some(b"h2") {
                requests == 0 && error.contains("KISS_CURSOR_TRANSPORT=http1")
            } else if setup.cursor_http2() {
                receipts.seen.get(&(case, false)) == Some(&1) && if setup.disconnect { error.contains("Cursor connection failed") } else { reached }
            } else {
                reached
            };
            println!("{provider} {api}{} {}", if websocket { " websocket" } else { "" }, if good { "good" } else { "BAD" });
            if !good {
                failures += 1;
                eprintln!("{name}: {provider} {api} websocket={websocket}: {requests} requests, {error}");
            }
        }
        if !done.status.success() {
            failures += 1;
            println!("the probe failed: {}", String::from_utf8_lossy(&done.stderr));
        }
    }
    failures
}

/// The fields of a Protobuf message: the number, and the bytes of a field with a length.
fn fields(raw: &[u8]) -> Vec<(u64, Option<&[u8]>)> {
    let mut out = Vec::new();
    let mut at = 0;
    let varint = |at: &mut usize| {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let byte = raw[*at];
            *at += 1;
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return value;
            }
            shift += 7;
        }
    };
    while at < raw.len() {
        let key = varint(&mut at);
        match key & 7 {
            0 => {
                varint(&mut at);
                out.push((key >> 3, None));
            }
            1 => {
                at += 8;
                out.push((key >> 3, None));
            }
            2 => {
                let length = varint(&mut at) as usize;
                out.push((key >> 3, Some(&raw[at..at + length])));
                at += length;
            }
            _ => panic!("an unknown wire type"),
        }
    }
    out
}

fn field(raw: &[u8], number: u64) -> Vec<&[u8]> {
    fields(raw).into_iter().filter(|(n, _)| *n == number).filter_map(|(_, bytes)| bytes).collect()
}

fn framed(payload: &[u8]) -> Vec<u8> {
    [&[0], &(payload.len() as u32).to_be_bytes()[..], payload].concat()
}

/// A run of Cursor that follows a script: each step goes out when the program has finished so many
/// exchanges.
struct Script {
    steps: Vec<Value>,
    next: usize,
    due: usize,
    done: usize,
    messages: Vec<Vec<u8>>,
}

impl Script {
    /// Takes one message of the program, and answers what the server says now. `None` is the end.
    fn take(&mut self, message: Vec<u8>) -> Vec<Option<Vec<u8>>> {
        let kind = fields(&message).first().map_or(0, |(number, _)| *number);
        // The signs of life depend on the clock.
        let beat = kind == 7 || kind == 5 && field(&message, 5).iter().any(|inner| !field(inner, 3).is_empty());
        if !beat {
            self.done += usize::from(kind != 2);
            self.messages.push(message);
        }
        let mut out = Vec::new();
        while self.next < self.steps.len() && self.done >= self.due {
            let step = &self.steps[self.next];
            self.next += 1;
            if step["blobs"] == true {
                // Ask for every blob that the first message names.
                let run = field(&self.messages[0], 1)[0];
                let user = field(field(field(run, 2)[0], 1)[0], 1)[0];
                let mut ids: Vec<&[u8]> = field(field(run, 1)[0], 1);
                ids.extend(field(user, 10));
                for (number, id) in ids.iter().enumerate() {
                    let ask = [&[8, number as u8 + 1, 0x12, id.len() as u8 + 2, 0x0a, id.len() as u8], *id].concat();
                    out.push(Some(framed(&[&[0x22, ask.len() as u8][..], &ask].concat())));
                }
                self.due += ids.len();
            } else {
                out.push(Some(hex(step["send"].as_str().unwrap())));
                self.due += step["wait"].as_u64().unwrap() as usize;
            }
        }
        if self.next == self.steps.len() && self.done >= self.due {
            out.push(None);
        }
        out
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
}

struct CursorServer {
    cases: Vec<Value>,
    scripts: Vec<Mutex<Script>>,
    /// Where the reply of an HTTP/1 run waits for the messages of the program.
    replies: Vec<(tokio::sync::mpsc::UnboundedSender<Option<Vec<u8>>>, tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<Option<Vec<u8>>>>)>,
    log: Mutex<Vec<Vec<String>>>,
}

impl CursorServer {
    /// The case and the method in `/case-3/agent.v1.AgentService/Run`.
    fn target(path: &str) -> Option<(usize, String)> {
        let rest = path.split("/proxy-case-").nth(1)?;
        Some((rest.split('/').next()?.parse().ok()?, rest.rsplit('/').next()?.to_string()))
    }

    fn unary(&self, case: usize, method: &str) -> Vec<u8> {
        if method == "GetDefaultModelForCli" { hex(self.cases[case]["defaultModel"].as_str().unwrap_or_default()) } else { Vec::new() }
    }

    async fn http1(self: Arc<Self>, mut socket: tokio::net::TcpStream) -> Option<()> {
        let (line, headers) = read_head(&mut socket).await?;
        let mut body = vec![0; headers.get("content-length").map_or(0, |v| v.parse().unwrap())];
        socket.read_exact(&mut body).await.ok()?;
        let (case, method) = Self::target(line.split(' ').nth(1)?)?;
        self.note(case, &method, headers.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        if method == "RunSSE" {
            if self.cases[case]["refuse"] == true {
                // The refusal of the first message must come before the head of this reply.
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/connect+proto\r\nTransfer-Encoding: chunked\r\n\r\n").await.ok()?;
            let mut replies = self.replies[case].1.lock().await;
            while let Some(Some(bytes)) = replies.recv().await {
                socket.write_all(&[format!("{:x}\r\n", bytes.len()).as_bytes(), &bytes, b"\r\n"].concat()).await.ok()?;
            }
            return socket.write_all(b"0\r\n\r\n").await.ok();
        }
        let mut status = "200 OK";
        if method == "BidiAppend" {
            let message = field(&body, 4).first().map_or(Vec::new(), |m| m.to_vec());
            let out = self.scripts[case].lock().unwrap().take(message);
            for reply in out {
                let _ = self.replies[case].0.send(reply);
            }
            if self.cases[case]["refuse"] == true {
                status = "403 Forbidden";
            }
        }
        let reply = self.unary(case, &method);
        socket.write_all(&[format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.len()).as_bytes(), &reply].concat()).await.ok()
    }

    fn note<'a>(&self, case: usize, method: &str, headers: impl Iterator<Item = (&'a str, &'a str)>) {
        let mut shown: Vec<String> = headers
            .filter(|(name, _)| name.starts_with("x-") || matches!(*name, "content-type" | "authorization" | "connect-protocol-version"))
            .map(|(name, value)| format!("{name}: {}", if name == "x-request-id" { "random" } else { value }))
            .collect();
        shown.sort();
        shown.dedup();
        let line = format!("{method} {}", shown.join(", "));
        let mut log = self.log.lock().unwrap();
        // How often the program appends depends on the clock.
        if !log[case].contains(&line) {
            log[case].push(line);
        }
    }

    async fn http2(self: Arc<Self>, socket: tokio::net::TcpStream, tls: tokio_rustls::TlsAcceptor) -> Option<()> {
        let mut connection = h2::server::handshake(tls.accept(socket).await.ok()?).await.ok()?;
        while let Some(Ok((request, mut respond))) = connection.accept().await {
            let own = self.clone();
            tokio::spawn(async move {
                let (case, method) = Self::target(request.uri().path())?;
                own.note(case, &method, request.headers().iter().map(|(k, v)| (k.as_str(), v.to_str().unwrap())));
                let head = http::Response::builder().status(200).header("content-type", "application/connect+proto").body(()).unwrap();
                let mut out = respond.send_response(head, false).ok()?;
                if method != "Run" {
                    return out.send_data(own.unary(case, &method).into(), true).ok();
                }
                let mut input = request.into_body();
                let mut bytes = Vec::new();
                while let Some(Ok(chunk)) = input.data().await {
                    let _ = input.flow_control().release_capacity(chunk.len());
                    bytes.extend_from_slice(&chunk);
                    while bytes.len() >= 5 {
                        let end = 5 + u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
                        if bytes.len() < end {
                            break;
                        }
                        let message = bytes[5..end].to_vec();
                        bytes.drain(..end);
                        let replies = own.scripts[case].lock().unwrap().take(message);
                        for reply in replies {
                            let last = reply.is_none();
                            out.send_data(reply.unwrap_or_default().into(), last).ok()?;
                        }
                    }
                }
                Some(())
            });
        }
        Some(())
    }
}

/// Plays the runs in `path` for the program, first over HTTP/1 and then over HTTP/2, and prints the
/// messages that it sent.
pub async fn cursor(path: &str, program: &str) {
    let cases: Vec<Value> = std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    for http2 in [false, true] {
        let tls = Tls::new(true, &[b"h2"]);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = Arc::new(CursorServer {
            scripts: cases.iter().map(|case| Mutex::new(Script { steps: case["steps"].as_array().unwrap().clone(), next: 0, due: 1, done: 0, messages: Vec::new() })).collect(),
            replies: cases.iter().map(|_| tokio::sync::mpsc::unbounded_channel()).map(|(tx, rx)| (tx, tokio::sync::Mutex::new(rx))).collect(),
            log: Mutex::new(vec![Vec::new(); cases.len()]),
            cases: cases.clone(),
        });
        let (own, acceptor) = (server.clone(), tls.acceptor.clone());
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let (own, acceptor) = (own.clone(), acceptor.clone());
                tokio::spawn(async move { if http2 { own.http2(socket, acceptor).await } else { own.http1(socket).await } });
            }
        });
        let endpoint = format!("{}://{address}", if http2 { "https" } else { "http" });
        // The program reads the files that the tool results name from its directory.
        let folder = std::path::Path::new(path).with_file_name("cursor-files");
        let done = tls.command(program, &["cursor", path, &endpoint]).current_dir(folder).env("SHELL", "/bin/zsh").output();
        let done = tokio::time::timeout(Duration::from_secs(200), done).await.expect("the program hangs").unwrap();
        task.abort();
        println!("== http2={http2}\n{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
        for (number, script) in server.scripts.iter().enumerate() {
            println!("# sent {number}");
            // The first two requests of an HTTP/1 run go out at once.
            server.log.lock().unwrap()[number].sort();
            for line in &server.log.lock().unwrap()[number] {
                println!("{line}");
            }
            for message in &script.lock().unwrap().messages {
                println!("{}", shown(message));
            }
        }
    }
}

/// Runs the flows that go to fixed hosts. The program reaches them through a proxy, which is this
/// server, so nothing leaves the computer. Prints the requests and what the program said.
pub async fn hosts(path: &str, program: &str) {
    for (number, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        let tls = Tls::new(true, &[b"http/1.1"]);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let log: Arc<Mutex<Vec<String>>> = Default::default();
        let (seen, acceptor) = (log.clone(), tls.acceptor.clone());
        let mut replies = case["replies"].as_array().unwrap().clone().into_iter();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let Some((connect, _)) = read_head(&mut socket).await else { continue };
                socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                let Ok(mut socket) = acceptor.accept(socket).await else { continue };
                let Some((line, headers)) = read_head(&mut socket).await else { continue };
                let mut body = vec![0; headers.get("content-length").map_or(0, |v| v.parse().unwrap())];
                socket.read_exact(&mut body).await.unwrap();
                let mut lines = vec![format!("> {} {line}", connect.split(' ').nth(1).unwrap())];
                for (name, value) in headers.iter().filter(|(name, value)| !matches!(name.as_str(), "host" | "accept-encoding" | "connection") && !(*name == "accept" && *value == "*/*")) {
                    let random = matches!(name.as_str(), "x-client-request-id" | "session-id") && value.len() == 32 || name == "x-codex-installation-id";
                    lines.push(format!("> {name}: {}", if random { "random" } else { value }));
                }
                lines.push(format!("> {}", String::from_utf8_lossy(&body)));
                seen.lock().unwrap().push(lines.join("\n"));
                let reply = replies.next().unwrap_or_else(|| serde_json::json!(["500 Internal Server Error", "no more replies"]));
                let body = reply[1].as_str().map_or_else(|| reply[1].to_string(), String::from);
                let more = reply[2].as_str().unwrap_or_default();
                let _ = socket.write_all(format!("HTTP/1.1 {}\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", reply[0].as_str().unwrap(), body.len()).as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let file = tls.directory.join("case.json");
        std::fs::write(&file, line).unwrap();
        let done = tls.command(program, &["hosted", file.to_str().unwrap()]).env("HTTPS_PROXY", format!("http://{address}")).output();
        let done = tokio::time::timeout(Duration::from_secs(60), done).await.expect("the program hangs").unwrap();
        task.abort();
        println!("# {number} {}\n{}\n{}{}", case["flow"].as_str().unwrap(), log.lock().unwrap().join("\n"), String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    }
}

/// The bytes of a message, with its random IDs left out.
fn shown(message: &[u8]) -> String {
    let mut out = message.to_vec();
    for at in 0..out.len().saturating_sub(35) {
        let id = &out[at..at + 36];
        if id.iter().enumerate().all(|(i, byte)| if matches!(i, 8 | 13 | 18 | 23) { *byte == b'-' } else { byte.is_ascii_hexdigit() }) {
            out[at..at + 36].copy_from_slice(b"RANDOM-UUID-RANDOM-UUID-RANDOM-UUID-");
        }
    }
    out.iter().map(|byte| format!("{byte:02x}")).collect()
}
