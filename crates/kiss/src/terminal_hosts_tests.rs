use super::*;
use kiss_tui::BlockedKind;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

struct HostLog {
    binary: PathBuf,
    log: PathBuf,
}

impl HostLog {
    fn new(directory: &std::path::Path, name: &str, behavior: &str) -> Self {
        let binary = directory.join(format!("{name}.sh"));
        let log = directory.join(format!("{name}.log"));
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\nprintf '%s\\0' \"$@\" __END__ >> '{}'\n{behavior}\n",
                log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { binary, log }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        let bytes = std::fs::read(&self.log).unwrap_or_default();
        let mut calls = Vec::new();
        let mut call = Vec::new();
        for argument in bytes.split(|byte| *byte == 0) {
            if argument == b"__END__" {
                calls.push(std::mem::take(&mut call));
            } else {
                call.push(String::from_utf8_lossy(argument).into_owned());
            }
        }
        calls
    }

    async fn wait(&self, predicate: impl Fn(&[Vec<String>]) -> bool) -> Vec<Vec<String>> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let calls = self.calls();
                if predicate(&calls) {
                    return calls;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Host did not receive the required command: {:?}",
                self.calls()
            )
        })
    }
}

fn session(directory: &std::path::Path) -> Arc<AgentSession> {
    let registry = kiss_ai::Registry::from_builtin();
    let model = registry.all()[0].clone();
    let mut manager =
        kiss_coding::SessionManager::create(directory, Some(directory.join("sessions"))).unwrap();
    manager
        .append_message(kiss_agent::AgentMessage::user("saved conversation"))
        .unwrap();
    AgentSession::new(
        manager,
        Vec::new(),
        registry,
        kiss_coding::Settings::default(),
        "test".into(),
        model,
        kiss_ai::ThinkingLevel::Off,
        None,
        Arc::new(|_| {}),
    )
}

#[tokio::test]
async fn native_hosts_deliver_state_resume_and_cleanup() {
    let directory = tempfile::tempdir().unwrap();
    let herdr = HostLog::new(directory.path(), "herdr", "");
    let cmux = HostLog::new(directory.path(), "cmux", "");
    let hosts = TerminalHosts::start(vec![
        Host::Herdr {
            binary: herdr.binary.clone().into(),
            socket: herdr.binary.with_extension("sock"),
            pane: "pane-17".into(),
        },
        Host::Cmux {
            binary: cmux.binary.clone().into(),
            workspace: "workspace-9".into(),
            surface: "surface-3".into(),
        },
    ]);
    let session = session(directory.path());
    let args = Args::parse_from([
        "kiss",
        "--api-key",
        "private-key",
        "--tools",
        "read,bash",
        "--system-prompt",
        "literal $(echo unsafe) and `echo unsafe`",
        "private-prompt",
    ]);
    hosts.update(State::Idle, &session, &args);
    let first_herdr = herdr
        .wait(|calls| calls.iter().any(|call| call.contains(&"idle".into())))
        .await;
    let first_cmux = cmux
        .wait(|calls| {
            calls
                .iter()
                .any(|call| call.first().is_some_and(|arg| arg == "set-status"))
        })
        .await;
    let file = session
        .manager
        .lock()
        .unwrap()
        .session_file()
        .unwrap()
        .display()
        .to_string();
    let report = &first_herdr[0];
    assert_eq!(&report[..3], ["pane", "report-agent", "pane-17"]);
    assert!(report.windows(2).any(|pair| pair == ["--source", "kiss"]));
    assert!(report.windows(2).any(|pair| pair == ["--session", &file]));
    assert!(report.contains(&"literal $(echo unsafe) and `echo unsafe`".into()));
    let binding = first_cmux
        .iter()
        .find(|call| call.first().is_some_and(|arg| arg == "surface"))
        .unwrap();
    assert_eq!(&binding[..3], ["surface", "resume", "set"]);
    assert!(
        binding
            .windows(2)
            .any(|pair| pair == ["--surface", "surface-3"])
    );
    assert!(binding.windows(2).any(|pair| pair == ["--session", &file]));
    assert!(
        first_cmux
            .iter()
            .any(|call| call.contains(&"kiss-surface-3".into()))
    );
    assert!(
        !first_cmux
            .iter()
            .any(|call| call.first().is_some_and(|arg| arg == "notify"))
    );
    for _ in 0..1000 {
        hosts.update(State::Idle, &session, &args);
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(herdr.calls().len(), first_herdr.len());
    assert_eq!(cmux.calls().len(), first_cmux.len());

    hosts.update(State::Working, &session, &args);
    herdr
        .wait(|calls| calls.iter().any(|call| call.contains(&"working".into())))
        .await;
    cmux.wait(|calls| {
        calls
            .iter()
            .any(|call| call.contains(&"KISS: working".into()))
    })
    .await;
    hosts.update(
        State::Blocked(BlockedKind::Permission, "Workflow approval required"),
        &session,
        &args,
    );
    herdr
        .wait(|calls| calls.iter().any(|call| call.contains(&"blocked".into())))
        .await;
    cmux.wait(|calls| {
        calls
            .iter()
            .any(|call| call.contains(&"KISS: blocked".into()))
    })
    .await;
    hosts.update(State::Working, &session, &args);
    cmux.wait(|calls| {
        calls
            .iter()
            .filter(|call| call.contains(&"KISS: working".into()))
            .count()
            == 2
    })
    .await;
    hosts.update(State::Idle, &session, &args);
    cmux.wait(|calls| {
        calls
            .iter()
            .filter(|call| call.contains(&"KISS: idle".into()))
            .count()
            == 2
    })
    .await;

    let mut replacement = session.manager.lock().unwrap().create_sibling().unwrap();
    replacement
        .append_message(kiss_agent::AgentMessage::user("second conversation"))
        .unwrap();
    let second_id = replacement.session_id().to_string();
    session.replace_manager(|_| Ok(replacement)).unwrap();
    hosts.update(State::Idle, &session, &args);
    herdr
        .wait(|calls| calls.iter().any(|call| call.contains(&second_id)))
        .await;
    cmux.wait(|calls| calls.iter().any(|call| call.contains(&second_id)))
        .await;
    session
        .replace_manager(|_| Ok(kiss_coding::SessionManager::in_memory(directory.path())))
        .unwrap();
    hosts.update(State::Idle, &session, &args);
    herdr
        .wait(|calls| {
            calls
                .last()
                .is_some_and(|call| call.contains(&"idle".into()) && !call.contains(&"--".into()))
        })
        .await;
    cmux.wait(|calls| {
        calls
            .iter()
            .any(|call| call.starts_with(&["surface".into(), "resume".into(), "clear".into()]))
    })
    .await;
    hosts.shutdown().await;
    let calls = herdr.calls();
    assert_eq!(
        &calls.last().unwrap()[..3],
        ["pane", "release-agent", "pane-17"]
    );
    let sequences: Vec<u64> = calls
        .iter()
        .map(|call| {
            let index = call.iter().position(|arg| arg == "--seq").unwrap();
            call[index + 1].parse().unwrap()
        })
        .collect();
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]));
    let cmux_calls = cmux.calls();
    assert_eq!(
        cmux_calls.last().unwrap(),
        &[
            "clear-status",
            "kiss-surface-3",
            "--workspace",
            "workspace-9"
        ]
    );
    for call in calls.iter().chain(&cmux_calls) {
        assert!(
            !call.first().is_some_and(|arg| arg == "notify"),
            "status reporting must not also notify"
        );
        assert!(
            !call
                .iter()
                .any(|arg| matches!(arg.as_str(), "private-key" | "private-prompt" | "--api-key"))
        );
    }
}

#[tokio::test]
async fn empty_session_registers_resume_only_after_its_first_saved_entry() {
    let directory = tempfile::tempdir().unwrap();
    let log = HostLog::new(directory.path(), "herdr", "");
    let hosts = TerminalHosts::start(vec![Host::Herdr {
        binary: log.binary.clone().into(),
        socket: log.binary.with_extension("sock"),
        pane: "pane".into(),
    }]);
    let session = session(directory.path());
    session
        .replace_manager(|_| {
            kiss_coding::SessionManager::create(
                directory.path(),
                Some(directory.path().join("sessions")),
            )
        })
        .unwrap();
    let args = Args::parse_from(["kiss"]);
    hosts.update(State::Idle, &session, &args);
    let calls = log.wait(|calls| !calls.is_empty()).await;
    assert!(!calls[0].contains(&"--agent-session-id".into()));
    session
        .manager
        .lock()
        .unwrap()
        .append_message(kiss_agent::AgentMessage::user("first saved entry"))
        .unwrap();
    hosts.update(State::Idle, &session, &args);
    log.wait(|calls| {
        calls
            .iter()
            .any(|call| call.contains(&"--agent-session-id".into()))
    })
    .await;
    hosts.shutdown().await;
}

#[tokio::test]
async fn herdr_keeps_state_when_resume_arguments_are_not_accepted() {
    let directory = tempfile::tempdir().unwrap();
    let log = HostLog::new(directory.path(), "herdr", "");
    let hosts = TerminalHosts::start(vec![Host::Herdr {
        binary: log.binary.clone().into(),
        socket: log.binary.with_extension("sock"),
        pane: "pane".into(),
    }]);
    let session = session(directory.path());
    hosts.update(State::Idle, &session, &Args::parse_from(["kiss"]));
    log.wait(|calls| {
        calls
            .iter()
            .any(|call| call.contains(&"--agent-session-id".into()))
    })
    .await;
    for input in ["can't resume", "line\nbreak", &"x".repeat(8192)] {
        let args = Args::parse_from(["kiss", "--system-prompt", input]);
        let count = log.calls().len();
        hosts.update(State::Working, &session, &args);
        let calls = log
            .wait(|calls| {
                calls.len() > count
                    && calls
                        .last()
                        .is_some_and(|call| call.contains(&"working".into()))
            })
            .await;
        assert!(!calls.last().unwrap().contains(&"--agent-session-id".into()));
    }
    hosts.shutdown().await;
    assert!(
        log.calls()
            .iter()
            .any(|call| call.get(1).is_some_and(|arg| arg == "release-agent"))
    );
}

#[tokio::test]
async fn slow_host_drops_old_states_and_does_not_delay_other_hosts() {
    let directory = tempfile::tempdir().unwrap();
    // exec makes the timeout kill the actual sleeping process, not an orphan.
    let slow = HostLog::new(
        directory.path(),
        "slow",
        "if [ \"$2\" = report-agent ]; then exec sleep 30; fi",
    );
    let fast = HostLog::new(directory.path(), "fast", "");
    let hosts = TerminalHosts::start(vec![
        Host::Herdr {
            binary: slow.binary.clone().into(),
            socket: slow.binary.with_extension("sock"),
            pane: "pane".into(),
        },
        Host::Cmux {
            binary: fast.binary.clone().into(),
            workspace: "workspace".into(),
            surface: "surface".into(),
        },
    ]);
    let session = session(directory.path());
    let args = Args::parse_from(["kiss"]);
    hosts.update(State::Working, &session, &args);
    slow.wait(|calls| !calls.is_empty()).await;
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        hosts.update(
            State::Blocked(BlockedKind::Permission, "Old decision"),
            &session,
            &args,
        );
    }
    hosts.update(State::Idle, &session, &args);
    fast.wait(|calls| calls.iter().any(|call| call.contains(&"KISS: idle".into())))
        .await;
    assert!(
        started.elapsed() < COMMAND_TIMEOUT,
        "Fast host waited for the slow host"
    );
    let calls = slow.wait(|calls| calls.len() == 2).await;
    assert!(calls[1].contains(&"idle".into()));
    assert!(
        !calls
            .iter()
            .any(|call| call.contains(&"Old decision".into()))
    );
    let started = std::time::Instant::now();
    hosts.shutdown().await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(slow.calls().last().unwrap()[1], "release-agent");
}

#[tokio::test]
async fn failed_status_still_cleans_up_an_accepted_cmux_resume_binding() {
    let directory = tempfile::tempdir().unwrap();
    let log = HostLog::new(
        directory.path(),
        "cmux",
        "if [ \"$1\" = set-status ]; then exit 1; fi",
    );
    let hosts = TerminalHosts::start(vec![Host::Cmux {
        binary: log.binary.clone().into(),
        workspace: "workspace".into(),
        surface: "surface".into(),
    }]);
    let session = session(directory.path());
    hosts.update(State::Idle, &session, &Args::parse_from(["kiss"]));
    log.wait(|calls| {
        calls
            .iter()
            .any(|call| call.first().is_some_and(|arg| arg == "set-status"))
    })
    .await;
    hosts.shutdown().await;
    assert_eq!(
        &log.calls().last().unwrap()[..3],
        ["surface", "resume", "clear"]
    );
}

#[tokio::test]
async fn cmux_delivers_status_when_resume_is_unavailable_and_retries_resume() {
    let directory = tempfile::tempdir().unwrap();
    let ready = directory.path().join("resume-ready");
    let log = HostLog::new(
        directory.path(),
        "cmux",
        &format!(
            "if [ \"$1\" = surface ] && [ \"$3\" = set ] && [ ! -f '{}' ]; then exit 1; fi",
            ready.display(),
        ),
    );
    let hosts = TerminalHosts::start(vec![Host::Cmux {
        binary: log.binary.clone().into(),
        workspace: "workspace".into(),
        surface: "surface".into(),
    }]);
    let session = session(directory.path());
    hosts.update(State::Idle, &session, &Args::parse_from(["kiss"]));
    log.wait(|calls| calls.iter().any(|call| call.contains(&"KISS: idle".into())))
        .await;
    std::fs::write(ready, "ready").unwrap();
    log.wait(|calls| {
        calls
            .iter()
            .filter(|call| call.starts_with(&["surface".into(), "resume".into(), "set".into()]))
            .count()
            == 2
    })
    .await;
    hosts.shutdown().await;
    let calls = log.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.first().is_some_and(|arg| arg == "set-status"))
            .count(),
        1
    );
    assert_eq!(&calls.last().unwrap()[..3], ["surface", "resume", "clear"]);
}

#[tokio::test]
async fn host_detection_requires_complete_inherited_context() {
    const NAME: &str = "terminal_hosts::tests::host_detection_requires_complete_inherited_context";
    if let Ok(expected) = std::env::var("KISS_TEST_HOST_DETECTION") {
        let hosts = TerminalHosts::from_env();
        assert_eq!(hosts.enabled(), expected == "true");
        hosts.shutdown().await;
        return;
    }
    for (values, enabled) in [
        (vec![], false),
        (vec![("HERDR_ENV", "1"), ("HERDR_PANE_ID", "pane")], false),
        (
            vec![
                ("HERDR_ENV", "1"),
                ("HERDR_PANE_ID", "pane"),
                ("HERDR_SOCKET_PATH", "/missing/socket"),
            ],
            true,
        ),
        (
            vec![("CMUX_WORKSPACE_ID", "workspace"), ("CMUX_SURFACE_ID", "")],
            false,
        ),
        (
            vec![
                ("HERDR_ENV", "1"),
                ("HERDR_PANE_ID", "pane"),
                ("HERDR_BIN_PATH", "/missing/kiss-host"),
                ("HERDR_SOCKET_PATH", "/missing/socket"),
            ],
            true,
        ),
        (
            vec![
                ("CMUX_WORKSPACE_ID", "workspace"),
                ("CMUX_SURFACE_ID", "surface"),
            ],
            true,
        ),
        (vec![(kiss_ai::process::RESUME_TOKEN, "")], false),
        (vec![(kiss_ai::process::RESUME_TOKEN, "token")], true),
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", NAME, "--nocapture"]);
        for variable in [
            "HERDR_ENV",
            "HERDR_PANE_ID",
            "HERDR_BIN_PATH",
            "HERDR_SOCKET_PATH",
            "CMUX_WORKSPACE_ID",
            "CMUX_SURFACE_ID",
            kiss_ai::process::RESUME_TOKEN,
        ] {
            child.env_remove(variable);
        }
        child
            .env("KISS_TEST_HOST_DETECTION", enabled.to_string())
            .envs(values);
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[tokio::test]
async fn herdr_socket_reports_without_launching_cli() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    const NAME: &str = "terminal_hosts::tests::herdr_socket_reports_without_launching_cli";
    if let Ok(directory) = std::env::var("KISS_TEST_HERDR_SOCKET") {
        let directory = std::path::Path::new(&directory);
        let hosts = TerminalHosts::from_env();
        assert!(hosts.enabled());
        let session = session(directory);
        let args = Args::parse_from(["kiss", "--api-key", "private-key", "private-prompt"]);
        hosts.update(
            State::Blocked(BlockedKind::Permission, "Approve tool"),
            &session,
            &args,
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while !directory.join("ack").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Herdr must receive a report even when its CLI cannot run");
        hosts.shutdown().await;
        return;
    }
    // Short paths also fit macOS's Unix socket path limit.
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let socket = directory.path().join("herdr.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", NAME, "--nocapture"])
        .env("KISS_TEST_HERDR_SOCKET", directory.path())
        .env("HERDR_ENV", "1")
        .env("HERDR_PANE_ID", "w1:p1")
        .env("HERDR_SOCKET_PATH", &socket)
        .env_remove("HERDR_BIN_PATH")
        .env("PATH", "/missing/herdr-bin")
        .env_remove("CMUX_WORKSPACE_ID")
        .env_remove("CMUX_SURFACE_ID")
        .kill_on_drop(true);
    let server = async {
        let mut previous_seq = 0;
        for (attempt, method) in [
            "pane.report_agent",
            "pane.report_agent",
            "pane.release_agent",
        ]
        .into_iter()
        .enumerate()
        {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert!(!line.contains("private-"));
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["method"], method);
            let params = &request["params"];
            assert_eq!(params["pane_id"], "w1:p1");
            assert_eq!(params["agent"], "kiss");
            assert_eq!(params["source"], "kiss");
            let seq = params["seq"].as_u64().unwrap();
            assert!(seq > previous_seq);
            previous_seq = seq;
            if method == "pane.report_agent" {
                assert_eq!(params["state"], "blocked");
                assert_eq!(params["message"], "Approve tool");
                assert!(
                    params["agent_session_id"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                );
                let argv = params["resume_argv"].as_array().unwrap();
                assert_eq!(argv[0], "kiss");
                assert_eq!(argv[1], "--session");
                assert!(std::path::Path::new(argv[2].as_str().unwrap()).is_file());
            }
            let response = if attempt == 0 {
                serde_json::json!({"id": request["id"], "error": {"code": "temporarily_unavailable"}})
            } else {
                serde_json::json!({"id": request["id"], "result": {}})
            };
            stream
                .get_mut()
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
            if attempt == 1 {
                std::fs::write(directory.path().join("ack"), "").unwrap();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        let ((), output) = tokio::join!(server, child.output());
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    })
    .await
    .expect("Herdr socket delivery timed out");
}

#[test]
fn program_resume_reports_are_signed_and_clear_what_they_cannot_carry() {
    use base64::Engine as _;
    let resume = Resume {
        id: "id".into(),
        file: "/tmp/session.jsonl".into(),
        cwd: "/work/project".into(),
        argv: vec![
            "kiss".into(),
            "--session".into(),
            "/tmp/session.jsonl".into(),
        ],
    };
    let sequence = program_resume_sequence("secret", Some(&resume), 42, 1_800_000_000);
    let inner = sequence
        .strip_prefix("\x1b]7577;")
        .and_then(|rest| rest.strip_suffix("\x1b\\"))
        .unwrap();
    let (body, mac) = inner.rsplit_once(":mac=").unwrap();
    let encode = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    assert_eq!(
        body,
        format!(
            "pid=42:time=1800000000:argv={},{},{}:cwd={}",
            encode("kiss"),
            encode("--session"),
            encode("/tmp/session.jsonl"),
            encode("/work/project")
        )
    );
    // The protocol signs with plain SHA-256 so shell scripts can use sha256sum.
    let mut shasum = std::process::Command::new("shasum")
        .args(["-a", "256"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    shasum
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{body}:secret").as_bytes())
        .unwrap();
    let output = shasum.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().split(' ').next(),
        Some(mac)
    );

    let mut relative = resume.clone();
    relative.argv[0] = "./kiss".into();
    let mut control = resume;
    control.argv.push("line\nbreak".into());
    for unreportable in [None, Some(&relative), Some(&control)] {
        let sequence = program_resume_sequence("secret", unreportable, 42, 1);
        assert!(
            sequence.starts_with("\x1b]7577;pid=42:time=1:clear=1:mac="),
            "{sequence:?}"
        );
    }
}
