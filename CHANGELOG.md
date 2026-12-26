# Changelog

## Unreleased

### Changed

- KISS is less than half of its size (12 MB in place of 30 on Apple silicon), starts
  with less than half of the memory, and opens long sessions, searches files
  and shows streamed answers with much less processor time.
- macOS and Windows check the certificate of each server themselves, so KISS no
  longer reads the whole list at each start. MCP sign-in now follows
  `HTTPS_PROXY`, `NO_PROXY` and `SSL_CERT_FILE` as the providers do.
- The code of KISS has no `unsafe` Rust, and the compiler refuses it.
- KISS needs macOS 13 or later, also in its Python and Node.js packages. On
  macOS 11 and 12, stay on 0.0.51.

### Fixed

- A very long streamed message no longer costs more time with each piece of it.
- A tool server that ignores the end of its input no longer stays alive after
  KISS ends.
- A queued message with several lines no longer breaks the rows below it. It
  shows on one row until it is sent.

## 0.0.51 - 2026-12-21

### Changed

- KISS tracks Pi v1.11.0. The model catalog is `@earendil-works/pi-ai@1.11.0`:
  it adds Claude Opus 5.6 and Claude Sonnet 5.6 on Anthropic and gateways,
  Gemini Helium on Google, the Google AI Ultra plan, OpenRouter, Vercel AI
  Gateway, OpenCode, and GitHub Copilot, Mistral 5 Flash and Nano, and
  DeepSeek V4.1 Flash 1214 on many providers, and removes models that their
  providers shut down, such as GPT-5 and o3 on OpenAI and Azure.
- The default Google AI Ultra plan model is Gemini Helium, as in Pi v1.11.0.
- The `read` tool names the file in an image result (`Read image file
  shots/a.png [image/png]`), so after several image reads the model can tell
  the images apart.
- PowerShell commands run with `POWERSHELL_TELEMETRY_OPTOUT=1` unless the
  environment sets it, so `pwsh` skips its startup telemetry.

### Fixed

- Gemini Helium and other Gemini models whose IDs have no version get a
  thinking level instead of a token budget, from Pi v1.11.0. KISS now reads
  `compat.thinkingConfig` from the catalog and from `models.json`.
- A Radius sign-in is no longer sent to a gateway other than the one that
  issued it, for example after `RADIUS_GATEWAY` changed. KISS asks you to
  sign in to Radius again. Sign-ins from before this release have no gateway
  and still work.
- Fuzzy model search finds the model for a model word followed by its
  version: `opus55` finds Claude Opus 5.5 before Claude Sonnet 5.5.

## 0.0.50 - 2026-12-15

### Fixed

- The release builds from a commit that passes CI. v0.0.49 had a Clippy
  error in the key decoder; the behavior is the same.

## 0.0.49 - 2026-12-15

### Fixed

- Ctrl+Space, Ctrl+\\, Ctrl+], Ctrl+^, and Ctrl+_ no longer type invisible
  characters into the prompt in terminals without the Kitty keyboard
  protocol, such as inside tmux or herdr. C1 control codes are dropped too.
- Two Escape presses that arrive together count as two presses instead of
  being lost.
- The numpad types digits and symbols when another program left the
  terminal in application keypad mode, and SS3 keys with a modifier digit,
  such as `ESC O 5 P`, no longer type a letter.
- Numpad keys type their digits and symbols again in terminals that use
  the Kitty keyboard protocol, such as Kitty, Ghostty, and WezTerm. With
  Num Lock off, the keypad arrows, Home, End, Page Up, Page Down, and
  Delete move and delete as the main keys do.
- Images no longer make Anthropic requests fail with
  `image_dimensions_too_large`. The Claude API refuses an image with a side
  over 3000 px when a request holds more than 20 images, counting earlier
  turns. The read tool, dropped files, and clipboard pastes now scale every
  PNG, JPEG, GIF, and WebP image to 2000 px on its longest side and 3.75 MB,
  and photos keep JPEG and their EXIF rotation. Anthropic and Bedrock
  requests also scale oversized images that older sessions saved, so those
  sessions work again when resumed.

## 0.0.48 - 2026-12-12

### Added

- Files dragged onto the terminal become attachments, as in Codex and Claude
  Code. A dropped image (PNG, JPEG, GIF, or WebP, found from its bytes) shows
  as `[Image #N]` in the prompt, and its bytes go to the model as an image
  block next to the text. KISS reads the bytes at drop time, so a dragged
  screenshot thumbnail still works after macOS deletes its temporary file.
  Delete the placeholder to remove the image. A dropped file of another kind,
  or an image when the model has no image input, becomes the `@path` mention
  that the `@` menu inserts. A PNG larger than 3.75 MB (5 MB as base64, the
  Amazon Bedrock limit per image) is scaled down until it fits; a larger
  image in another format becomes a mention, with a message that tells you
  to make it smaller. KISS reads `file://` URLs, quoted paths, and
  backslash-escaped spaces. A paste changes only when every part of it is an
  absolute path to a file or directory that exists, and never in a `!` or `/`
  draft.
- Images paste from the clipboard. Terminals paste only text, so an image
  paste reaches KISS as an empty paste (for example Cmd+V in the VS Code
  terminal, whose xterm.js sends an empty bracketed paste) or as `Ctrl+V`,
  and KISS then reads the clipboard itself with
  `arboard`, as Claude Code and Codex do. On Wayland compositors that
  `arboard` cannot read, KISS runs `wl-paste`. The image becomes
  `[Image #N]`. An image longer than 2000 px on a side is scaled down, and a
  PNG over the size limit is scaled down until it fits. Files copied in a
  file manager become `@path` mentions. Over SSH the clipboard is on another
  computer, and KISS says so.

### Changed

- KISS tracks Pi v1.10.0. The model catalog is `@earendil-works/pi-ai@1.10.0`:
  it adds GPT-6.3 Astra on OpenAI, OpenAI Codex, Azure, OpenRouter, Vercel AI
  Gateway, and OpenCode (it has no thinking level `off`), Inkling 2 Mini on
  NVIDIA, and more Fireworks spot routers, and removes models that their
  providers shut down, such as Radius `balanced`, `cheap`, and `precise`, and
  OpenAI o3 on OpenRouter.
- The system prompt names the model it is sent to, from Pi v1.9.1: "You are
  powered by the model ... (provider: ...)". KISS adds it to each request, so
  it follows a model switch. Without it, Qwen4 35B A3B skipped reasoning on
  about half of its agent turns.
- The default Radius model is `deepseek-v4.1-flash`, as in Pi v1.9.1.

### Fixed

- Qwen Token Plan models now turn thinking off at thinking level `off`, from
  Pi v1.10.0 (#12996). KISS did not send Qwen's `enable_thinking` toggle, so
  it could not turn their thinking off. Toggle-only qwen3.6 and qwen3.7 models
  also get a `thinking_budget`, so thinking cannot use the whole answer.
- An `edit` and a `write` of the same file through a symlink, or in other
  casing on Windows, now wait for each other, from Pi v1.10.0 (#13027).
- The prompt no longer crashes when the text before the cursor has a
  multi-byte space, such as the U+202F before "PM" in a macOS screenshot name.

## 0.0.47 - 2026-12-10

### Added

- Google AI Ultra plan sign-in, from Pi v1.9.0 (#12614): `kiss login
google-ai-ultra` or `/login google-ai-ultra` gives Gemini 4 Hydrogen, Neon,
  Carbon, and Gemini 3.5 Flash-Lite on the plan's monthly allowance. The
  sign-in is Google OAuth with a loopback redirect, PKCE, and DPoP: Google
  binds the refresh token to a P-256 key made on this machine, and KISS signs
  every token request with it. `--device-auth` and "Sign in and paste
  callback" take the final URL from the browser instead. The requests use
  Google's Interactions API (`google-interactions`). A per-minute limit is
  retried; the used-up monthly allowance and a model outside the plan stop at
  once with Google's message and, when Google sends one, the reset time. KISS
  uses Pi's Google client.

### Changed

- KISS tracks Pi v1.9.0. The model catalog is `@earendil-works/pi-ai@1.9.0`:
  it adds the Google AI Ultra plan, MiniMax M4, Muse Ember 1.1, GPT-5.4 and
  GPT-5.5 and GLM-5.4 on Bedrock, Kimi K3.1 Pro and GLM-5.4 on the Qwen Token
  Plan, and MiMo V2.6 Pro UltraSpeed on the Xiaomi Token Plan, and removes
  models that their providers shut down, such as Claude Sonnet 4.5 on OpenCode
  and GPT-4 on OpenRouter.
- An MCP stdio server runs in its own process group (a job object on
  Windows). When the server ends, also on its own, KISS signals the group, so
  helper processes and wrapped servers do not keep running.
- The `mcp` tool description skips a heading line that ends in `:` in a
  server's description, such as "Azure MCP server usage rules:".
- The `cursor` provider answers Cursor's own Read, Write, Grep, Glob, Ls, and
  MCP-state requests instead of rejecting them, over HTTP/2 and HTTP/1. They
  run as KISS `read`, `write`, `grep`, `find`, and `ls` calls, so they show in
  the session and permissions apply. When `grep`, `find`, or `ls` is off and
  `bash` is on, they run as `rg` or `ls` through `bash` (not on Windows). Each
  rejection cost the model a step: tasks in a test repository take about a
  third less time.

### Fixed

- An invalid `keybindings.json`, such as one with a trailing comma, now shows
  a warning at startup and after `/reload`. KISS used to ignore it without a
  message (Pi #12735). The default keybindings stay in effect until the file
  is fixed.
- The MCP OAuth callback answers 400 to a request that is not a callback URL
  and keeps waiting for the real one. Before, such a request from any local
  process ended the sign-in.

- A Mermaid flowchart or state diagram that is too wide for the terminal now
  renders again with narrower node labels until it fits. `mermaid-text` wraps
  labels in one try only, so large diagrams used to show their source and say
  "Mermaid diagram needs N columns". A diagram that still does not fit says
  how many columns its narrowest render needs.
- A Mermaid sequence diagram with an async (`-)`, `--)`), cross (`-x`,
  `--x`), or two-way (`<<->>`, `<<-->>`) arrow now renders. `mermaid-text`
  does not know these arrows and rejected the whole diagram, so KISS draws
  them as arrows with a head, solid or dashed as written.

## 0.0.46 - 2026-12-05

### Changed

- KISS tracks Pi v1.8.0. The model catalog is `@earendil-works/pi-ai@1.8.0`:
  it adds Amazon Ergo 1.0, GLM-5.4 on more providers, Step 5, and Kimi K3.1
  Pro on NVIDIA, and removes models that their providers shut down, such as
  Claude Sonnet 4.5 on Anthropic and Gemini 2.5 on Vertex AI and OpenRouter.
  The default model of `opencode` is `kimi-k3.1-pro`, because
  `kimi-k2.7-code` is removed.
- MCP servers can use MCP 2026-07-28, the stateless revision (#10416). As
  in Pi, KISS still sends `initialize` first, at 2025-11-25, so existing
  servers see no change. A server that answers `initialize` with an error
  gets a new connection (a stdio server is started again) with
  `server/discover` of 2026-07-28. Set `"protocol": "2026-07-28"` on a server
  in `mcp.json` to skip `initialize`. `rmcp` is now 3.12.1, which sends
  2026-07-28 in `initialize` by default, so KISS sets 2025-11-25 itself.
  A tool call that asks for input (elicitation, sampling, or roots) fails
  with an error that says so. Pi answers `roots/list`; KISS does not. KISS
  does not follow tool list changes with `subscriptions/listen`, as it does
  not follow `list_changed` on earlier revisions. `kiss mcp login` takes a
  rejected `initialize` as no sign-in challenge, and starts the login without
  one, instead of stopping with the error.
- **Breaking (`kiss-agent-sdk`):** `SessionSource::Open` and the
  `switch_session` command save new sessions in the session folder from the
  options (or the current session) instead of the folder two levels above
  the opened file. `kiss-coding` adds `SessionManager::open_in` for this.
- An empty OpenRouter reply with `finish_reason: "stop"` is an error only
  when its native reason is `MALFORMED_RESPONSE`. Other empty stops stay
  stops, because OpenRouter does not publish which native reasons are clean.
- A saved session keeps only its active context in memory: entries before
  the latest compaction and on other branches are read from the session file
  when needed. A 13 MB tool-heavy session uses 23.5 MiB instead of 32.1 MiB.
  Costs: the first width or theme change after load renders restored cells
  about 10 percent slower (they are read from the file once), and `/tree`,
  `/cache-usage`, and exports read a 17 MB session in about 20 ms more.
- When another program changes or replaces the session file during a run,
  KISS scans it again and finds saved entries by id, as Codex does with a
  changed rollout. New lines go to the new file. Only an entry that is no
  longer in the file gives an error.
- Long transcripts use less memory and draw faster: rows that scrolled above
  the viewport are kept compressed and are not compared on each frame.
- **Breaking (`kiss-coding`, `kiss-agent-sdk`):** `SessionManager` no longer
  lends entries from memory. `entries()` is an iterator of
  `Result<Cow<SessionEntry>>`; `get_entry`, `branch_entries`, `children`, and
  `branch_messages_after` return `Result`, because history can come from the
  file. New: `entry_count`, `entry_at`, `entry_ids`, `has_entry`, `branch_ids`,
  `branch_info`, `entry_infos` (role and kind without reading the entry),
  `message`, and `release_history`. An opened session keeps its history until
  `release_history` or a change of context; call it after you show the
  history.

- Autoresearch jobs use the tool contract of pi-autoresearch v2.0.0. The job
  gets two tools. `init_experiment` records the primary metric. `run_experiment`
  runs `.auto/measure.sh` and the optional `.auto/checks.sh`, reads
  `METRIC name=value` lines, and decides keep, discard, crash, or
  checks_failed by a fixed rule. It commits a kept change, reverts every other
  change, appends the run to `.auto/log.jsonl`, and commits `.auto/` on every
  run. The model can no longer keep a regression, and the history survives
  restarts and compaction. Each run reports timing and, after three runs, a
  marginal confidence score against the noise floor.
- An autoresearch job starts only in a Git repository with no uncommitted
  changes outside `.auto/`, and only when no other job is active. No other job
  starts while it runs. It pauses after more than 20 consecutive discards or
  crashes and after 3 turns that log no experiment, and it completes when
  `maxIterations` in `.auto/config.json` is reached.
- When an autoresearch job compacts its conversation, the summary is built
  from `.auto/` (session state, kept milestones, playbook, ideas backlog, and
  the last 50 runs), with no model call, as in pi-autoresearch v2. After a turn
  that logged a run, the job also compacts when the context is 70% full;
  `compactAtPercent` in `.auto/config.json` changes or disables this.
- Dependencies are updated. This fixes advisories in `rustls`,
  `rustls-webpki`, `webpki-roots`, `h2`, `quinn-proto`, `tokio`, `url`,
  `pulldown-cmark`, and `rustix`. Bedrock no longer builds the legacy AWS
  TLS client (`rustls` 0.21, `hyper` 0.14, `h2` 0.3). KISS and MCP share one
  `reqwest` (0.13). `agent-client-protocol` is 5.6, `jsonschema` 0.64, `dirs`
  7, `similar` 3, `lz4_flex` 0.14, and `sha2` 0.11. KISS's own code uses
  `jiff` instead of `chrono`, and reads skill and prompt frontmatter with
  `serde-saphyr` instead of the deprecated `serde_yaml`. The lock file has
  473 crates instead of 512. `chrono` stays in it through `mermaid-text` and
  `oauth2` (used by `rmcp`), and `bincode` through `syntect`. The browser
  package keeps `wasm-bindgen` 0.2.127, because 0.2.130 adds about 2 KB to
  the gzip WASM and puts it over its 230,000-byte budget.
- Provider requests, MCP servers over HTTP, voice input, Bedrock, and
  Microsoft Entra ID sign-in trust the operating system's root certificates,
  or `SSL_CERT_FILE` and `SSL_CERT_DIR`. Only when the system has none, as in
  a container image without a CA bundle, do they use the bundled Mozilla
  roots. Before, the Azure crates added the bundled roots to the system roots
  for each KISS HTTP client, and voice input and Bedrock had no bundled roots.
  MCP servers used the system certificate check, which ignores
  `SSL_CERT_FILE` on macOS and Windows. A corporate TLS inspection root that
  the system trusts works as before. MCP servers over HTTP can now use
  HTTP/2, as provider requests do.
- Microsoft Entra ID sign-in for Azure OpenAI uses `azure_identity` 1.0 and
  tries the same sources as before, in the same order: workload identity
  (`AZURE_FEDERATED_TOKEN` or `AZURE_FEDERATED_TOKEN_FILE`), a client secret
  (`AZURE_CLIENT_SECRET`), a managed identity (the instance metadata service
  gets 1 second), and the Azure CLI. KISS keeps the token until 5 minutes before it expires, so it
  does not start `az` for each request. When all sources fail, the error
  names each failure.
- Text values in skill and prompt frontmatter lose trailing line breaks, so
  a `description: |` block no longer ends in a line break.

### Fixed

- The `/`, `$`, and `@` completion menus no longer corrupt the screen when a
  skill description has a line break, for example from a YAML `>` or `|`
  block. The menu row printed the line break, so later frames wrote rows in
  the wrong place: old menu rows stayed on screen, and the editor did not
  come back after a selection. Control characters in menu rows now show as
  spaces.
- On Windows, a session could not save again after a failed write when
  another program had also written to its file: the rewrite could not
  replace the file, because the scan that found the moved lines still held
  it open. The rewrite now closes that handle before it replaces the file.
- On Windows, Git Bash, MSYS2, and Cygwin Bash ran only part of a command
  that was longer than about 8 KB or had newline-separated words without
  spaces, and exited 0. These shells now get the command in the
  `KISS_BASH_COMMAND` environment variable instead of after `-c`. WSL
  launchers keep the argument.
- KISS retries Amazon Bedrock throttling (`ThrottlingException`, including
  "Too many tokens"), Gemini's `MALFORMED_RESPONSE` stop on the native Google
  APIs, and `upstream SSE stream failed` gateway errors. Bedrock errors during
  a stream name the exception instead of only "service error".
- OpenCode Go's request size limit (`decoded body exceeds N bytes`) compacts
  the session instead of retrying. A context overflow that compaction did not
  fix is no longer retried, even when its message also names a gateway
  failure.
- OpenAI Codex WebSocket sessions no longer send the full history on every
  turn once the output limit shrinks as the context grows.
- Claude thinking signatures through OpenRouter or Bifrost are kept: a
  signature sent without text is no longer dropped, and entries with
  different indexes are no longer merged.
- In `/tree`, selecting the prompt at the current leaf moves to its parent
  and puts the prompt in the editor, as for any other prompt. Custom messages
  that take part in the context work the same way.
- A session opened with `kiss --session <path>` from outside the session
  folder, or from the resume picker, saves `/new`, `/fork`, and `/clone`
  sessions in the configured session folder instead of a folder derived from
  the file's path.
- Shift+Backspace in search boxes no longer types a control character in
  terminals that use xterm `modifyOtherKeys`; it deletes as Backspace does.

## 0.0.45 - 2026-11-27

### Added

- Terminals with the Program Resume Protocol (OSC 7577), such as Rex, can
  reopen the current session after they restart. When the terminal sets
  `OSC7577_TOKEN`, interactive mode reports a signed `kiss --session`
  command with the tool and instruction flags it started with, and clears
  it when you quit. KISS removes the token from the environment of every
  process it starts.

### Changed

- KISS tracks Pi v1.7.0. The model catalog is `@earendil-works/pi-ai@1.7.0`.
  The default model of `ant-ling` is `Ling-3.1-flash`, and the default of
  `cloudflare-workers-ai` and `cloudflare-ai-gateway` is `@cf/zai-org/glm-5.3`,
  because their earlier defaults are retired. GitHub Copilot Claude 5.x and
  GPT-6 models keep the prompt cache when the thinking level changes.
- `thinkingFormat: "ant-ling"` in `models.json` is an alias for `"deepseek"`.

### Fixed

- A session opened at startup with `kiss --session`, `kiss -c`, or the
  startup session picker now shows its earlier messages. Before, the screen
  stayed empty until you used `/resume`, for example when Herdr reopened a
  pane after a restart.
- GitHub Copilot models on Chat Completions keep their reasoning state
  between turns: KISS sends back Copilot's `reasoning_opaque` value.
- Amazon Bedrock Kimi K3.1 and GLM 5.3 use the selected thinking level, and
  Kimi K3 models no longer get earlier reasoning back, which could make later
  turns fail.
- `!!` commands no longer count toward the context estimate, so large output
  that the model never sees does not start compaction early.
- The follow-up key (Ctrl+Enter) with an open command menu applies the
  selected entry as Enter does, instead of queuing the half-typed text.

## 0.0.44 - 2026-11-25

### Changed

- KISS tracks Pi v1.6.1. The model catalog is `@earendil-works/pi-ai@1.6.1`:
  it adds GPT-6.2 Astra and GPT-6.2 Sol, Gemini 4 Hydrogen, Neon, and
  Carbon, GLM-5.4, and Qwen4 Max, and removes models that their providers
  shut down. GPT-6.2 Sol is the default model for `openai`, `azure`, and
  `openai-codex`, and `mistral-medium-latest` is the default for Mistral.
- OpenAI Responses and Codex requests send the system prompt as the first
  input item instead of `instructions`, so GPT-6.2 can reuse the prompt
  cache across turns. Replayed tool calls carry `status: "completed"`, so
  GPT-6.2 keeps earlier reasoning. Codex requests send the output limit, and
  a Codex WebSocket is replaced after 45 minutes instead of 55.
- Anthropic message threads are on for any provider whose base URL is on
  `api.anthropic.com`.
- The Qwen Token Plan providers read `QWEN_TOKEN_PLAN_TEAM_API_KEY`,
  `QWEN_TOKEN_PLAN_TEAM_CN_API_KEY`, `QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY`, or
  `QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY` first. The shared variables still
  work.
- The find tool accepts patterns that start with `./`, such as `./src/*.rs`.
- Chat Completions models of the `openai` provider use the developer role
  for the system prompt also when their base URL is not `api.openai.com`.
  Other providers keep the system role.

### Fixed

- The bash tool no longer returns `(no output)` when the output ends with a
  line over 50 KB and then an empty line. It shows the end of that line.
- When the full output of a bash command or a `!` command cannot be saved
  (a full disk or an unwritable temporary directory), KISS keeps the
  truncated output and says why the full output was not saved. Before, the
  command failed.
- More temporary provider failures are retried: Cloudflare HTTP 525,
  Anthropic `api_error` events, bare socket error codes such as
  `ECONNRESET`, the Codex WebSocket connection limit, "rate increased too
  quickly", and gateway and OpenRouter wording for empty or cut-off
  responses. An empty OpenRouter `stop` whose `native_finish_reason` names
  an upstream failure is now an error that KISS retries.
- An error code such as `plugin_request_too_large` no longer starts
  compact-and-retry as if the context overflowed.
- A prompt that Google blocks now reports the block reason and safety
  ratings instead of a cut-off stream, and a `CONTINUATION` finish is a
  length stop.
- Chat Completions usage reads reasoning tokens that a server reports at the
  top level of `usage`.

## 0.0.43 - 2026-11-23

### Fixed

- Dollar amounts in replies now show as text. KISS read a line such as
  `a **$10 cap**, but only **$1**` as LaTeX math, so the dollar signs and the
  spaces between them went missing and the `**` stayed visible. As in Pandoc,
  a closing `$` before a digit no longer ends inline math.

## 0.0.42 - 2026-11-22

### Changed

- The first prompt of a session gets its answer 100 to 250 ms sooner on
  macOS. KISS read the operating system's trusted root certificates once for
  each HTTP client, up to three times before the first request. It now reads
  them once, and starts when you begin to type a prompt.
- KISS uses less memory. A new idle session uses about 9 MiB instead of
  11 MiB. A session after one prompt with two file reads uses about 22 MiB
  instead of 30 MiB. A transcript of 5,000 entries (10 MB of text) uses about
  74 MiB instead of 123 MiB after two quiet seconds. The terminal renderer no longer
  keeps a second copy of every transcript row, a tool call with valid
  arguments no longer loads the full JSON Schema validator, and an idle
  session returns freed memory to the operating system.
- KISS starts faster and uses less CPU while a model streams. The time from
  launch to a ready prompt fell from about 21 ms to about 11 ms with thirty
  `enabledModels` patterns, because the model catalog parses in one pass and
  each pattern is prepared once. The footer no longer reads `accounts.json`
  for every frame.

## 0.0.41 - 2026-11-18

### Fixed

- Cursor models no longer refuse to edit files with "the workspace is now
  `none`" or "I cannot edit a file until a workspace is set". KISS did not
  tell Cursor the workspace path in its context reply, so Cursor told the
  model on every prompt that the workspace folders had changed to none.

## 0.0.40 - 2026-11-14

### Added

- `/advisor` picks a second model, from any provider you are logged in to,
  that the agent can consult through a new `advisor` tool when it needs
  stronger judgment. The tool takes no arguments: it sends the system prompt
  and a text transcript of the session to the advisor and returns its
  guidance. The choice is saved as `advisorModel` in the user settings
  (`provider/model`, with an optional `:thinking` suffix; default `high`).
  Project settings cannot set it. The advice starts with `PLAN`,
  `CORRECTION`, or `STOP` and is kept short (at most about 700 words; the
  request caps output at the thinking budget plus 2,048 tokens). The agent
  can call the advisor 3 times per user prompt; `advisorMaxUses` changes the
  limit.
- A Claude Code-compatible custom status line. Set `statusLine` in
  `settings.json` to `{"type": "command", "command": "~/.claude/statusline.sh"}`
  and the footer shows the command's output. The command receives the same
  JSON payload on stdin as in Claude Code (`cwd`, `session_id`, `model`,
  `workspace`, `cost`, `context_window`, …), so existing status line scripts
  work unmodified. Optional `padding`, `debounceMs` (default 300), and
  `timeoutMs` (default 5000) tune rendering and refresh.

### Fixed

- `Option+Left` and `Option+Right` now move the cursor one word in the editor
  on macOS. Terminal.app, iTerm2's Natural Text Editing preset, and Ghostty
  send these keys as `Esc b` and `Esc f`, which KISS used to ignore. Terminals
  that send `Esc Esc [D` no longer insert `[D` as text.
- In terminals that use the kitty keyboard protocol, such as kitty, Ghostty,
  and WezTerm, `Option+Backspace` and `Ctrl+Backspace` now delete the word
  before the cursor, and `Command+Left` and `Command+Right` move to the start
  and end of the line. They used to do nothing or move one character.
- `Command+Backspace` and `Ctrl+U` now delete to the start of the visual row,
  as in Claude Code, instead of erasing a whole wrapped prompt. Repeated
  presses keep deleting row by row and join lines, as in Claude Code and
  Codex. Kitty-protocol terminals send `Command+Backspace` as `CSI 127;9u`,
  which used to delete one character.
- `Esc` now stops a `!command` that ignores SIGTERM, or whose child keeps
  running. KISS kills the whole process group and stops waiting for output.
- A Mermaid diagram in a reply no longer ends KISS. Class diagrams with
  non-ASCII names and flowchart labels such as `A[/]` used to crash the
  renderer. KISS now uses `mermaid-text` 0.58.0.
- A Mermaid diagram that does not fit the terminal keeps its source and says
  how many columns it needs. A diagram with a syntax error says how to fix it
  or how to turn Mermaid rendering off.
- Requests no longer ask for more output than the context window has room
  for. KISS leaves 15% of the input, and at least 4,096 tokens, unused, so
  OpenRouter no longer rejects models whose output limit is close to the
  window, as in Pi v1.5.1.
- The grep tool ignores a leading `./` in `glob`. The grep, find, and ls tools
  report a limit only when more results exist, and a limit below 1 means 1.
- The edit tool keeps the line endings of untouched lines in files with mixed
  CRLF and LF, or lone CR, line endings.
- A bash command that timed out only because a background process kept
  writing now reports the shell's exit code, and the timeout still stops
  the background process.
- Prompt template arguments keep apostrophes inside words (`doesn't`), keep
  a quote with no closing match as text, and accept `\"` inside `"..."`.
- A stream reported as "cut short after the reply had begun" is retried.
- OpenAI Responses requests with the `openai` session affinity format send the
  documented `session-id` header.
- Anthropic subscription requests report Claude Code 2.1.322.

### Added

- `Alt+D`, `Alt+Delete`, and `Ctrl+Delete` delete the word after the cursor,
  as in pi, Claude Code, Codex, and opencode.
- Anthropic message threads: with an API key on `api.anthropic.com`, each
  request sends only the new messages and continues from the previous reply.
  KISS sends the full request when earlier context changed, for example after
  compaction, and when the server rejects the thread. Set
  `compat.supportsMessageThreads` in `models.json` to turn threads on for a
  gateway that forwards the `thread` field, or off. Cache warming does not
  use threads.
- When `--session` or `/resume` opens a session whose folder no longer exists,
  KISS asks to continue in the current folder (it asks again next time), fork
  the session into the current folder as a new session, or cancel. Print and
  JSON modes stop with an error that names `--fork`.
- `kiss auth login <provider>` and `kiss auth logout <provider>`, as in Pi.
- The `qwen-token-plan-individual-cn` provider, with
  `QWEN_TOKEN_PLAN_CN_API_KEY`.
- `models.json` compat keys `promptCacheKeyMode` (`auto`, `enabled`,
  `disabled`), `requiresNonNullAssistantContent`, and
  `requiresToolsWithToolHistory`.

### Changed

- Updated the Pi baseline and model catalog to v1.5.2. Added Claude Fable 5.2
  and Kimi K3.1 on Amazon Bedrock. Claude Sonnet 5 requests omit
  temperature. Azure GPT-6 and GPT-6.1 models have a 1,050,000-token window
  and long-context prices.
- Each provider's default model is now Pi's default, for example
  `claude-opus-5-5` for `anthropic` and `gemini-4-argon` for `google`. Many
  providers used their first catalog model.
- `cacheWarming` now defaults to `idle`: KISS also keeps a prompt cache warm
  for up to 30 minutes between runs when a refresh is expected to pay for
  itself. Set `"cacheWarming": "streaming"` for the previous behavior.
- `/login` and `/logout` list Radius and OpenRouter first, marked with `✦`.
- Building KISS from source now needs Rust 1.100 or newer. Every workspace
  crate declares `rust-version = "1.100"`, so an older toolchain gets a clear
  version error instead of unstable-API errors.
- `kiss-tui` no longer depends on `tokio`, and `kiss-workflow` no longer
  depends on `serde` or, outside its doctest, `anyhow`. Cargo 1.100 reported
  them as unused.
- Markdown tables appear as boxed grids with bold centered headers and a rule
  between rows. Body cells follow the `:---`, `:---:`, and `---:` alignment
  markers. Long cells wrap in their column without losing text. When the
  terminal is too narrow, or a row would wrap past four lines, each row
  appears as `Header: value` lines.
- Top-down Mermaid flowcharts are about one third shorter, because the empty
  space between layers is smaller.

## 0.0.39 - 2026-11-09

### Fixed

- Typing an `@file` mention no longer makes the screen flicker or jump. A
  shorter frame now clears only its stale bottom rows. It no longer clears
  the screen and scrollback and draws the whole transcript again.
- The file menu keeps its results while a new search runs, and it keeps one
  height while it is open. When no file matches, it shows "No matching files"
  and Enter still submits the prompt.

### Changed

- `/resume` opens a framed session browser. Type to search titles and
  folders. Matches are highlighted, and each session shows its source, entry
  count, and age. Press `Tab` (or `Ctrl+G`) to switch between this project and
  all projects. Press `Ctrl+R` to rename a KISS session in place. `Esc` clears
  the search first, then closes the browser.

## 0.0.38 - 2026-11-08

### Fixed

- Session replacement is refused while a prompt or compaction is active.
  Shell output from an old session no longer enters its replacement.
- SDK shell commands keep separate cancellation handles. Dropping a prompt
  cancels its provider work, and dropped child turns leave no timeout task.
- Late results from abandoned terminal commands no longer finish a newer
  command. Workflow approval waits now stop on cancellation.
- Interrupted account adds preserve both credentials. Pending account writes
  are recovered before another update, and overlapping account adds are refused.
- Device login stops on cancellation or code expiry while a token request
  or response body is pending.
- Dropped provider requests discard their cached WebSocket, so a later request
  cannot receive the abandoned response.
- SDK event streams stay ended after close. RPC transport tasks stop when
  their owner or writer ends. Browser clients close sockets and reject pending
  requests when freed or disconnected.
- Chrome WebMCP setup cannot reconnect after cancellation. Page attachments
  belong to their connection, and requests fail at once after disconnect.
- MCP connections receive idle cleanup even after an initial request fails.
  Cancelled file scans release callers that are waiting for an index.
- Paused jobs no longer miss a concurrent resume notification.
- Large shell output stays bounded, preserves complete UTF-8 characters,
  and reports errors when its full output cannot be saved.
- Workflow numbers outside the signed 64-bit range no longer overflow during
  JSON conversion or display.

### Changed

- Rust `AgentSession::replace_manager` returns `Result<()>`. The session module
  now owns admission and replacement. `AgentSession::new_session` starts a
  sibling session and preserves the current storage mode.

## 0.0.37 - 2026-11-07

### Fixed

- Cursor keeps connection and per-tool heartbeats running while tools or
  approvals are pending, and closes completed exec streams.
- Herdr reporting uses its socket directly on Linux/WSL and macOS, avoiding
  a short-lived CLI process on each update. Socket reporting no longer
  requires `HERDR_BIN_PATH`.
- Esc and Ctrl+C now stop a retry wait and automatic compaction.
- A message typed after the agent last read its queue now runs when the run
  ends. Before, it waited for the next prompt and the terminal reported work.
- Parallel tool output stays in the cell of its own call, and a notice during a
  stream no longer freezes the answer on screen.
- The Space key works after a voice transcription is cancelled.
- A saved workflow report on an idle session joins the conversation at once. It
  no longer costs an extra model turn after the next answer.
- `/compact` works after an aborted prompt. During an active prompt it reports
  that the prompt must end first.
- At most one background command runs at a time, and a second command reports
  which command blocks it. Esc on a command that is stopping releases the wait.
- A workflow approval stays visible over `/jobs` and other pickers.
- `/login` during an account add no longer replaces the credential of the active
  account, and closing the login picker abandons the account add.
- A new session no longer shows the status of the previous session.
- A subagent follow-up after an interrupt waits for the old turn to stop.
- A panicked tool call now gets a real tool result under its own call ID.
- SDK `close` now ends event streams and refuses new work. SDK `wait_idle` no
  longer returns before a detached prompt starts.

## 0.0.36 - 2026-11-02

### Added

- Opt-in desktop notifications when an interactive prompt finishes or needs
  input. Enable them in user settings; KISS suppresses notices while the
  terminal is focused and uses one terminal or native OS delivery route.
- Selectable decision models for tool-interaction compaction and dynamic
  reasoning: Liquid d1-ultra and d1.1, TypeSafe Jev, and Cloudflare Clef
  Flash and Clef. Both features are off by default.
- Rex sessions receive agent session context and shared terminal guidance.
- Benchmarks for visible startup, p99 latency, and long-session memory growth.

- Report interactive state with the Program Status Protocol (OSC 7501).
  Supporting terminals show when KISS is idle, working, done, blocked on a
  decision or login, or stopped by an error. KISS clears its status on exit.
- Publish a Homebrew formula on each stable release. Install KISS with
  `brew install racetozero/tap/kiss`. On Linux, the formula installs the
  static musl build, so KISS does not require glibc. For a Homebrew
  install, `kiss update` stops and tells you to run
  `brew upgrade racetozero/tap/kiss`.
- `--tools` and `--exclude-tools` accept `*` patterns. A `--tools` list of
  only `+name` and `-name` entries changes the default tools. `--no-mcp`
  turns off MCP servers for one run.
- `samplingParamsByThinkingLevel` in `models.json` sets sampling values for
  each thinking level on OpenAI-compatible APIs.
- The `sessionShareDestination` setting selects `auto`, `gist`, or `radius`
  for `/share`.
- Prompt template arguments accept single and double quotes. An empty quoted
  argument keeps its position.
- Anthropic workload identity federation. With `ANTHROPIC_FEDERATION_RULE_ID`,
  `ANTHROPIC_ORGANIZATION_ID`, and `ANTHROPIC_IDENTITY_TOKEN_FILE` set, KISS
  exchanges the workload's OIDC token for a short-lived Anthropic token.
- MCP servers accept a `description`, which the `mcp` tool lists and tool
  search matches. Set it with `kiss mcp add --description`.
- MCP `"auth": { "provider": "<provider>" }` sends a KISS provider login token
  to an HTTP server. User configuration only.
- MCP `oauth.authServerMetadataUrl` replaces authorization server discovery.
  `oauth.clientRegistration: "cimd"` with `oauth.clientMetadataUrl` uses a
  Client ID Metadata Document instead of dynamic client registration.
  `kiss mcp add` has matching flags, and `--oauth-client-name` sets
  `oauth.clientName`.
- MCP `oauth.clientRegistration` accepts `auto`, the new default, and `dcr`.
  `auto` uses `oauth.clientMetadataUrl` when the server supports it, and
  dynamic registration otherwise. Set the mode with
  `kiss mcp add --oauth-client-registration`.
- `kiss update` can run another updater. Set `KISS_SELF_UPDATE_COMMAND`, or
  the `selfUpdateCommand` argv list in your user settings. KISS fills
  `{packageName}`, `{version}`, and `{installSpec}` from the new release.
- `/export` and `/share` HTML pages include the system prompt and tools.

### Changed

- Reduce long-session memory use and copying with borrowed messages, shared
  transcript rows, cached session listings, and reused TUI row layouts.
- Wait for terminal events and combine input bursts instead of polling;
  bound frame buffers and bash progress output, and stream spill files.
- Send cmux notices only through the opt-in desktop notification system.

- Updated the Pi baseline and model catalog to v1.5.0. Added GPT-6.1 Terra
  and Kimi K3.1 Pro. OpenCode uses its protocol-specific endpoints, and the
  OpenRouter `~anthropic/*-latest` models use Anthropic Messages. The default
  OpenAI model is `gpt-6.1-sol`.
- Tool arguments are converted to the tool's schema before validation, for
  built-in and MCP tools. For example, `"42"` becomes a number and a single
  value becomes a one-item list.
- The default system prompt uses a shorter introduction.
- Updated the Pi baseline and model catalog to v1.4.0. Added Claude Haiku 5.5,
  MiniMax M3.1 Flash, and Azure Foundry Chat Completions models. Kimi For
  Coding uses OpenAI Chat Completions. Codex GPT-6.1 Sol has a 500K context
  window. GitHub Copilot, NVIDIA, and Xiaomi have new default models.
- Renamed the `azure-openai-responses` provider to `azure`, as Pi does. The
  old name still works in commands, model names, settings, `models.json`,
  `mcp.json`, and saved logins. The `AZURE_OPENAI_*` variables do not change.
- `--provider` requires `--model`.
- `--tools` keeps the MCP tool unless an entry names `mcp`.
- A model switch drops thinking from the earlier model instead of sending it
  to the new model.
- Compaction and branch summaries omit thinking blocks.
- When several providers offer the same model ID, `--model` prefers a
  provider that has credentials.

### Fixed

- Give every interrupted tool call a result so later provider requests do
  not contain unmatched tool calls.
- Keep tool argument coercion within the core WASM build's size budget.

- Retry more temporary provider errors: `server_busy`, model capacity,
  temporary service outages, gateway upstream failures, interrupted HTTP/2
  streams, and Mistral `finish_reason: "error"`. ChatGPT Business workspace
  usage limits are not retried.
- Tool calls with malformed final arguments no longer run with part of their
  arguments. The model receives the error and the arguments it sent. Invalid
  `\u` escapes, such as `\usepackage`, are kept as text.
- Print mode exits with status 1 and a warning when the response stops at the
  output token limit.
- Anthropic requests no longer fail when an error tool result contains
  images. The images follow the tool results.
- Whitespace-only tool output no longer causes HTTP 400 errors on OpenAI and
  Google APIs.
- Gemini 4 models use thinking levels instead of thinking budgets.
- OpenAI models on Amazon Bedrock use the selected reasoning effort.
- Model `headers` replace the Codex `originator` and `User-Agent` headers.
- A UTF-8 byte order mark in `mcp.json` no longer stops it from loading.
- A symlinked `AGENTS.md` loads once.
- Slash command completion works when the input starts with whitespace.
- Zhipu and Z.ai usage limit errors (code 1308) are not retried.
- Anthropic requests with per-message effort no longer fail for
  organizations that cap effort below `high`.
- Gemini tool schemas send `const` values as `enum`, and properties named
  `default` are no longer removed.
- OpenRouter usage shows the billed cost when OpenRouter reports it.
- Sign-in flows accept only `http` and `https` URLs from servers, and KISS
  opens only web URLs in the browser. MCP login rejects OAuth endpoints that
  are not web URLs.
- A saved "Do not trust" decision applies to projects that have no
  project-local resources.
- Aborting a bash command on macOS no longer can start the next command of a
  list such as `a; b`.
- Starting KISS from a deleted directory explains how to fix it.
- F1 to F35 work with the Kitty keyboard protocol, and other Kitty
  function keys no longer insert invisible characters.
- `--model provider/id` works for provider IDs that contain `/`.
- `/model` and file search rank a real match above letters spread over an
  earlier part, for example `opus` over `openrouter/...`.
- MCP tool search matches non-ASCII case and ranks `server tool` queries
  first.
- Bare URLs stop at CJK punctuation.
- pi-messages streams with invalid content indices end with an error.

## 0.0.35 - 2026-10-06

### Changed

- Use mimalloc for memory allocation in the CLI, Python module, and Node
  module to improve performance.

## 0.0.34 - 2026-10-05

### Added

- Add native Herdr and cmux support for interactive sessions, including
  work status, decision notifications, and saved session resume commands.

### Fixed

- Answer Cursor web search and fetch permission requests instead of ending
  the turn. Return a refusal for native questions, mode changes, and plan
  requests that KISS cannot perform so the model can continue with KISS tools.

## 0.0.33 - 2026-10-05

### Fixed

- Select Git Bash, PowerShell 7, Windows PowerShell, or `cmd.exe` automatically
  on Windows when `shellPath` is not set. Tell the model which shell and
  command syntax to use, including Cursor-native Shell calls.

## 0.0.32 - 2026-10-05

### Fixed

- Run Cursor-native Shell requests through KISS's enabled `bash` tool and
  return Cursor's expected shell results, including streamed completion.
  Preserve working directories and convert shell timeouts to seconds.
- Preserve integer tool arguments from Cursor so agent wait timeouts work.
- Load `SKILL.md` from the directory passed to `--skill`.

## 0.0.31 - 2026-10-05

### Added

- Add multiple accounts per provider with `/accounts` or
  `kiss login PROVIDER --add-account`. When the active account is rate
  limited or out of quota, KISS resends the request with the next ready
  account before any output appears. This works for OpenAI Codex (HTTP and
  WebSocket), Anthropic, Cursor, Google, Meta, xAI, and every other provider
  with a login. The footer shows the active account when a provider has two
  or more accounts.
- Manage accounts interactively: `/accounts` opens provider, account, and
  action pickers to add, use, or remove accounts.
- Add `--no-auth` to `kiss provider add` and `/provider add` for proxies,
  such as CodexLB, that handle authentication themselves.
- Keep `retry-after` and Claude subscription reset headers, and the status
  and type of Responses WebSocket error frames, in provider error messages.

## 0.0.30 - 2026-10-03

### Fixed

- Accept keyboard repeat events so held arrow keys move through TUI menus
  and model pickers in terminals that use the Kitty keyboard protocol.

## 0.0.29 - 2026-10-03

### Added

- Test Cursor through TLS interception proxies with automatic and forced H2,
  forced H1 with and without ALPN, and forced H2 rejection without ALPN
  before sending input.

### Fixed

- Refresh Cursor's account model list when the TUI opens the model picker or
  selects a Cursor model, including after login in the same session. Use the
  discovered model entry for selection instead of the startup fallback list,
  and show discovery errors in the TUI. Reuse a successful discovery for the
  active session; clear the cache on Cursor login or logout.
- Replace the Cursor fallback roster after account model discovery so stale
  built-in names cannot override the account's actual model IDs. Preserve
  Cursor's declared `auto` alias.
- Resolve `cursor/auto` through Cursor's account-default model API before
  sending input, and send both model selection fields required by Cursor.
- Answer Cursor's request-context handshake with KISS tools and system
  instructions instead of rejecting it as an unsupported native tool.
- Stop retrying permanent model and protocol errors merely because the
  message contains `request failed`. Respect Cursor's `isRetryable: false`.

## 0.0.28 - 2026-10-02

### Fixed

- Select Cursor's HTTP/2 `Run` or HTTP/1 `RunSSE` and `BidiAppend` transport
  through normal ALPN negotiation before sending input. Add
  `KISS_CURSOR_TRANSPORT=auto|http1|http2` for an explicit transport choice.
  Do not retry submitted prompts or tool results. Remove the custom TLS ALPN
  configuration and direct certificate loader.

## 0.0.27 - 2026-10-02

### Added

- Test all built-in providers through a TLS proxy that accepts only
  HTTP/1.1 in ALPN. Check that Cursor still sends HTTP/2.

### Fixed

- Accept TLS proxies that select HTTP/1.1 through ALPN while keeping Cursor
  model runs on HTTP/2. Proxies could close the connection when KISS offered
  only HTTP/2 during TLS setup.

## 0.0.26 - 2026-10-02

### Added

- Test all 44 built-in providers with direct TLS, a TLS interception
  proxy without ALPN, proxy bypass, and an untrusted proxy certificate.
  Check actual Responses WebSocket upgrades as well as HTTP requests.

### Fixed

- Use HTTP/2 for Cursor runs when corporate TLS proxies omit ALPN. Keep model
  discovery on `api2.cursor.sh` with HTTP/1.1 support.
- Use proxy settings and trusted root certificates for OpenAI, Codex, and
  Azure Responses WebSocket connections.
- Use the configured base URL for Google Vertex requests.

## 0.0.25 - 2026-10-02

### Fixed

- Send a current Cursor CLI version for model requests and model lists. The
  old version could cause Cursor to reject model requests after a successful
  sign-in.
- Use native absolute paths in ACP test inputs so the tests can run on Windows.

## 0.0.24 - 2026-10-01

### Added

- Sign in to Cursor from the CLI. Use `kiss login cursor --no-browser` on a
  server or SSH session, then open the printed URL on another computer.
- Let the model edit its conversation context with
  `--experimental-context-file`. Valid edits are saved in session checkpoints.
  The default is off.

### Fixed

- Keep complete Windows sign-in URLs. Do not treat URL query fields such as
  `uuid` as shell commands.
- Find Git Bash on Windows and use the correct arguments for Bash, PowerShell,
  and `cmd.exe` in agent tools, the SDK, and the TUI.
- Start Windows MCP servers that use `.cmd` launchers. Resolve their commands
  against the configured path and working directory.
- Expand native home paths, enable Windows terminal input, and restore the
  original console modes after normal exit or a panic.
- Use the Windows Google credential directory and `gcloud.cmd` for Google
  Application Default Credentials.

### Changed

- Use the shared provider login methods in the CLI. Replace manual UTF-8
  boundary checks and the Python mean calculation with standard functions.
- Run nextest on Windows, Linux, and macOS. Run documentation tests separately
  and add a Windows panic-cleanup regression check.

## 0.0.23 - 2026-09-30

### Added

- Sign in with a ChatGPT subscription through `kiss login openai`. KISS saves
  the login and refreshes it when needed. Legacy Codex login remains available.
- Choose session tools with `defaultTools`. Replace the defaults or adjust
  them with `+name` and `-name` entries in user and trusted project settings.
- RPC prompt responses now report whether input started a turn or entered a
  queue. Steering and follow-up responses report queued input.

### Changed

- Updated the Pi baseline and model catalog to v0.99.1. Added GPT-6.1 Sol and
  Claude Sonnet 5.5, selected GPT-6.1 Sol as the Codex default, and updated
  Fireworks, Together, and OpenCode Go to Kimi K3.
- Made Jev compaction and dynamic reasoning generally available. Both remain
  opt-in through `/settings` and require TypeSafe credentials.
- Updated the README with clearer login, tool selection, and setup guidance.

### Fixed

- Reject incomplete Responses tool streams before tools run. Keep MCP error
  content and details, and preserve reasoning separately from answer text.
- Apply model sampling defaults and request overrides. Calculate OpenAI costs
  from the reported service tier.
- Stop browser login after an authorization denial. Show the ChatGPT usage
  page for subscription limits and retry temporary subscription errors.
- Accept null optional read limits, opening wrappers in file completion, and
  short `#rgb` theme colors.

## 0.0.22 - 2026-09-28

### Fixed

- Wrap long Markdown table cells across lines instead of truncating them with an ellipsis.

## 0.0.20 - 2026-09-26

### Added

- Prebuilt Python wheels for CPython 3.11–3.15, including free-threaded
  3.14t and 3.15t, on the existing Linux, macOS, and Windows targets.

### Fixed

- Publish the Rust and Node SDKs as `kiss-agent-sdk` to match PyPI. Rename the
  internal AI crate to `kiss-agent-ai` to avoid a crates.io name owned by
  another publisher, and the browser package to `kiss-agent-sdk-wasm`.
- Build npm packages with Bun and publish them with npm trusted publishing;
  announce the GitHub Release only after all registries accept the packages.
- Avoid a macOS linker incompatibility with newer SDKs.

Retagging does not replace the previously uploaded PyPI 0.0.20 wheels or
remove the already published PyPI and crates.io 0.0.21 packages.

## 0.0.19 - 2026-09-26

### Added

- Published the Rust SDK to crates.io, the native Node SDK to npm using Bun,
  and Python SDK wheels to PyPI using trusted publishing on release tags.
- Added local voice dictation and streaming Deepgram dictation with ElevenLabs
  playback in the interactive editor.
- Improved fresh-install and first-launch experience.

### Fixed

- Identified MCP servers and tools in TUI call titles.

## 0.0.18 - 2026-09-23

### Added

- Added Meta Model API keys and Muse subscription device login.
- Updated the Pi model catalog with Claude Opus 5.5, GPT-6 Sol and Luna, Grok
  4.7, and Meta Muse models.

### Changed

- Moved Jev reasoning selection to a checkpoint before each model generation,
  including the first response. Kept leased choices for later generations.
- Updated Pi compatibility to v0.87.1, including Grok 4.7 and Muse Spark 1.3
  provider defaults, Claude Code 2.1.280 request compatibility, and
  continuation-oriented split-turn compaction summaries.

### Fixed

- Kept the ACP `Cancelled` stop reason when a task is cancelled during Jev
  preparation.
- Rejected stale Jev choices after a model or effort change, and showed the
  saved-effort fallback when Jev could not select an effort.
- Omitted empty text parts from image-only OpenAI-compatible messages, rejected
  invalid prompt frontmatter with a warning, and skipped late cache refreshes
  that would miss the existing prompt cache.

## 0.0.17 - 2026-09-22

### Changed

- Expanded TypeSafe Jev reasoning-effort selection to every
  reasoning model and provider, using each model's supported effort levels and
  existing provider-native mappings.

## 0.0.16 - 2026-09-22

### Added

- Added TypeSafe Jev reasoning-effort selection for GPT-6 Astra,
  with bounded runtime context, reusable generation leases, early reassessment
  after tool failures or new user input, and safe fixed-effort fallback.
- Added colored conversation-pane notices when Jev changes reasoning effort,
  using the same effort colors as the TUI input border.

### Fixed

- Hid unsupported native terminal progress signals in Ghostty.

## 0.0.15 - 2026-09-20

### Added

- Added short, automatically generated session descriptions to terminal tabs
  while preserving explicit session names.

### Changed

- Polished project wording across user messages, documentation, and release
  configuration.

## 0.0.14 - 2026-09-20

### Added

- Added Databricks Unity Gateway, Azure Databricks, and Snowflake Cortex
  providers with bearer-token login, account URLs, and complete model catalogs.
- Added KISS-branded idle and working terminal-tab titles, plus native terminal
  progress signals for supported terminal emulators.
- Updated Pi compatibility to v0.86.0 with the current provider catalog,
  offline Radius models, prompt-cache lifetime data and cost-aware warming,
  per-model compaction budgets, and a `/bug` shortcut to the GitHub issue form.

### Fixed

- Added provider session-affinity headers, unsigned-thinking replay controls,
  Gemini discrete thinking levels, Mistral reasoning effort, one-hour cache
  pricing for Anthropic and Bedrock, Cloudflare 520 retries, Azure peak-load
  retries, capped and cancellable retry waits, and safe compaction after large
  tool results.

## 0.0.13 - 2026-09-19

### Added

- Added historical cache-usage reports to `kiss cache-usage` and
  `/cache-usage`, with session and provider filters, fixed-scale charts,
  current TUI cache rates, and cached-token data in the Python, Node, and
  WebAssembly SDKs.

### Fixed

- Made the doctor WebSocket probe use a valid 16-byte handshake key so strict
  servers do not reject a valid endpoint.

## 0.0.12 - 2026-09-18

### Added

- Added TypeSafe Jev compaction, with TypeSafe API-key login,
  credential-gated opt-in settings, verbatim tool-history filtering, and safe
  fallback to summary compaction.

## 0.0.11 - 2026-09-16

### Added

- Added native stable ACP v1 support over standard input and output, including
  persistent sessions, model and thinking controls, cancellation, streamed
  tool updates and diffs, and session-local stdio or HTTP MCP servers.
- Added WebMCP support for discovering and calling tools exposed by open
  Chromium pages, with origin controls, bounded results, and cancellation.

## 0.0.10 - 2026-09-13

### Added

- Added `/update` to update the installed KISS binary from the interactive
  terminal.
- Added session-local `/fast` toggle support for provider low-latency tiers.
  Supported paths include Anthropic, OpenAI, OpenAI Codex, OpenRouter, xAI,
  Amazon Bedrock, and Google Vertex AI.
- Added a native Cursor provider with direct HTTP/2 transport, browser login,
  live model discovery, image input, and KISS tool execution.
- Documented the 41 built-in providers in the README.

### Changed

- Updated Anthropic OAuth compatibility to Claude Code protocol 2.1.258 and
  the current Pi Black request format.

## 0.0.9 - 2026-09-12

### Fixed

- Limited `/model`, scoped model selection, model cycling, and `--list-models`
  to providers with saved credentials, detected API keys, or manual entries in
  `models.json`.
- Added guidance in the `/model` selector explaining that `/login` connects
  additional providers.

## 0.0.8 - 2026-09-12

### Added

- Added `kiss doctor` and `kiss doctor --summary` with local health checks and
  reachability tables for every provider SSE, WebSocket, AWS event-stream, and
  login destination.
- Added Azure OpenAI authentication with API keys, bearer tokens, and the
  Microsoft Entra default credential chain.
- Added Responses WebSocket and cached WebSocket transport for the standard
  OpenAI and Azure OpenAI providers.

### Changed

- Made cross-agent session discovery and import faster and reduced repeated
  session-file parsing.

### Fixed

- Made the Linux installer use the musl release when the system glibc is not
  available or is too old.

## 0.0.7 - 2026-09-07

### Added

- Added native Windows ARM64 release artifacts.

### Changed

- Made loop and autoresearch jobs run until completion or an explicit stop when
  no iteration limit is given.
- Added optional compound intervals such as `15m` and `2d4h` to `/loop`.
- Reorganized the README around product value, first use, core workflows,
  integrations, and measured performance.

## 0.0.6 - 2026-09-07

### Added

- Added CLI and TUI commands to add, list, and remove OpenAI-compatible Chat
  Completions, Responses, and Codex API providers, including CodexLB.
- Added bounded `/loop` and `/autoresearch` jobs. Each job branches into a new
  session, and `/jobs` shows live progress and controls for multiple jobs.
- Added bold Markdown text, cyan underlined terminal hyperlinks, automatic
  links for bare HTTP and HTTPS URLs, and fenced-code syntax highlighting.

### Changed

- Added repeatable interactive startup and idle-memory measurements to the
  benchmark suite.
- Made Catppuccin Mocha the default dark terminal theme.
- Made `Ctrl+R` expand and collapse long tool results, as the TUI hint states.

## 0.0.5 - 2026-09-05

### Added

- Updated Pi compatibility to v0.85.1, including GPT-6 Astra, the refreshed
  model catalog, tiered model prices, persistent Claude effort, and restorable
  in-memory sessions.
- Added custom-provider request controls for vLLM priority and Responses output
  token limits.
- Added project and global resume support for KISS, Pi, Claude Code, and OpenAI
  Codex sessions.

### Changed

- Shared the model registry across agents, indexed model updates, reduced
  transcript copies, made session writes atomic, cleaned up idle mutation locks,
  and made transient-error detection stricter.
- Hid header-only sessions and delayed session-file creation until the first
  entry.

### Fixed

- Wrap long TUI rows instead of hiding their remaining text behind an ellipsis.
- Flush terminal OpenAI Codex SSE events even when EOF has no blank separator.
- Keep skills available when Bash is the only enabled file-reading tool.
- Make the model/thinking picker default-save shortcut configurable.
- Open the skill search menu for inline `$` mentions and invoke the selected
  skill without replacing preceding prompt text.
- Made the resume picker compact and kept terminal rendering stable after a
  resumed OpenAI Codex session.

## 0.0.4 - 2026-09-04

### Added

- Added the `kiss-sdk` Rust crate with a high-level session builder, typed
  dispatcher, bounded streaming events, model/session controls, direct shell
  execution, and a hermetic mock provider.
- Added Python 3.11+ PyO3 bindings with async APIs, `StrEnum` options, and typed
  protocol dictionaries.
- Added N-API TypeScript bindings for Node.js, Bun, and Deno.
- Added a WebAssembly browser client for RPC WebSocket sessions.
- Added language-neutral JSONL RPC mode over stdin/stdout and WebSocket with
  Pi-compatible command and event names.
- Added a full browser WebAssembly agent with portable provider support.

### Changed

- Added SDK documentation and release checks for each language binding.
- Added SDK, RPC, and browser WebAssembly performance benchmarks with mean
  results.
- Reduced repeated terminal redraws during rapid window resizing.

### Fixed

- Added a Deno-compatible ESM entry point for the TypeScript SDK.
- Restored keyboard shortcuts, including `Ctrl+W`, Kitty and keypad Enter,
  and `Shift+Tab`.
- Fixed terminal rendering after rapid window size changes.

## 0.0.3 - 2026-09-02

### Added

- Added dynamic workflows with deterministic orchestration scripts, parallel
  child agents, approval and progress views, saved slash commands, and run
  controls.

### Changed

- Added performance coverage for workflow parsing, execution, progress
  snapshots, terminal rendering, and request preparation.

### Fixed

- Made workflow activation consistent for startup, interactive, print, JSON,
  queued, and slash-command prompts.
- Added verified workflow outcomes that cannot be replaced by model text.
- Fixed stale pause state in the workflow progress view.
- Unified child-turn cancellation, result handling, and usage accounting for
  manual subagents and workflow agents.

## 0.0.2 - 2026-09-01

### Added

- Added opt-in Codex-style subagents with controls for parallel work.
- Added `kiss update` and a launch notice when a newer release is available.
- Added profile-guided release builds and repeatable performance benchmarks.

### Changed

- Updated Pi compatibility to v0.84.4, including model thinking levels and
  interactive commands.
- Reduced release binary and compressed download sizes.

### Fixed

- Fixed multiline paste and Shift+Enter newline input.
- Restored the blinking block cursor in the terminal interface.
- Made profile-guided release tests portable across workspace locations.
- Fixed the Windows profile-guided release build, which collected empty
  profiles because the program did not return from main.

## 0.0.1 - 2026-08-28

- Matched Pi's interactive command menu and keyboard behavior.
- Added browser and headless provider authentication.
- Added automatic import of credentials from other coding agents.
- Added cached WebSocket transport for OpenAI-compatible response APIs.
- Added cargo-dist release archives, checksums, installers, and GitHub
  attestations for macOS, Linux, and Windows.
- Reduced release binary size with measured fat LTO, abort-on-panic, and
  macOS safe ICF settings.
- Added just commands for release checks and confirmed tag publication.
- Added the Rust coding-agent runtime, provider adapters, sessions, tools, and terminal UI.
