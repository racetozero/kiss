//! The kiss command line as one constant table: every command, every argument,
//! and what help says about them.

use super::parser::{Accepts, Arg, Command};

const NUMBER: Accepts = Accepts::Parsed(|text| match text.parse::<u64>() {
    Ok(_) => Ok(()),
    Err(error) => Err(error.to_string()),
});
const PROVIDER_API: Accepts = Accepts::Parsed(|text| {
    match text.parse::<kiss_ai::provider_config::ProviderApi>() {
        Ok(_) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
});

pub static KISS: Command = Command {
    version: env!("CARGO_PKG_VERSION"),
    commands: &[
        Command::new("acp", "Serve KISS as an Agent Client Protocol agent over standard I/O", &[]),
        Command::new("cache-usage", "Show historical provider KV-cache rates", &[&[
            Arg::option("session", "ID_OR_FILE", "Limit the report to a session ID prefix or JSONL file path"),
            Arg::option("provider", "PROVIDER", "Limit the report to one provider ID"),
        ]]),
        Command::new("doctor", "Diagnose local health and provider network access", &[&[
            Arg::flag("summary", "Show one connectivity row for each provider"),
        ]]),
        Command::new("update", "Update KISS to the latest GitHub release", &[]),
        MCP,
        PROVIDER,
        Command::new("login", "Save credentials for a provider", &[LOGIN]),
        Command::new("logout", "Remove saved credentials for a provider", &[&[
            Arg::positional("PROVIDER", "").default("openai-codex"),
        ]]),
        Command::new("auth", "Show credential sources without showing secrets", &[&[
            Arg::positional("ACTION_OR_PROVIDER", "`import`, or a provider to show. By default, show all Pi providers. `kiss auth login <provider>` and `kiss auth logout <provider>` are `kiss login` and `kiss logout`"),
            Arg::positional("PROVIDER", "Provider to import when the first argument is `import`"),
            Arg::flag("yes", "Import without an interactive confirmation").short('y'),
        ]]),
    ],
    ..Command::new("kiss", "kiss: a fast, minimal terminal coding agent", &[ROOT])
};

const ROOT: &[Arg] = &[
    Arg::positional("MESSAGES", "Messages and @file attachments").repeats(),
    Arg::flag("print", "Print response and exit (non-interactive)").short('p'),
    Arg::option("mode", "MODE", "Output mode: `json` emits one event per line. `rpc` also accepts commands as JSON lines on stdin (see docs/rpc.md)"),
    Arg::option("rpc-listen", "ADDR", "Serve `--mode rpc` over WebSocket on this address instead of stdin and stdout, for example 127.0.0.1:9944. Browser clients need this"),
    Arg::option("export", "FILE", "Export a session file to HTML: --export <in> [out]").values(1, 2).repeats(),
    // Model options.
    Arg::option("provider", "PROVIDER", "Provider to search for --model, such as anthropic, openai, or google. Requires --model").requires("model"),
    Arg::option("model", "MODEL", "Model pattern or id. Supports provider/id and :<thinking> suffix"),
    Arg::option("api-key", "API_KEY", "API key override for the selected provider"),
    Arg::option("thinking", "THINKING", "Thinking level: off, minimal, low, medium, high, xhigh, max"),
    Arg::option("models", "MODELS", "Comma-separated patterns for Ctrl+P model cycling"),
    Arg::option("list-models", "SEARCH", "List available models, optionally filtered").values(0, 1),
    // Session options.
    Arg::flag("continue", "Continue most recent session").short('c'),
    Arg::flag("resume", "Browse and select a session").short('r'),
    Arg::option("session", "SESSION", "Use a specific session file or partial session id"),
    Arg::option("fork", "FORK", "Fork a session file or partial id into a new session"),
    Arg::option("session-dir", "SESSION_DIR", "Custom session storage directory"),
    Arg::flag("no-session", "Ephemeral mode. Do not save the session"),
    Arg::flag("experimental-context-file", "Let the model edit its live conversation through a context file (experimental)"),
    Arg::option("name", "NAME", "Set session display name at startup").short('n'),
    // Tool options.
    Arg::option("tools", "TOOLS", "Allowlist tools (comma separated). `*` matches any characters. `+name` and `-name` entries change the default tools instead. The MCP tool stays on unless an entry names it").short('t'),
    Arg::option("exclude-tools", "EXCLUDE_TOOLS", "Disable tools (comma separated). `*` matches any characters").short_alias('x'),
    Arg::flag("no-tools", "Disable all tools"),
    Arg::flag("no-mcp", "Disable MCP servers for this run"),
    // Resource options.
    Arg::option("skill", "SKILLS", "Load a skill file or directory (repeatable)").repeats(),
    Arg::flag("no-skills", "Disable skill discovery"),
    Arg::option("prompt-template", "PROMPT_TEMPLATES", "Load a prompt template (repeatable)").repeats(),
    Arg::flag("no-prompt-templates", "Disable prompt template discovery"),
    Arg::option("theme", "THEMES", "Load a theme file (repeatable)").repeats(),
    Arg::flag("no-themes", "Disable theme discovery"),
    Arg::flag("no-context-files", "Disable AGENTS.md / CLAUDE.md discovery").short_alias('C'),
    Arg::option("system-prompt", "SYSTEM_PROMPT", "Replace the default system prompt"),
    Arg::option("append-system-prompt", "APPEND_SYSTEM_PROMPT", "Append to the system prompt"),
    // Trust.
    Arg::flag("approve", "Trust project-local files for this run").short('a'),
    Arg::flag("no-approve", "Ignore project-local files for this run"),
    Arg::flag("verbose", "Force verbose startup output"),
];

const LOGIN: &[Arg] = &[
    Arg::positional("PROVIDER", "Provider ID. OpenAI Codex uses ChatGPT subscription login").default("openai-codex"),
    Arg::flag("device-auth", "Use a headless flow. Cursor prints a sign-in link; OpenAI Codex uses a device code").aliases("device-code", "no-browser").conflicts(&["browser"]),
    Arg::flag("browser", "Use browser login. This is the OAuth default"),
    Arg::option("api-key", "KEY", "Store this API key without an interactive prompt"),
    Arg::option("base-url", "URL", "Account or workspace URL for a gateway provider").conflicts(&["browser", "device-auth", "entra-id"]),
    Arg::flag("entra-id", "Use the Microsoft Entra default credential chain (Azure OpenAI)").conflicts(&["api-key", "browser", "device-auth"]),
    Arg::flag("add-account", "Add this login as another account in the provider's pool instead of replacing the saved one. KISS switches to the next pooled account when the active one is rate limited").conflicts(&["entra-id"]),
    Arg::option("account-label", "LABEL", "Label for the added account (default: \"account N\")").requires("add-account"),
];

const NAME: Arg = Arg::positional("NAME", "").required();
const SCOPE: Arg = Arg::option("scope", "SCOPE", "").default("user").accepts(Accepts::Variant(&["user", "project"]));
const JSON: Arg = Arg::flag("json", "");

const MCP: Command = Command {
    commands: &[
        Command::new("list", "List configured MCP servers", &[&[JSON]]),
        Command::new("get", "Show one MCP server without secrets", &[&[NAME, JSON]]),
        Command::new("add", "Add an MCP server", &[&[NAME, SCOPE], MCP_SERVER]),
        Command::new("update", "Update an MCP server", &[&[NAME, SCOPE], MCP_SERVER]),
        Command::new("remove", "Remove an MCP server from one scope", &[&[NAME, SCOPE]]),
        Command::new("enable", "Enable an MCP server", &[&[NAME, SCOPE]]),
        Command::new("disable", "Disable an MCP server", &[&[NAME, SCOPE]]),
        Command::new("login", "Sign in to an OAuth MCP server", &[&[
            NAME,
            Arg::flag("no-browser", "Print the URL and accept a pasted redirect URL"),
        ]]),
        Command::new("logout", "Remove saved OAuth credentials for an MCP server", &[&[NAME]]),
        Command::new("test", "Connect to a server and list its capabilities", &[&[NAME]]),
    ],
    ..Command::new("mcp", "Configure and use Model Context Protocol servers", &[])
};

const MCP_SERVER: &[Arg] = &[
    Arg::option("url", "URL", "Streamable HTTP endpoint").conflicts(&["COMMAND"]),
    Arg::option("env", "KEY=VALUE", "Environment value for a stdio server. Repeat as KEY=VALUE").repeats(),
    Arg::option("header", "KEY=VALUE", "HTTP header. Repeat as KEY=VALUE").repeats(),
    Arg::option("cwd", "CWD", "Working directory for a stdio server"),
    Arg::option("description", "DESCRIPTION", "One line that tells the model what the server is for"),
    Arg::option("auth", "MODE", "HTTP authentication mode: oauth, bearer, or none").conflicts(&["auth-provider"]),
    Arg::option("auth-provider", "PROVIDER", "Send the token of this KISS provider login, such as radius. User scope only"),
    Arg::option("bearer-token", "TOKEN", "Bearer token value. Environment expansion uses ${NAME}").conflicts(&["bearer-token-env"]),
    Arg::option("bearer-token-env", "NAME", "Environment variable that contains a bearer token"),
    Arg::option("oauth-scope", "SCOPES", "OAuth scopes, separated by spaces"),
    Arg::option("client-id", "CLIENT_ID", "Preregistered OAuth client ID"),
    Arg::option("client-secret", "CLIENT_SECRET", "OAuth client secret"),
    Arg::flag("client-credentials", "Use the OAuth client_credentials grant"),
    Arg::option("redirect-uri", "REDIRECT_URI", "OAuth callback URI"),
    Arg::option("oauth-client-name", "NAME", "client_name for OAuth dynamic client registration"),
    Arg::option("auth-server-metadata-url", "URL", "Authorization server metadata URL to use instead of discovery"),
    Arg::option("client-metadata-url", "URL", "Identify KISS with this Client ID Metadata Document (https URL) instead of dynamic client registration"),
    Arg::option("oauth-client-registration", "MODE", "OAuth client registration: auto (the default), dcr, or cimd").accepts(Accepts::OneOf(&["auto", "dcr", "cimd"])),
    Arg::option("timeout-ms", "TIMEOUT_MS", "Request timeout in milliseconds").accepts(NUMBER),
    Arg::positional("COMMAND", "Stdio command and arguments. Put these after `--`").repeats().last().conflicts(&["url"]),
];

const PROVIDER: Command = Command {
    commands: &[
        Command::new("list", "List custom providers", &[&[JSON]]),
        Command::new("add", "Add or replace a custom OpenAI-compatible provider", &[&[
            Arg::positional("ID", "Provider ID used in provider/model selectors").required(),
            Arg::option("base-url", "BASE_URL", "Root API URL, without an inferred `/v1` suffix").required(),
            Arg::option("api", "API", "API wire format: chat-completions, responses, or codex").required().accepts(PROVIDER_API),
            Arg::option("model", "MODEL", "Model ID served by this provider").required(),
            Arg::option("name", "NAME", "Provider display name"),
            Arg::option("model-name", "MODEL_NAME", "Model display name"),
            Arg::option("api-key-env", "API_KEY_ENV", "Environment variable that contains the provider API key").conflicts(&["auth-provider"]),
            Arg::option("auth-provider", "AUTH_PROVIDER", "Existing provider whose saved credentials authenticate this provider"),
            Arg::flag("no-auth", "Use a placeholder key for a server that needs no client authentication").conflicts(&["api-key-env", "auth-provider"]),
            Arg::option("header", "KEY=VALUE", "HTTP header. Repeat as KEY=VALUE").repeats(),
            Arg::flag("reasoning", "Mark this model as a reasoning model"),
            Arg::option("context-window", "CONTEXT_WINDOW", "Model context window").default("128000").accepts(NUMBER),
            Arg::option("max-tokens", "MAX_TOKENS", "Maximum output tokens").default("16384").accepts(NUMBER),
        ]]),
        Command::new("remove", "Remove a custom provider", &[&[Arg::positional("ID", "").required()]]),
    ],
    ..Command::new("provider", "Configure OpenAI-compatible model providers", &[])
};
