//! Command arguments shared by the agent, SDK, and terminal shell runners.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::{Child, Command};

/// Start `source` the way every kiss shell command runs: with the
/// configured shell and prefix, in `cwd`, with no stdin, piped output, and
/// (on Unix) in its own process group, so [`kill_group`] ends everything it
/// started.
pub fn spawn(
    shell_path: Option<&str>,
    source: &str,
    prefix: Option<&str>,
    cwd: &Path,
) -> anyhow::Result<Child> {
    let mut process = command(shell_path, source, prefix);
    let shell = process
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    process
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    process.spawn().map_err(|error| {
        anyhow::anyhow!(
            "Could not start shell {shell}: {error}. Install Bash or set shellPath to an installed Bash, PowerShell, or cmd.exe executable."
        )
    })
}

/// End a command started by [`spawn`] and every process in its group. A
/// shell can ignore SIGTERM and a surviving child keeps the output pipes
/// open, so this kills, and callers must not wait for end of output.
/// `group` is the child's pid from spawn time. It still reaches background
/// processes after the shell was reaped, when `child.id()` is `None`.
pub fn kill_group(child: &mut Child, group: Option<u32>) {
    #[cfg(not(unix))]
    let _ = group;
    #[cfg(unix)]
    if let Some(pid) = group.or(child.id()) {
        // macOS signals group members one at a time. A killed child can wake
        // its shell before the shell gets the signal, so `a; b` could start
        // `b`. Stopping the group first narrows that race.
        #[cfg(target_os = "macos")]
        unsafe {
            libc::killpg(pid as i32, libc::SIGSTOP);
        }
        unsafe {
            libc::killpg(pid as i32, libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

pub fn resolve(shell_path: Option<&str>) -> PathBuf {
    shell_path
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(windows)]
            {
                windows_shell()
            }
            #[cfg(not(windows))]
            {
                PathBuf::from("bash")
            }
        })
}

#[cfg(any(windows, test))]
fn windows_shell() -> PathBuf {
    for (variable, directory) in [
        ("ProgramFiles", "Git"),
        ("ProgramFiles(x86)", "Git"),
        ("LOCALAPPDATA", "Programs/Git"),
    ] {
        if let Some(root) = std::env::var_os(variable) {
            let bash = PathBuf::from(root).join(directory).join("bin/bash.exe");
            if bash.is_file() {
                return bash;
            }
        }
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let on_path = |name: &str| {
        std::env::split_paths(&paths)
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
    };
    if let Some(bash) = on_path("bash.exe") {
        return bash;
    }
    for (name, variable, relative) in [
        ("pwsh.exe", "ProgramFiles", "PowerShell/7/pwsh.exe"),
        (
            "powershell.exe",
            "SystemRoot",
            "System32/WindowsPowerShell/v1.0/powershell.exe",
        ),
    ] {
        if let Some(shell) = on_path(name) {
            return shell;
        }
        if let Some(root) = std::env::var_os(variable) {
            let shell = PathBuf::from(root).join(relative);
            if shell.is_file() {
                return shell;
            }
        }
    }
    if let Some(cmd) = on_path("cmd.exe") {
        return cmd;
    }
    if let Some(cmd) = std::env::var_os("COMSPEC").map(PathBuf::from)
        && cmd.is_file()
        && cmd
            .file_stem()
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd"))
    {
        return cmd;
    }
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32/cmd.exe"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("cmd.exe"))
}

/// The environment variable that carries the command to Bash on Windows.
#[cfg(any(windows, test))]
const BASH_COMMAND_VARIABLE: &str = "KISS_BASH_COMMAND";

/// The `bash -c` script that runs the command in [`BASH_COMMAND_VARIABLE`].
/// It removes the variable first, so child processes do not inherit it. The
/// `unset` is on the command's first line, so `$LINENO` matches `bash -c`.
/// `--` keeps a command that starts with `-` from being an `eval` option.
#[cfg(any(windows, test))]
const BASH_COMMAND_RUNNER: &str = concat!(
    ": \"${KISS_BASH_COMMAND?kiss: the command was not passed in KISS_BASH_COMMAND}\"; ",
    "eval -- \"unset KISS_BASH_COMMAND; $KISS_BASH_COMMAND\""
);

/// Whether `shell` is a Windows Bash (Git Bash, MSYS2, Cygwin) that must get
/// the command in an environment variable. These builds parse their command
/// line with the Cygwin runtime, which cuts a quoted argument after 8,186
/// characters and splits an unquoted one at newlines, so `bash -c <command>`
/// can run part of the command and exit 0 (Pi #12340). WSL launchers in
/// System32, Sysnative, and WindowsApps do not receive Windows environment
/// variables, so they keep the argument.
#[cfg(any(windows, test))]
fn bash_takes_command_from_environment(shell: &Path) -> bool {
    let path = shell.to_string_lossy().to_ascii_lowercase();
    let mut segments = path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty());
    let name = segments.next_back().unwrap_or_default();
    matches!(name, "bash" | "bash.exe")
        && !segments.any(|segment| matches!(segment, "windowsapps" | "system32" | "sysnative"))
}

pub fn command(shell_path: Option<&str>, source: &str, prefix: Option<&str>) -> Command {
    let shell = resolve(shell_path);
    let name = shell
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let source = match prefix {
        Some(prefix) if name == "cmd" => format!("{prefix} & {source}"),
        Some(prefix) => format!("{prefix}\n{source}"),
        None => source.to_string(),
    };
    #[cfg(windows)]
    if bash_takes_command_from_environment(&shell) {
        let mut command = Command::new(shell);
        command
            .args(["-c", BASH_COMMAND_RUNNER])
            .env(BASH_COMMAND_VARIABLE, source);
        return command;
    }
    let mut command = Command::new(shell);
    #[cfg(windows)]
    if name == "cmd" {
        // cmd.exe parses command text itself; C runtime argument escaping is unsuitable.
        command.args(["/D", "/S", "/C"]);
        command.raw_arg(format!("\"{source}\""));
        return command;
    }
    if matches!(name.as_str(), "powershell" | "pwsh") {
        command.args(["-NoProfile", "-NonInteractive", "-Command"]);
        // pwsh spends about 25 ms of each start on telemetry. A value that
        // the user set is kept.
        if std::env::var_os("POWERSHELL_TELEMETRY_OPTOUT").is_none() {
            command.env("POWERSHELL_TELEMETRY_OPTOUT", "1");
        }
    } else {
        command.arg("-c");
    }
    command.arg(source);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_skips_startup_telemetry_unless_the_user_set_it() {
        let envs = |shell: &str| {
            command(Some(shell), "echo", None)
                .as_std()
                .get_envs()
                .filter(|(name, _)| *name == "POWERSHELL_TELEMETRY_OPTOUT")
                .map(|(_, value)| value.map(|value| value.to_owned()))
                .collect::<Vec<_>>()
        };
        let expected = match std::env::var_os("POWERSHELL_TELEMETRY_OPTOUT") {
            Some(_) => vec![],
            None => vec![Some("1".into())],
        };
        assert_eq!(envs("pwsh"), expected);
        assert_eq!(envs("/opt/powershell/powershell"), expected);
        assert!(envs("bash").is_empty());
    }

    #[test]
    fn windows_bash_gets_the_command_in_the_environment_except_wsl_launchers() {
        for (shell, expected) in [
            (r"C:\Program Files\Git\bin\bash.exe", true),
            (r"C:\msys64\usr\bin\bash", true),
            (r"C:\Windows\System32\bash.exe", false),
            (r"C:\Windows\Sysnative\bash.exe", false),
            (
                r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\bash.exe",
                false,
            ),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", false),
            (r"C:\tools\bashful.exe", false),
        ] {
            assert_eq!(
                bash_takes_command_from_environment(Path::new(shell)),
                expected,
                "{shell}"
            );
        }
    }

    /// The runner script itself, with the local Bash: a long command and
    /// newline-separated words run whole, the exit status and `$LINENO`
    /// match `bash -c`, and children do not see the variable.
    #[cfg(unix)]
    #[test]
    fn bash_command_runner_runs_the_whole_command() {
        let run = |source: &str| {
            std::process::Command::new("bash")
                .args(["-c", BASH_COMMAND_RUNNER])
                .env(BASH_COMMAND_VARIABLE, source)
                .output()
                .unwrap()
        };
        let long = format!(
            "printf 'START\\n'; # {}\nprintf 'DONE\\n'",
            "a".repeat(8_300)
        );
        let output = run(&long);
        assert_eq!(String::from_utf8_lossy(&output.stdout), "START\nDONE\n");
        assert_eq!(run("true\nfalse").status.code(), Some(1));
        let lines = "echo $LINENO\necho $LINENO";
        let direct = std::process::Command::new("bash")
            .args(["-c", lines])
            .output()
            .unwrap();
        assert_eq!(run(lines).stdout, direct.stdout);
        let output = run("bash -c 'echo \"[${KISS_BASH_COMMAND-}]\"'");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "[]\n");
        assert_eq!(run("-n() { echo dash; }; -n").status.code(), Some(0));
        let missing = std::process::Command::new("bash")
            .args(["-c", BASH_COMMAND_RUNNER])
            .env_remove(BASH_COMMAND_VARIABLE)
            .output()
            .unwrap();
        assert!(!missing.status.success());
        assert!(String::from_utf8_lossy(&missing.stderr).contains("was not passed"));
    }

    #[test]
    fn windows_shell_selection() {
        if std::env::var_os("KISS_TEST_SHELL_PROBE").is_some() {
            #[cfg(windows)]
            for name in [
                "ProgramFiles",
                "ProgramFiles(x86)",
                "LOCALAPPDATA",
                "SystemRoot",
                "COMSPEC",
                "PATH",
            ] {
                let value = std::env::var_os(format!("KISS_TEST_{name}")).unwrap();
                // SAFETY: Windows environment mutation is thread-safe. Keep this
                // inside the probe process so the parent test is not affected.
                unsafe { std::env::set_var(name, value) };
            }
            #[cfg(windows)]
            let shell = command(None, "echo probe", None)
                .as_std()
                .get_program()
                .to_owned();
            #[cfg(not(windows))]
            let shell = windows_shell().into_os_string();
            println!("KISS_SELECTED_SHELL={}", shell.to_string_lossy());
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let program_files = root.join("Program Files");
        let windows = root.join("Windows");
        let path = root.join("path");
        let candidates = [
            program_files.join("Git/bin/bash.exe"),
            root.join("Program Files x86/Git/bin/bash.exe"),
            root.join("LocalAppData/Programs/Git/bin/bash.exe"),
            path.join("bash.exe"),
            path.join("pwsh.exe"),
            program_files.join("PowerShell/7/pwsh.exe"),
            path.join("powershell.exe"),
            windows.join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            path.join("cmd.exe"),
            root.join("comspec/cmd.exe"),
            windows.join("System32/cmd.exe"),
        ];
        let probe = |expected: &std::path::Path| {
            let mut process = std::process::Command::new(std::env::current_exe().unwrap());
            process
                .env_clear()
                .args([
                    "--exact",
                    "tools::shell::tests::windows_shell_selection",
                    "--nocapture",
                ])
                .env("KISS_TEST_SHELL_PROBE", "1");
            for (name, value) in [
                ("ProgramFiles", program_files.clone()),
                ("ProgramFiles(x86)", root.join("Program Files x86")),
                ("LOCALAPPDATA", root.join("LocalAppData")),
                ("SystemRoot", windows.clone()),
                ("COMSPEC", root.join("comspec/cmd.exe")),
                ("PATH", path.clone()),
            ] {
                process
                    .env(name, &value)
                    .env(format!("KISS_TEST_{name}"), value);
            }
            let output = process.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            let selected = stdout
                .lines()
                .find_map(|line| line.strip_prefix("KISS_SELECTED_SHELL="))
                .unwrap();
            assert_eq!(std::path::Path::new(selected), expected, "{stdout}");
        };

        // No Bash: choose an installed native Windows shell before command submission.
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("pwsh.exe"), "fixture").unwrap();
        probe(&path.join("pwsh.exe"));
        std::fs::remove_file(path.join("pwsh.exe")).unwrap();

        for candidate in &candidates {
            std::fs::create_dir_all(candidate.parent().unwrap()).unwrap();
            std::fs::write(candidate, "fixture").unwrap();
        }
        for candidate in &candidates {
            probe(candidate);
            std::fs::remove_file(candidate).unwrap();
        }
        probe(std::path::Path::new("cmd.exe"));
        let explicit = root.join("custom shell.exe");
        assert_eq!(
            command(explicit.to_str(), "echo test", None)
                .as_std()
                .get_program(),
            explicit.as_os_str()
        );
    }

    #[tokio::test]
    async fn preserves_quoted_url_prefix_and_exit_status() {
        let url = "https://cursor.com/loginDeepControl?challenge=test&uuid=test&mode=login";
        let mut cases = vec![(
            None,
            format!("printf '%s\\n' '{url}' \"$KISS_TEST_PREFIX\"; exit 7"),
            "KISS_TEST_PREFIX='prefix value'",
            format!("{url}\nprefix value\n"),
        )];
        if cfg!(windows) {
            cases.extend([
                (
                    Some("cmd.exe"),
                    format!("echo \"{url}\"& exit /b 7"),
                    "echo prefix value",
                    format!("prefix value\n\"{url}\"\n"),
                ),
                (
                    Some("powershell.exe"),
                    format!("Write-Output '{url}'; Write-Output $env:KISS_TEST_PREFIX; exit 7"),
                    "$env:KISS_TEST_PREFIX='prefix value'",
                    format!("{url}\nprefix value\n"),
                ),
            ]);
        }
        for (shell, source, prefix, expected) in cases {
            let output = command(shell, &source, Some(prefix))
                .output()
                .await
                .unwrap();
            assert_eq!(output.status.code(), Some(7), "{shell:?}: {output:?}");
            assert_eq!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .map(str::trim_end)
                    .collect::<Vec<_>>(),
                expected.lines().collect::<Vec<_>>(),
                "{shell:?}"
            );
        }
    }
}
