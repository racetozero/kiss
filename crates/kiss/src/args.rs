//! The command line of kiss: what a parse gives, as types. The table in
//! [`table`] says which arguments there are and what each one means.

mod error;
mod help;
mod parser;
mod style;
// One line for each argument.
#[rustfmt::skip]
mod table;
mod terminal;

pub use parser::Stop;

use kiss_ai::provider_config::ProviderApi;
use kiss_ai::registry::canonical_provider_id;
use parser::Matches;
use std::ffi::OsString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpScope {
    User,
    Project,
}

#[derive(Debug, Clone)]
pub struct McpServerArgs {
    pub url: Option<String>,
    pub env: Vec<String>,
    pub headers: Vec<String>,
    pub cwd: Option<String>,
    pub description: Option<String>,
    pub auth: Option<String>,
    pub auth_provider: Option<String>,
    pub bearer_token: Option<String>,
    pub bearer_token_env: Option<String>,
    pub oauth_scope: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub client_credentials: bool,
    pub redirect_uri: Option<String>,
    pub oauth_client_name: Option<String>,
    pub auth_server_metadata_url: Option<String>,
    pub client_metadata_url: Option<String>,
    pub oauth_client_registration: Option<String>,
    pub timeout_ms: Option<u64>,
    pub stdio: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum McpCommand {
    List {
        json: bool,
    },
    Get {
        name: String,
        json: bool,
    },
    Add {
        name: String,
        scope: McpScope,
        server: Box<McpServerArgs>,
    },
    Update {
        name: String,
        scope: McpScope,
        server: Box<McpServerArgs>,
    },
    Remove {
        name: String,
        scope: McpScope,
    },
    Enable {
        name: String,
        scope: McpScope,
    },
    Disable {
        name: String,
        scope: McpScope,
    },
    Login {
        name: String,
        no_browser: bool,
    },
    Logout {
        name: String,
    },
    Test {
        name: String,
    },
}

#[derive(Debug, Clone)]
pub enum ProviderCommand {
    List {
        json: bool,
    },
    Add {
        id: String,
        base_url: String,
        api: ProviderApi,
        model: String,
        name: Option<String>,
        model_name: Option<String>,
        api_key_env: Option<String>,
        auth_provider: Option<String>,
        no_auth: bool,
        headers: Vec<String>,
        reasoning: bool,
        context_window: u64,
        max_tokens: u64,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug, Clone)]
pub enum Command {
    Acp,
    CacheUsage {
        session: Option<String>,
        provider: Option<String>,
    },
    Doctor {
        summary: bool,
    },
    Update,
    Mcp {
        command: McpCommand,
    },
    Provider {
        command: ProviderCommand,
    },
    Login {
        provider: String,
        device_auth: bool,
        #[expect(
            dead_code,
            reason = "a browser is the default; the flag only excludes others"
        )]
        browser: bool,
        api_key: Option<String>,
        base_url: Option<String>,
        entra_id: bool,
        add_account: bool,
        account_label: Option<String>,
    },
    Logout {
        provider: String,
    },
    Auth {
        action_or_provider: Option<String>,
        provider: Option<String>,
        yes: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Args {
    pub command: Option<Command>,
    pub messages: Vec<String>,
    pub print: bool,
    pub mode: Option<String>,
    pub rpc_listen: Option<String>,
    pub export: Option<Vec<String>>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub thinking: Option<String>,
    pub models: Option<String>,
    pub list_models: Option<String>,
    pub continue_recent: bool,
    #[expect(dead_code, reason = "kiss accepts the flag but does nothing with it")]
    pub resume: bool,
    pub session: Option<String>,
    pub fork: Option<String>,
    pub session_dir: Option<String>,
    pub no_session: bool,
    pub experimental_context_file: bool,
    pub name: Option<String>,
    pub tools: Option<String>,
    pub exclude_tools: Option<String>,
    pub no_tools: bool,
    pub no_mcp: bool,
    pub skills: Vec<String>,
    pub no_skills: bool,
    pub prompt_templates: Vec<String>,
    pub no_prompt_templates: bool,
    pub themes: Vec<String>,
    pub no_themes: bool,
    pub no_context_files: bool,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub approve: bool,
    pub no_approve: bool,
    #[expect(dead_code, reason = "kiss accepts the flag but does nothing with it")]
    pub verbose: bool,
}

impl From<Matches> for Args {
    fn from(mut given: Matches) -> Self {
        Self {
            command: given
                .command
                .take()
                .map(|(name, given)| command(name, *given)),
            messages: given.all("MESSAGES"),
            print: given.has("print"),
            mode: given.one("mode"),
            rpc_listen: given.one("rpc-listen"),
            export: given.has("export").then(|| given.all("export")),
            provider: provider_id(given.one("provider")),
            model: given.one("model"),
            api_key: given.one("api-key"),
            thinking: given.one("thinking"),
            models: given.one("models"),
            list_models: given.one("list-models"),
            continue_recent: given.has("continue"),
            resume: given.has("resume"),
            session: given.one("session"),
            fork: given.one("fork"),
            session_dir: given.one("session-dir"),
            no_session: given.has("no-session"),
            experimental_context_file: given.has("experimental-context-file"),
            name: given.one("name"),
            tools: given.one("tools"),
            exclude_tools: given.one("exclude-tools"),
            no_tools: given.has("no-tools"),
            no_mcp: given.has("no-mcp"),
            skills: given.all("skill"),
            no_skills: given.has("no-skills"),
            prompt_templates: given.all("prompt-template"),
            no_prompt_templates: given.has("no-prompt-templates"),
            themes: given.all("theme"),
            no_themes: given.has("no-themes"),
            no_context_files: given.has("no-context-files"),
            system_prompt: given.one("system-prompt"),
            append_system_prompt: given.one("append-system-prompt"),
            approve: given.has("approve"),
            no_approve: given.has("no-approve"),
            verbose: given.has("verbose"),
        }
    }
}

fn command(name: &str, mut given: Matches) -> Command {
    match name {
        "acp" => Command::Acp,
        "cache-usage" => Command::CacheUsage {
            session: given.one("session"),
            provider: given.one("provider"),
        },
        "doctor" => Command::Doctor {
            summary: given.has("summary"),
        },
        "update" => Command::Update,
        "mcp" => Command::Mcp {
            command: mcp_command(given),
        },
        "provider" => Command::Provider {
            command: provider_command(given),
        },
        "login" => Command::Login {
            provider: canonical_provider_id(&given.need("PROVIDER")).to_owned(),
            device_auth: given.has("device-auth"),
            browser: given.has("browser"),
            api_key: given.one("api-key"),
            base_url: given.one("base-url"),
            entra_id: given.has("entra-id"),
            add_account: given.has("add-account"),
            account_label: given.one("account-label"),
        },
        "logout" => Command::Logout {
            provider: canonical_provider_id(&given.need("PROVIDER")).to_owned(),
        },
        "auth" => Command::Auth {
            action_or_provider: given.one("ACTION_OR_PROVIDER"),
            provider: provider_id(given.one("PROVIDER")),
            yes: given.has("yes"),
        },
        _ => unreachable!("the table has a command {name} that has no type"),
    }
}

fn mcp_command(mut given: Matches) -> McpCommand {
    let Some((command, mut given)) = given.command.take() else {
        unreachable!("the parser needs a command after `kiss mcp`")
    };
    if command == "list" {
        return McpCommand::List {
            json: given.has("json"),
        };
    }
    let name = given.need("NAME");
    let scope = match given.one("scope").as_deref() {
        Some("project") => McpScope::Project,
        _ => McpScope::User,
    };
    match command {
        "get" => McpCommand::Get {
            name,
            json: given.has("json"),
        },
        "add" => McpCommand::Add {
            name,
            scope,
            server: Box::new((*given).into()),
        },
        "update" => McpCommand::Update {
            name,
            scope,
            server: Box::new((*given).into()),
        },
        "remove" => McpCommand::Remove { name, scope },
        "enable" => McpCommand::Enable { name, scope },
        "disable" => McpCommand::Disable { name, scope },
        "login" => McpCommand::Login {
            name,
            no_browser: given.has("no-browser"),
        },
        "logout" => McpCommand::Logout { name },
        "test" => McpCommand::Test { name },
        _ => unreachable!("the table has a command mcp {command} that has no type"),
    }
}

impl From<Matches> for McpServerArgs {
    fn from(mut given: Matches) -> Self {
        Self {
            url: given.one("url"),
            env: given.all("env"),
            headers: given.all("header"),
            cwd: given.one("cwd"),
            description: given.one("description"),
            auth: given.one("auth"),
            auth_provider: provider_id(given.one("auth-provider")),
            bearer_token: given.one("bearer-token"),
            bearer_token_env: given.one("bearer-token-env"),
            oauth_scope: given.one("oauth-scope"),
            client_id: given.one("client-id"),
            client_secret: given.one("client-secret"),
            client_credentials: given.has("client-credentials"),
            redirect_uri: given.one("redirect-uri"),
            oauth_client_name: given.one("oauth-client-name"),
            auth_server_metadata_url: given.one("auth-server-metadata-url"),
            client_metadata_url: given.one("client-metadata-url"),
            oauth_client_registration: given.one("oauth-client-registration"),
            timeout_ms: given.one("timeout-ms").map(checked),
            stdio: given.all("COMMAND"),
        }
    }
}

fn provider_command(mut given: Matches) -> ProviderCommand {
    let Some((command, mut given)) = given.command.take() else {
        unreachable!("the parser needs a command after `kiss provider`")
    };
    match command {
        "list" => ProviderCommand::List {
            json: given.has("json"),
        },
        "add" => ProviderCommand::Add {
            id: given.need("ID"),
            base_url: given.need("base-url"),
            api: checked(given.need("api")),
            model: given.need("model"),
            name: given.one("name"),
            model_name: given.one("model-name"),
            api_key_env: given.one("api-key-env"),
            auth_provider: provider_id(given.one("auth-provider")),
            no_auth: given.has("no-auth"),
            headers: given.all("header"),
            reasoning: given.has("reasoning"),
            context_window: checked(given.need("context-window")),
            max_tokens: checked(given.need("max-tokens")),
        },
        "remove" => ProviderCommand::Remove {
            id: given.need("ID"),
        },
        _ => unreachable!("the table has a command provider {command} that has no type"),
    }
}

/// Accepts provider IDs that Pi renamed, such as `azure-openai-responses`.
fn provider_id(given: Option<String>) -> Option<String> {
    given.map(|id| canonical_provider_id(&id).to_owned())
}

/// The value of a text that the parser has checked.
fn checked<T: std::str::FromStr<Err: std::fmt::Debug>>(text: String) -> T {
    text.parse().expect("the table checks this value")
}

impl Args {
    /// Parse the command line. `kiss auth login …` and `kiss auth logout …`
    /// mean `kiss login …` and `kiss logout …`, as in Pi.
    pub fn try_parse_cli<I, T>(argv: I) -> Result<Self, Stop>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString>,
    {
        let mut argv: Vec<OsString> = argv.into_iter().map(Into::into).collect();
        if let [_, auth, action, ..] = argv.as_slice()
            && auth == "auth"
            && (action == "login" || action == "logout")
        {
            argv.remove(1);
        }
        parser::parse(&table::KISS, argv).map(Self::from)
    }

    /// Parses a command line that a test knows to be right.
    #[cfg(test)]
    pub fn parse_from<const N: usize>(argv: [&str; N]) -> Self {
        Self::try_parse_cli(argv).expect("a valid command line")
    }

    /// The per-run trust choice: `--approve` wins over `--no-approve`, and
    /// `None` means neither flag was given.
    pub fn trust_override(&self) -> Option<bool> {
        if self.approve {
            Some(true)
        } else if self.no_approve {
            Some(false)
        } else {
            None
        }
    }

    /// Whether this run loads project-local resources from `cwd`.
    pub fn project_trusted(&self, cwd: &std::path::Path) -> bool {
        kiss_coding::trust::resolve(cwd, self.trust_override())
    }

    pub fn split_csv(value: &Option<String>) -> Vec<String> {
        value
            .as_deref()
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<const N: usize>(argv: [&str; N]) -> Result<Args, Stop> {
        Args::try_parse_cli(argv)
    }

    /// The text for `argv` without styles, as [`Stop::print`] writes it.
    fn answer<const N: usize>(argv: [&str; N], width: usize) -> (String, i32, bool) {
        let stop = parse(argv).unwrap_err();
        (
            style::plain(&stop.render(width)),
            stop.exit_code(),
            stop.is_error(),
        )
    }

    #[test]
    fn parses_codex_device_login() {
        let args = parse(["kiss", "login", "openai-codex", "--device-code"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Login {
                provider,
                device_auth: true,
                ..
            }) if provider == "openai-codex"
        ));
    }

    #[test]
    fn parses_add_account_login() {
        let args = parse([
            "kiss",
            "login",
            "openai-codex",
            "--add-account",
            "--account-label",
            "work",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Login { provider, add_account: true, account_label: Some(label), .. })
                if provider == "openai-codex" && label == "work"
        ));
        assert!(parse(["kiss", "login", "anthropic", "--account-label", "x"]).is_err());
    }

    #[test]
    fn auth_login_and_logout_are_login_and_logout() {
        let args = parse(["kiss", "auth", "login", "radius", "--no-browser"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Login { provider, device_auth: true, .. }) if provider == "radius"
        ));
        let args = parse(["kiss", "auth", "logout", "openrouter"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Logout { provider }) if provider == "openrouter"
        ));
        let args = parse(["kiss", "auth", "anthropic"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Auth { action_or_provider: Some(provider), .. }) if provider == "anthropic"
        ));
    }

    #[test]
    fn parses_cursor_login_without_a_browser() {
        let args = parse(["kiss", "login", "cursor", "--no-browser"]).unwrap();
        assert!(
            matches!(args.command, Some(Command::Login { provider, device_auth: true, .. }) if provider == "cursor")
        );
    }

    #[test]
    fn parses_gateway_login_url() {
        let args = parse([
            "kiss",
            "login",
            "snowflake-cortex",
            "--api-key",
            "pat",
            "--base-url",
            "https://account.snowflakecomputing.com",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Login {
                provider,
                api_key: Some(key),
                base_url: Some(url),
                ..
            }) if provider == "snowflake-cortex"
                && key == "pat"
                && url == "https://account.snowflakecomputing.com"
        ));
    }

    #[test]
    fn parses_update_command() {
        let args = parse(["kiss", "update"]).unwrap();
        assert!(matches!(args.command, Some(Command::Update)));
    }

    #[test]
    fn parses_experimental_context_file() {
        let args = parse([
            "kiss",
            "--experimental-context-file",
            "--no-session",
            "-p",
            "test",
        ])
        .unwrap();
        assert!(args.experimental_context_file);
        assert!(args.no_session);
        assert_eq!(args.messages, ["test"]);
        assert!(!parse(["kiss"]).unwrap().experimental_context_file);
    }

    #[test]
    fn parses_cache_usage_filters() {
        let args = parse([
            "kiss",
            "cache-usage",
            "--session",
            "abc123",
            "--provider",
            "anthropic",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(Command::CacheUsage {
                session: Some(session),
                provider: Some(provider),
            }) if session == "abc123" && provider == "anthropic"
        ));
    }

    #[test]
    fn parses_doctor_summary() {
        let args = parse(["kiss", "doctor", "--summary"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Doctor { summary: true })
        ));
    }

    #[test]
    fn keeps_prompt_arguments() {
        let args = parse(["kiss", "fix", "the", "tests"]).unwrap();
        assert_eq!(args.messages, ["fix", "the", "tests"]);
        assert!(args.command.is_none());
    }

    #[test]
    fn parses_external_auth_import() {
        let args = parse(["kiss", "auth", "import", "anthropic", "--yes"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Auth {
                action_or_provider: Some(action),
                provider: Some(provider),
                yes: true,
            }) if action == "import" && provider == "anthropic"
        ));
    }

    #[test]
    fn end_of_options_keeps_flag_shaped_prompt_text() {
        let args = parse(["kiss", "--print", "--", "--provider", "openai", "-c"]).unwrap();
        assert!(args.print);
        assert_eq!(args.provider, None);
        assert!(!args.continue_recent);
        assert_eq!(args.messages, ["--provider", "openai", "-c"]);
    }

    #[test]
    fn parses_mcp_crud_and_headless_login() {
        let add = parse([
            "kiss",
            "mcp",
            "add",
            "demo",
            "--scope",
            "project",
            "--",
            "demo-server",
            "--stdio",
        ])
        .unwrap();
        assert!(matches!(
            add.command,
            Some(Command::Mcp {
                command: McpCommand::Add {
                    name,
                    scope: McpScope::Project,
                    server,
                }
            }) if name == "demo" && server.stdio == ["demo-server", "--stdio"]
        ));

        let login = parse(["kiss", "mcp", "login", "demo", "--no-browser"]).unwrap();
        assert!(matches!(
            login.command,
            Some(Command::Mcp {
                command: McpCommand::Login {
                    name,
                    no_browser: true,
                }
            }) if name == "demo"
        ));
    }

    #[test]
    fn old_azure_provider_id_means_azure() {
        let args = parse([
            "kiss",
            "--provider",
            "azure-openai-responses",
            "--model",
            "gpt-6.1-sol",
        ])
        .unwrap();
        assert_eq!(args.provider.as_deref(), Some("azure"));
        for command in ["login", "logout"] {
            let args = parse(["kiss", command, "azure-openai-responses"]).unwrap();
            assert!(matches!(
                args.command,
                Some(Command::Login { provider, .. } | Command::Logout { provider })
                    if provider == "azure"
            ));
        }
    }

    #[test]
    fn parses_custom_codex_provider() {
        let args = parse([
            "kiss",
            "provider",
            "add",
            "codex-lb",
            "--base-url",
            "http://127.0.0.1:2455/backend-api/codex",
            "--api",
            "codex",
            "--model",
            "gpt-5.6-sol",
            "--reasoning",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Provider {
                command: ProviderCommand::Add {
                    id,
                    api: kiss_ai::provider_config::ProviderApi::Codex,
                    reasoning: true,
                    ..
                }
            }) if id == "codex-lb"
        ));
    }

    #[test]
    fn approve_wins_and_comma_lists_drop_empty_entries() {
        let trust = |argv| {
            Args::try_parse_cli::<[&str; 3], _>(argv)
                .unwrap()
                .trust_override()
        };
        assert_eq!(trust(["kiss", "--approve", "--no-approve"]), Some(true));
        assert_eq!(trust(["kiss", "-p", "--no-approve"]), Some(false));
        assert_eq!(trust(["kiss", "-p", "x"]), None);
        assert_eq!(Args::split_csv(&Some(" a, ,b ,".into())), ["a", "b"]);
        assert!(Args::split_csv(&None).is_empty());
    }

    #[test]
    fn an_error_goes_to_standard_error_and_help_to_standard_output() {
        let (text, code, is_error) = answer(["kiss", "--verison"], 100);
        assert!(text.starts_with(
            "error: unexpected argument '--verison' found\n\n  tip: a similar argument exists: '--version'\n"
        ));
        assert_eq!((code, is_error), (2, true));
        let (text, code, is_error) = answer(["kiss", "mcp", "remove", "-h"], 100);
        assert_eq!(
            text,
            "Remove an MCP server from one scope

Usage: kiss mcp remove [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --scope <SCOPE>  [default: user] [possible values: user, project]
  -h, --help           Print help
"
        );
        assert_eq!((code, is_error), (0, false));
        let (text, code, is_error) = answer(["kiss", "mcp"], 100);
        assert!(text.contains("Usage: kiss mcp <COMMAND>"));
        assert_eq!((code, is_error), (2, true));
        let (text, code, _) = answer(["kiss", "--version"], 100);
        assert_eq!(
            (text, code),
            (concat!("kiss ", env!("CARGO_PKG_VERSION"), "\n").into(), 0)
        );
    }

    /// Every id that an argument names must belong to an argument.
    #[test]
    fn the_table_names_arguments_that_exist() {
        fn check(command: &parser::Command) {
            for arg in command.args() {
                let requires = [arg.requires].into_iter().filter(|id| !id.is_empty());
                for id in arg.conflicts.iter().copied().chain(requires) {
                    assert!(command.find(id).is_some(), "{} names {id}", arg.id());
                }
            }
            command.commands.iter().for_each(check);
        }
        check(&table::KISS);
    }
}
