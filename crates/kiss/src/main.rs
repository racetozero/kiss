mod args;
mod attachments;
mod auth_flow;
mod cache;
mod doctor;
mod file_search;
mod job_ui;
mod modes {
    pub mod acp;
    pub mod interactive;
    pub mod json;
    pub mod print;
    pub mod rpc;
}
mod mcp_cli;
mod notifications;
#[cfg(target_os = "macos")]
mod pasteboard;
mod provider_cli;
mod session_picker;
mod session_sources;
mod setup;
mod slash_commands;
mod terminal_hosts;
mod update;
mod voice;
mod workflow_ui;

use args::{Args, Command};
use kiss_ai::auth::{LoginMethod, login_methods};
use std::io::{IsTerminal as _, Write as _};
use std::process::ExitCode;

// mimalloc was faster than the system allocator and jemalloc in the release
// benchmarks. The Python and Node modules set it too. The library crates do
// not, so that Rust programs that embed the SDK choose their own allocator.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// KISS returns from `main` instead of calling `std::process::exit`. On
// windows-msvc `std::process::exit` calls `ExitProcess`, which skips the C
// runtime `atexit` handlers. The LLVM PGO instrumentation writes its counters
// from such a handler, so an early exit leaves empty `.profraw` files and the
// release PGO training step fails. See rust-lang/rust#77553.
fn main() -> ExitCode {
    terminal_hosts::take_program_resume_token();
    let args = match Args::try_parse_cli(std::env::args_os()) {
        Ok(args) => args,
        Err(stop) => {
            stop.print();
            return exit_code(stop.exit_code());
        }
    };
    // Every mode resolves paths from the working directory.
    if let Err(error) = std::env::current_dir() {
        eprintln!(
            "error: KISS cannot read the current working directory ({error}). It may have been deleted. Change to an existing directory, for example with `cd ~`, and run kiss again"
        );
        return ExitCode::from(1);
    }
    // The main thread draws, and heavy work has threads of its own. What is left for the workers is
    // mostly waiting, and each of them keeps memory.
    let workers = std::thread::available_parallelism().map_or(1, |cores| cores.get().min(2));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = runtime.block_on(run(args)).unwrap_or_else(|err| {
        eprintln!("error: {err:#}");
        1
    });
    // Do not wait for detached background work, the same as the earlier exit.
    runtime.shutdown_background();
    exit_code(code)
}

// mimalloc returns freed memory to the operating system only when the
// program allocates or frees again later. An idle session does neither, so
// it kept several megabytes that it no longer used. Interactive mode calls
// this a short time after activity stops.
pub(crate) fn release_idle_memory() {
    unsafe extern "C" {
        // From the mimalloc library that the `mimalloc` crate links.
        fn mi_collect(force: bool);
    }
    // SAFETY: `mi_collect` may be called from any thread at any time.
    unsafe { mi_collect(true) }
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

async fn run(args: Args) -> anyhow::Result<i32> {
    if let Some(command) = &args.command {
        return run_command(&args, command).await;
    }

    // --list-models
    if let Some(search) = &args.list_models {
        let mut registry = kiss_ai::Registry::load(None);
        let warnings = registry.refresh_dynamic(|_| true).await;
        for warning in registry.problems.iter().chain(&warnings) {
            eprintln!("warning: {warning}");
        }
        let needle = search.to_lowercase();
        for (_, model) in registry.available_models() {
            let label = format!("{}/{}", model.provider, model.id);
            if needle.is_empty() || label.to_lowercase().contains(&needle) {
                println!(
                    "{label}\t{}\tctx {}k",
                    model.display_name(),
                    model.context_window / 1000
                );
            }
        }
        return Ok(0);
    }

    // --export <in> [out]
    if let Some(export_args) = &args.export {
        let input = std::path::PathBuf::from(&export_args[0]);
        let manager = kiss_coding::SessionManager::open(&input)?;
        let output = export_args
            .get(1)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| input.with_extension("html"));
        kiss_coding::export::export_session(&manager, &output, None)?;
        println!("exported to {}", output.display());
        return Ok(0);
    }

    match args.mode.as_deref() {
        Some("json") => modes::json::run(&args).await,
        Some("rpc") => modes::rpc::run(&args).await,
        Some(other) => anyhow::bail!("unknown mode: {other} (supported: json, rpc)"),
        None if args.print => modes::print::run(&args).await,
        None => modes::interactive::run(&args).await,
    }
}

async fn run_command(args: &Args, command: &Command) -> anyhow::Result<i32> {
    match command {
        Command::Acp => modes::acp::run(args).await,
        Command::CacheUsage { session, provider } => {
            let cwd = std::env::current_dir()?;
            let settings = kiss_coding::Settings::load(&cwd, args.project_trusted(&cwd));
            let session_dir = setup::session_dir(args, &settings);
            println!(
                "{}",
                cache::render_saved(&session_dir, session.as_deref(), provider.as_deref())?
            );
            Ok(0)
        }
        Command::Doctor { summary } => doctor::run(*summary).await,
        Command::Update => {
            eprintln!("Checking for a KISS update...");
            println!("{}", update::run(update::CommandOutput::Terminal).await?);
            Ok(0)
        }
        Command::Mcp { command } => mcp_cli::run(command, args.trust_override()).await,
        Command::Provider { command } => provider_cli::run(command),
        Command::Login {
            provider,
            device_auth,
            browser: _,
            api_key,
            base_url,
            entra_id,
            add_account,
            account_label,
        } => {
            if *add_account {
                kiss_ai::auth::accounts::begin_add(provider)?;
            } else {
                kiss_ai::auth::accounts::cancel_add(provider)?;
            }
            let result = async {
                if *entra_id && provider != "azure" {
                    anyhow::bail!(
                        "--entra-id works only with the azure provider, but you gave {provider}. Run kiss login azure --entra-id"
                    );
                }
                if *entra_id {
                    kiss_ai::auth::store_azure_entra_id()?;
                    println!("Saved Microsoft Entra ID credentials for {provider}.");
                } else {
                    let gateway_provider = matches!(
                        provider.as_str(),
                        "databricks-unity-gateway" | "snowflake-cortex"
                    );
                    if base_url.is_some() && !gateway_provider {
                        anyhow::bail!(
                            "provider '{provider}' does not accept --base-url. Omit it and use the provider's normal login command"
                        );
                    }
                    if api_key.is_none()
                        && login_methods(provider).iter().any(|method| {
                            matches!(
                                method,
                                LoginMethod::BrowserOAuth
                                    | LoginMethod::DeviceOAuth
                                    | LoginMethod::ManualOAuth
                            )
                        })
                    {
                        run_oauth_login(provider, *device_auth).await?;
                        println!("Saved OAuth credentials for {provider}.");
                    } else {
                        let key = match api_key {
                            Some(key) => key.clone(),
                            None => rpassword::prompt_password(format!("API key for {provider}: "))?,
                        };
                        if key.trim().is_empty() {
                            anyhow::bail!(
                                "the credential for provider '{provider}' is empty. Enter a non-empty API key or bearer token and retry login"
                            );
                        }
                        if gateway_provider {
                            let gateway_url = match base_url.as_deref() {
                                Some(url) => url.to_string(),
                                None if std::io::stdin().is_terminal() => {
                                    let label = if provider == "databricks-unity-gateway" {
                                        "Databricks workspace URL"
                                    } else {
                                        "Snowflake account, Cortex, or AI Gateway URL"
                                    };
                                    print!("{label}: ");
                                    std::io::stdout().flush()?;
                                    let mut value = String::new();
                                    std::io::stdin().read_line(&mut value)?;
                                    value.trim().to_string()
                                }
                                None => anyhow::bail!(
                                    "provider '{provider}' needs an account URL. Pass --base-url with an HTTP or HTTPS workspace, Cortex, or AI Gateway URL"
                                ),
                            };
                            kiss_ai::auth::store_gateway_credential(provider, key.trim(), &gateway_url)?;
                            println!("Saved bearer token and base URL for {provider}.");
                        } else {
                            kiss_ai::auth::store_api_key(provider, key.trim())?;
                            println!("Saved API key for {provider}.");
                        }
                    }
                }
                if *add_account {
                    match kiss_ai::auth::accounts::finish_add(provider, account_label.as_deref())? {
                        Some(added) => {
                            println!(
                                "{}",
                                kiss_ai::auth::accounts::added_message(provider, &added)
                            )
                        }
                        None => println!("That {provider} account is already in the pool."),
                    }
                }
                Ok(0)
            }.await;
            if result.is_err() && *add_account {
                kiss_ai::auth::accounts::cancel_owned_add(provider)?;
            }
            result
        }
        Command::Logout { provider } => {
            if kiss_ai::auth::remove_api_key(provider)? {
                println!("Removed saved credentials for {provider}.");
            } else {
                println!("No saved credentials for {provider}.");
            }
            Ok(0)
        }
        Command::Auth {
            action_or_provider,
            provider,
            yes,
        } if action_or_provider.as_deref() == Some("import") => {
            import_external_credentials(provider.as_deref(), *yes)
        }
        Command::Auth {
            action_or_provider,
            provider: _,
            yes: _,
        } => {
            let providers: Vec<&str> = match action_or_provider.as_deref() {
                Some(provider) => vec![kiss_ai::registry::canonical_provider_id(provider)],
                None => kiss_ai::registry::BUILTIN_PROVIDER_IDS.to_vec(),
            };
            let external = kiss_ai::auth::external::discover();
            for provider in providers {
                let source = match kiss_ai::auth::stored_auth_kind(provider) {
                    Some(kiss_ai::auth::StoredAuthKind::OAuth) => "saved OAuth",
                    Some(kiss_ai::auth::StoredAuthKind::AzureEntraId) => "saved Microsoft Entra ID",
                    Some(kiss_ai::auth::StoredAuthKind::ApiKey) => "saved API key",
                    None => {
                        let environment = kiss_ai::auth::env_var_names(provider)
                            .iter()
                            .find(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
                            .copied();
                        if let Some(environment) = environment {
                            environment
                        } else if let Some(found) =
                            external.iter().find(|source| source.provider == provider)
                        {
                            println!(
                                "{provider}\texternal {} ({})",
                                found.application, found.location
                            );
                            continue;
                        } else {
                            "not configured"
                        }
                    }
                };
                println!("{provider}\t{source}");
            }
            Ok(0)
        }
    }
}

async fn run_oauth_login(provider: &str, headless: bool) -> anyhow::Result<()> {
    let cancel = tokio_util::sync::CancellationToken::new();
    let signal_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });
    if (!headless || provider == "cursor")
        && login_methods(provider).contains(&LoginMethod::BrowserOAuth)
    {
        let result = auth_flow::login_browser(provider, &cancel, |url| {
            println!("Open this URL to sign in:\n{url}");
            if provider == kiss_ai::auth::google_ai_ultra::PROVIDER {
                println!("{}", kiss_ai::auth::google_ai_ultra::UNPAID_SERVICES_NOTICE);
            }
            if !headless && !auth_flow::open_browser(url) {
                eprintln!("The browser did not open. Open the URL manually.");
            }
        })
        .await;
        signal_task.abort();
        return result;
    }
    let result: anyhow::Result<kiss_ai::auth::OAuthCredential> = async {
        match provider {
            "openai-codex" if headless => {
                let config = kiss_ai::auth::openai_codex::OAuthConfig::default();
                let device =
                    kiss_ai::auth::openai_codex::start_device_authorization(&config, &cancel)
                        .await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::openai_codex::finish_device_authorization(&config, &device, &cancel)
                    .await
            }
            "anthropic" if headless => {
                let config = kiss_ai::auth::anthropic::OAuthConfig::default();
                let pending = kiss_ai::auth::anthropic::start_authorization(&config)?;
                println!("Open this URL to sign in:\n{}", pending.authorization_url);
                let input = rpassword::prompt_password(
                    "Paste the final callback URL or authorization code: ",
                )?;
                kiss_ai::auth::anthropic::finish_authorization(&config, &pending, &input, &cancel)
                    .await
            }
            kiss_ai::auth::google_ai_ultra::PROVIDER if headless => {
                let config = kiss_ai::auth::google_ai_ultra::OAuthConfig::default();
                // A Desktop app client accepts any loopback port. Nothing
                // listens here: the user pastes the URL the browser shows.
                let pending = kiss_ai::auth::google_ai_ultra::start_authorization(
                    &config,
                    "http://127.0.0.1:8085/oauth2callback",
                )?;
                println!("Open this URL to sign in:\n{}", pending.authorization_url);
                println!("{}", kiss_ai::auth::google_ai_ultra::UNPAID_SERVICES_NOTICE);
                let input = prompt_line(
                    "Paste the final URL from the browser's address bar after you allow access: ",
                )?;
                kiss_ai::auth::google_ai_ultra::finish_authorization(
                    &config, &pending, &input, &cancel,
                )
                .await
            }
            "openrouter" if headless => {
                let config = kiss_ai::auth::openrouter::OAuthConfig::default();
                let pending = kiss_ai::auth::openrouter::start_authorization(
                    &config,
                    "http://localhost:8484/oauth/callback",
                )?;
                println!("Open this URL to sign in:\n{}", pending.authorization_url);
                let input = rpassword::prompt_password(
                    "Paste the final callback URL or authorization code: ",
                )?;
                kiss_ai::auth::openrouter::finish_authorization(&config, &pending, &input, &cancel)
                    .await
            }
            "github-copilot" => {
                let domain = prompt_line("GitHub Enterprise domain (blank for github.com): ")?;
                let config = kiss_ai::auth::github_copilot::OAuthConfig {
                    domain: kiss_ai::auth::github_copilot::normalize_domain(&domain)?,
                };
                let device = kiss_ai::auth::github_copilot::start(&config, &cancel).await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::github_copilot::finish(&config, &device, &cancel).await
            }
            "kimi-coding" => {
                let config = kiss_ai::auth::kimi_coding::OAuthConfig::default();
                let device = kiss_ai::auth::kimi_coding::start(&config, &cancel).await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::kimi_coding::finish(&config, &device, &cancel).await
            }
            "meta" => {
                let config = kiss_ai::auth::meta::OAuthConfig::default();
                let device = kiss_ai::auth::meta::start(&config, &cancel).await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::meta::finish(&config, &device, &cancel).await
            }
            "xai" => {
                let config = kiss_ai::auth::xai::OAuthConfig::default();
                let device = kiss_ai::auth::xai::start(&config, &cancel).await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::xai::finish(&config, &device, &cancel).await
            }
            "radius" => {
                let config = kiss_ai::auth::radius::OAuthConfig::default();
                let device = kiss_ai::auth::radius::start_device(&config, &cancel).await?;
                show_device_code(&device.verification_uri, &device.user_code);
                kiss_ai::auth::radius::finish_device(&config, &device, &cancel).await
            }
            _ => anyhow::bail!("{provider} does not support OAuth login"),
        }
    }
    .await;
    signal_task.abort();
    match result {
        Ok(credential) => kiss_ai::auth::store_oauth(provider, credential),
        Err(error) => Err(error),
    }
}

fn show_device_code(url: &str, code: &str) {
    println!("Open {url}");
    println!("Enter code: {code}");
}

fn prompt_line(prompt: &str) -> anyhow::Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut value = String::new();
    std::io::stdin().read_line(&mut value)?;
    Ok(value.trim().to_string())
}

fn import_external_credentials(provider: Option<&str>, yes: bool) -> anyhow::Result<i32> {
    let mut selected = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for source in kiss_ai::auth::external::discover() {
        if provider.is_some_and(|provider| provider != source.provider) {
            continue;
        }
        if seen.insert(source.provider.clone()) {
            selected.push(source);
        }
    }
    if selected.is_empty() {
        match provider {
            Some(provider) => println!("No supported external credentials found for {provider}."),
            None => println!("No supported external credentials found."),
        }
        return Ok(0);
    }

    println!("Found external credentials:");
    for source in &selected {
        println!(
            "  {}\t{}\t{}",
            source.provider, source.application, source.location
        );
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            anyhow::bail!("credential import needs a terminal or --yes");
        }
        print!("Import these credentials into ~/.kiss/agent/auth.json? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Import cancelled.");
            return Ok(0);
        }
    }
    for source in &selected {
        kiss_ai::auth::external::import(source)?;
        println!(
            "Imported {} credentials from {}.",
            source.provider, source.application
        );
    }
    Ok(0)
}
