//! Requests against scripted servers on the loopback interface.

use bytes::Bytes;
use kiss_net::{Method, StatusCode};
use std::pin::Pin;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

async fn server() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

/// Reads one request with a body of the length that its head names.
async fn read_request(socket: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        assert!(
            socket.read_buf(&mut bytes).await.unwrap() > 0,
            "the client closed early"
        );
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")?
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            if body.len() >= length {
                return text;
            }
        }
    }
}

async fn reply(socket: &mut TcpStream, head: &str, body: &str) {
    let text = format!(
        "HTTP/1.1 {head}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(text.as_bytes()).await.unwrap();
}

fn causes(error: &dyn std::error::Error) -> String {
    match error.source() {
        Some(source) => format!("{error}: {}", causes(source)),
        None => error.to_string(),
    }
}

#[tokio::test]
async fn requests_reuse_the_connection_and_send_what_was_asked() {
    let (listener, url) = server().await;
    let serve = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let first = read_request(&mut socket).await;
        reply(&mut socket, "200 OK\r\nx-one: a\r\nx-one: b", "{\"n\":1}").await;
        let second = read_request(&mut socket).await;
        reply(&mut socket, "404 Not Found", "gone").await;
        (first, second)
    });
    let client = kiss_net::client().build().unwrap();
    let response = client
        .post(format!("{url}/a?x=1").as_str())
        .query(&[("q", "a b"), ("r", "&")])
        .header("x-empty", "")
        .bearer_auth("token")
        .json(&serde_json::json!({"k": "v"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get_all("x-one").iter().count(), 2);
    assert_eq!(response.json::<serde_json::Value>().await.unwrap()["n"], 1);
    let response = client.get(url.as_str()).send().await.unwrap();
    let error = response.error_for_status_ref().unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("HTTP status client error (404 Not Found) for url ({url}/)")
    );
    assert_eq!(response.text().await.unwrap(), "gone");
    let (first, second) = serve.await.unwrap();
    let first = first.to_ascii_lowercase();
    assert!(
        first.starts_with("post /a?x=1&q=a+b&r=%26 http/1.1\r\n"),
        "{first}"
    );
    for line in [
        "authorization: bearer token",
        "x-empty:",
        "content-type: application/json",
        "accept: */*",
    ] {
        assert!(
            first.lines().any(|sent| sent.trim_end() == line),
            "{line} in {first}"
        );
    }
    assert!(!first.contains("expect:"));
    assert!(first.ends_with("{\"k\":\"v\"}"));
    assert!(second.starts_with("GET / HTTP/1.1\r\n"), "{second}");
}

#[tokio::test]
async fn a_body_arrives_in_pieces_while_the_server_still_sends() {
    let (listener, url) = server().await;
    let (go, mut wait) = tokio::sync::mpsc::channel::<()>(1);
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
            .await
            .unwrap();
        for piece in ["one", "two", "three"] {
            socket
                .write_all(format!("{:x}\r\n{piece}\r\n", piece.len()).as_bytes())
                .await
                .unwrap();
            wait.recv().await;
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    });
    let mut response = kiss_net::client()
        .build()
        .unwrap()
        .get(url.as_str())
        .send()
        .await
        .unwrap();
    for piece in ["one", "two", "three"] {
        assert_eq!(response.chunk().await.unwrap().unwrap(), piece);
        go.send(()).await.unwrap();
    }
    assert_eq!(response.chunk().await.unwrap(), None);
}

#[tokio::test]
async fn a_large_body_goes_both_ways() {
    let (listener, url) = server().await;
    let sent = "x".repeat(3 << 20);
    let expected = sent.clone();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        let body = request.split_once("\r\n\r\n").unwrap().1;
        assert!(body == expected);
        reply(&mut socket, "200 OK", body).await;
    });
    let response = kiss_net::client()
        .build()
        .unwrap()
        .post(url.as_str())
        .body(sent.clone())
        .send()
        .await
        .unwrap();
    assert!(response.text().await.unwrap() == sent);
}

#[tokio::test]
async fn a_streamed_body_goes_out_while_the_reply_comes_in() {
    let (listener, url) = server().await;
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut seen = Vec::new();
        while !seen.ends_with(b"ping\r\n") {
            socket.read_buf(&mut seen).await.unwrap();
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n4\r\npong\r\n")
            .await
            .unwrap();
        while !seen.ends_with(b"0\r\n\r\n") {
            socket.read_buf(&mut seen).await.unwrap();
        }
        socket.write_all(b"3\r\nend\r\n0\r\n\r\n").await.unwrap();
    });
    let (send, receive) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
    struct Channel(tokio::sync::mpsc::UnboundedReceiver<Result<Bytes, std::io::Error>>);
    impl futures_core::Stream for Channel {
        type Item = Result<Bytes, std::io::Error>;
        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.0.poll_recv(cx)
        }
    }
    send.send(Ok("ping".into())).unwrap();
    let mut response = kiss_net::client()
        .build()
        .unwrap()
        .post(url.as_str())
        .body(kiss_net::Body::wrap_stream(Channel(receive)))
        .send()
        .await
        .unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap(), "pong");
    drop(send);
    assert_eq!(response.chunk().await.unwrap().unwrap(), "end");
    assert_eq!(response.chunk().await.unwrap(), None);
}

#[tokio::test]
async fn redirects_change_the_method_and_drop_secrets_for_another_origin() {
    let (other, other_url) = server().await;
    let (listener, url) = server().await;
    let location = format!("{other_url}/next#part");
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        reply(
            &mut socket,
            &format!("303 See Other\r\nlocation: {location}"),
            "",
        )
        .await;
    });
    let serve = tokio::spawn(async move {
        let (mut socket, _) = other.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        reply(&mut socket, "200 OK", "there").await;
        request
    });
    let response = kiss_net::client()
        .build()
        .unwrap()
        .post(url.replace("http://", "http://user:secret@"))
        .bearer_auth("secret")
        .body("data")
        .send()
        .await
        .unwrap();
    assert_eq!(response.url().path(), "/next");
    assert_eq!(response.text().await.unwrap(), "there");
    let request = serve.await.unwrap();
    assert!(request.starts_with("GET /next HTTP/1.1\r\n"), "{request}");
    let request = request.to_ascii_lowercase();
    assert!(!request.contains("secret") && !request.contains("content-type"));
    assert!(request.contains(&format!("referer: {url}")), "{request}");
}

#[tokio::test]
async fn without_redirects_the_redirect_is_the_reply() {
    let (listener, url) = server().await;
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        reply(&mut socket, "302 Found\r\nlocation: /elsewhere", "").await;
    });
    let client = kiss_net::client()
        .redirect(kiss_net::redirect::Policy::none())
        .build()
        .unwrap();
    assert_eq!(
        client.get(url.as_str()).send().await.unwrap().status(),
        StatusCode::FOUND
    );
}

#[tokio::test]
async fn failures_have_the_words_of_the_earlier_client() {
    let (listener, url) = server().await;
    let client = kiss_net::client().build().unwrap();
    let closed = {
        let (gone, url) = server().await;
        drop(gone);
        url
    };
    let error = client.get(closed.as_str()).send().await.unwrap_err();
    assert!(error.is_connect() && !error.is_timeout());
    let refused = std::net::TcpStream::connect(closed.trim_start_matches("http://")).unwrap_err();
    assert_eq!(
        causes(&error),
        format!(
            "error sending request for url ({closed}/): client error (Connect): tcp connect error: {refused}"
        )
    );

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        drop(socket);
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf")
            .await
            .unwrap();
        drop(socket);
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        std::future::pending::<()>().await;
        drop(socket);
    });
    let error = client.get(url.as_str()).send().await.unwrap_err();
    assert_eq!(
        causes(&error),
        format!(
            "error sending request for url ({url}/): client error (SendRequest): connection closed before message completed"
        )
    );
    let error = client
        .get(url.as_str())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap_err();
    assert_eq!(
        causes(&error),
        format!(
            "error decoding response body for url ({url}/): error reading a body from connection: end of file before message length reached"
        )
    );
    let started = Instant::now();
    let error = client
        .get(url.as_str())
        .timeout(Duration::from_millis(80))
        .send()
        .await
        .unwrap_err();
    assert!(error.is_timeout() && !error.is_connect());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        causes(&error),
        format!("error sending request for url ({url}/): operation timed out")
    );

    assert_eq!(
        client
            .request(Method::GET, "no url")
            .send()
            .await
            .unwrap_err()
            .to_string(),
        "builder error"
    );
    assert!(
        client
            .get(url.as_str())
            .header("x", "a\nb")
            .send()
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_dropped_reply_closes_its_connection() {
    let (listener, url) = server().await;
    let serve = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nstart")
            .await
            .unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).await.map(|_| rest.len())
    });
    let mut response = kiss_net::client()
        .build()
        .unwrap()
        .get(url.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap(), "start");
    drop(response);
    let end = tokio::time::timeout(Duration::from_secs(5), serve)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(end, Ok(0) | Err(_)));
}

#[tokio::test]
async fn an_upgrade_gives_the_raw_connection_with_its_first_bytes() {
    let (listener, url) = server().await;
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        assert!(request.contains("\r\nupgrade: echo\r\n"), "{request}");
        socket
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nupgrade: echo\r\n\r\nhello")
            .await
            .unwrap();
        let mut bytes = [0; 4];
        socket.read_exact(&mut bytes).await.unwrap();
        socket.write_all(&bytes).await.unwrap();
        drop(socket);
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        reply(&mut socket, "403 Forbidden", "no").await;
    });
    let client = kiss_net::client().build().unwrap();
    let ask = || {
        client
            .get(url.as_str())
            .header("connection", "upgrade")
            .header("upgrade", "echo")
            .send()
    };
    let response = ask().await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let mut raw = response.upgrade().await.unwrap();
    let mut bytes = [0; 5];
    raw.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"hello");
    raw.write_all(b"ping").await.unwrap();
    raw.read_exact(&mut bytes[..4]).await.unwrap();
    assert_eq!(&bytes[..4], b"ping");
    assert_eq!(raw.read(&mut bytes).await.unwrap_or(0), 0);
    let refused = ask().await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(refused.text().await.unwrap(), "no");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_requests_at_once_all_end_well() {
    let (listener, url) = server().await;
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                loop {
                    let mut byte = [0];
                    if socket.peek(&mut byte).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let request = read_request(&mut socket).await;
                    let path = request.split(' ').nth(1).unwrap().to_owned();
                    reply(&mut socket, "200 OK", &path.repeat(2000)).await;
                }
            });
        }
    });
    let client = kiss_net::client().build().unwrap();
    let tasks: Vec<_> = (0..64)
        .map(|task| {
            let (client, url) = (client.clone(), url.clone());
            tokio::spawn(async move {
                for round in 0..20 {
                    let path = format!("/{task}-{round}");
                    let text = client
                        .get(format!("{url}{path}").as_str())
                        .send()
                        .await
                        .unwrap()
                        .text()
                        .await
                        .unwrap();
                    assert!(text == path.repeat(2000));
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
}

/// macOS drops what goes to a loopback address that no interface has.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_timeout_without_a_connection_is_an_error_of_the_connection() {
    let client = kiss_net::client()
        .connect_timeout(Duration::from_millis(80))
        .build()
        .unwrap();
    let error = client.get("http://127.0.0.2:9/").send().await.unwrap_err();
    assert!(error.is_timeout() && error.is_connect(), "{error:?}");
}
