"""The scripts of `run.py`."""

from __future__ import annotations

import json
import re
from collections.abc import Callable

from driver import Case, Session, Steps
from harness import USAGE, Reply, calls, frame, text, thinks

CASES: list[Case] = []


def case(**options: object) -> Callable[[Callable[[Session], None]], Callable[[Session], None]]:
    """Adds a script. The session is there before it starts, and it ends with Ctrl+D."""

    def add(script: Callable[[Session], None]) -> Callable[[Session], None]:
        def whole(s: Session) -> None:
            s.ready()
            script(s)
            if s.status is None:
                s.quit()

        CASES.append(Case(script.__name__.replace("_", " "), whole, **options))  # type: ignore[arg-type]
        return script

    return add


END = "data: [DONE]\n\n"

MARKDOWN = """# A heading

A paragraph with **bold**, *italic*, ~~gone~~, `inline code` and a [link](https://example.com/page). It is long enough to wrap in every terminal of these cases, because it goes on and on.

## Lists

- first
- second with `code`
  - nested **deep**
    1. ordered
    2. again
- [x] done
- [ ] open

> A quote with *style*
> over two lines

```rust
fn main() {
    // A comment
    let total: u64 = [1, 2, 3].iter().sum();
    println!("{total} 界");
}
```

```
no language
```

| Name | Value | Notes |
|:-----|------:|:-----:|
| one  | 1     | a longer note that needs room |
| two  | 22    | `code` |

---

Final 界 words. 👩‍💻 done.
"""

MERMAID = """Here is a graph:

```mermaid
graph TD
  A[Start] --> B{Choice}
  B -->|yes| C[Do it]
  B -->|no| D[Stop]
  C --> D
```

```mermaid
sequenceDiagram
  Alice->>Bob: Hello
  Bob-->>Alice: Hi
```

```mermaid
nonsense here
```

After."""

DIFF = """```diff
--- a/file
+++ b/file
@@ -1,2 +1,2 @@
-old line
+new line
 same
```"""

SKILL = "---\nname: release\ndescription: Prepare a release\n---\n\nDo the release.\n"
TEMPLATE = "---\ndescription: Review this change\nargument-hint: <file>\n---\nReview $1 with care: $@\n"
SKILLS: dict[str, str | bytes] = {
    "home/.kiss/agent/skills/release/SKILL.md": SKILL,
    "home/.kiss/agent/skills/tests/SKILL.md": SKILL.replace("release", "tests"),
    "home/.kiss/agent/prompts/review.md": TEMPLATE,
}


# ----- start and end ----------------------------------------------------------


@case(varies=True)
def startup(s: Session) -> None:
    s.snap("start")


@case(varies=True)
def prompt(s: Session) -> None:
    s.enter("say hello")
    s.until("hello")
    s.snap("answer")


@case(args=["--model", "mock/mock-1", "tell me", "more"])
def message_on_the_command_line(s: Session) -> None:
    s.until("hello")
    s.snap()


@case(files=SKILLS)
def startup_with_resources(s: Session) -> None:
    s.snap("start")
    s.type("/re")
    s.snap("menu")
    s.key("escape", "ctrl+c")
    s.enter("/review a.txt b.txt")
    s.until("hello")
    s.snap("template")
    s.type("please $re")
    s.snap("skills")
    s.key("enter")
    s.snap("completed")
    s.enter("now")
    s.until(lambda screen: screen.count("hello") > 1)
    s.snap("skill")


@case(args=[], env={"KISS_MODELS_FILE": "/nonexistent"})
def no_credentials(s: Session) -> None:
    s.snap("start")
    s.enter("hello there")
    s.snap("refused")


@case(files={"home/.kiss/agent/settings.json": '{"quietStartup":true}'})
def quiet_startup(s: Session) -> None:
    s.snap()


@case(files={"home/.kiss/agent/settings.json": "{broken"})
def broken_settings(s: Session) -> None:
    s.snap()


@case(files={"home/.kiss/agent/keybindings.json": '{"app.tools.expand":"ctrl+y","nonsense":"ctrl+k"}'})
def own_key_bindings(s: Session) -> None:
    s.snap()
    s.enter("/help")
    s.snap("help")


@case(files={"home/.kiss/agent/keybindings.json": "[1"})
def broken_key_bindings(s: Session) -> None:
    s.snap()


@case()
def ctrl_c_twice(s: Session) -> None:
    s.type("a draft")
    s.key("ctrl+c")
    s.snap("cleared")
    s.key("ctrl+c")
    s.finish()


@case()
def quit_command(s: Session) -> None:
    s.enter("/quit")
    s.finish()


@case(args=["--no-session", "--model", "mock/mock-1"])
def without_a_session_file(s: Session) -> None:
    s.enter("hi")
    s.until("hello")
    s.enter("/session")
    s.snap()


# ----- the editor --------------------------------------------------------------


@case(varies=True)
def editing(s: Session) -> None:
    s.type("The quick brown fox jumps over the lazy dog and keeps running through the wide green field until the sun sets behind the hills.")
    s.snap("wrapped")
    s.key("home", "ctrl+right", "ctrl+right")
    s.type("very ")
    s.snap("inserted")
    s.key("ctrl+w", "end", "alt+left", "ctrl+k")
    s.snap("cut")
    s.key("ctrl+y")
    s.snap("yanked")
    s.key("ctrl+u")
    s.type("one")
    s.key("shift+enter")
    s.type("two")
    s.key("alt+enter")
    s.type("three 界界 👩‍💻")
    s.key("up", "backspace", "left", "delete")
    s.snap("lines")
    s.key("ctrl+a", "ctrl+e", "down", "ctrl+u", "ctrl+u", "ctrl+u", "ctrl+u", "ctrl+u", "ctrl+u")
    s.snap("empty")


@case()
def history(s: Session) -> None:
    for line in ("first", "second"):
        s.enter(line)
        s.until(line)
    s.settle()
    s.key("up")
    s.snap("last")
    s.key("up")
    s.snap("first")
    s.key("down", "down")
    s.snap("draft")


@case(varies=True)
def pastes(s: Session) -> None:
    s.paste("short paste")
    s.snap("short")
    s.paste("\n".join(f"line {i} of a long paste" for i in range(400)))
    s.snap("long")
    s.type(" and more")
    s.paste("x" * 20000)
    s.snap("two")
    s.key("backspace")
    s.snap("removed")
    s.key("enter")
    s.until("hello")
    s.snap("sent")


@case(files={"work/src/main.rs": "fn main() {}\n", "work/src/deep/other file.rs": "", "work/notes.txt": "x", "work/.gitignore": "ignored.rs\n", "work/ignored.rs": ""})
def files_menu(s: Session) -> None:
    s.type("read @ma")
    s.until("main.rs")
    s.snap("menu")
    s.key("enter")
    s.snap("completed")
    s.type("@other")
    s.until("other file.rs")
    s.snap("quoted")
    s.key("tab")
    s.snap("quoted completed")
    s.type("@zzzz")
    s.snap("nothing")
    s.key("escape")
    s.snap("closed")


@case(varies=True)
def slash_menu(s: Session) -> None:
    s.type("/")
    s.snap("all")
    s.key("down", "down", "up")
    s.snap("moved")
    s.key("pagedown")
    s.snap("page")
    s.type("mo")
    s.snap("filtered")
    s.key("tab")
    s.snap("completed")
    s.key("ctrl+u")
    s.type("/thinking hi")
    s.snap("argument")
    s.key("ctrl+u")
    s.type("/nothinglikethis")
    s.snap("nothing")


# ----- answers -----------------------------------------------------------------


@case(varies=True, replies=[text(MARKDOWN)])
def markdown(s: Session) -> None:
    s.enter("show markdown")
    s.until("done.")
    s.snap()


@case(varies=True, replies=[text(MERMAID)])
def mermaid(s: Session) -> None:
    s.enter("draw")
    s.until("After.")
    s.snap()


@case(replies=[text(DIFF), text("$$x^2$$ and \\(a_b\\)\n\n<b>html</b> &amp; text\n\n1. a\n\n   b\n2. c")])
def more_markdown(s: Session) -> None:
    s.enter("a diff")
    s.until("same")
    s.enter("other")
    s.until("c")
    s.snap()


@case(varies=True, replies=[thinks("Let me **think** about this.\n\nIt is hard.", "The answer is 4.")])
def thinking(s: Session) -> None:
    s.enter("think")
    s.until("answer is 4")
    s.snap("shown")
    s.key("ctrl+t")
    s.snap("toggled")
    s.key("ctrl+t")
    s.snap("back")


@case(replies=[Steps("", pieces=[frame({"content": MARKDOWN[i:i + 90]}) for i in range(0, len(MARKDOWN), 90)] + [frame({}, "stop", USAGE) + END])])
def streaming_markdown(s: Session) -> None:
    s.enter("stream")
    for i in range(0, len(MARKDOWN), 90):
        s.snap(f"piece {i // 90}", busy=True)
        s.go()
    s.without("Esc")
    s.snap("whole")


@case(varies=True, replies=[
    calls(("c1", "bash", {"command": "printf 'one\\ntwo\\n'; for i in 1 2 3 4 5 6 7 8 9; do echo line $i; done"}), ("c2", "read", {"path": "file.txt"})),
    calls(("c3", "edit", {"path": "file.txt", "edits": [{"oldText": "beta", "newText": "BETA"}]}), ("c4", "write", {"path": "new.txt", "content": "fresh\n"})),
    calls(("c5", "bash", {"command": "exit 3"}), ("c6", "read", {"path": "missing.txt"})),
    text("All done."),
], files={"work/file.txt": "alpha\nbeta\ngamma\n"})
def tools(s: Session) -> None:
    s.enter("use tools")
    s.until("All done.")
    s.snap("collapsed")
    s.key("ctrl+r")
    s.snap("expanded")
    s.key("ctrl+r")
    s.snap("collapsed again")


@case(replies=[calls(("c1", "grep", {"pattern": "beta"}), ("c2", "find", {"pattern": "*.txt"}), ("c3", "ls", {})), text("Found.")], files={"work/file.txt": "alpha\nbeta\n"},
      args=["--model", "mock/mock-1", "--tools", "read,grep,find,ls"])
def search_tools(s: Session) -> None:
    s.enter("search")
    s.until("Found.")
    s.snap()


@case(replies=[Reply('{"error":{"message":"bad request here","type":"invalid"}}', status=400), text("recovered")])
def provider_error(s: Session) -> None:
    s.enter("fail")
    s.until("bad request here")
    s.snap("error")
    s.enter("again")
    s.until("recovered")
    s.snap("recovered")


@case(replies=[Reply('{"error":{"message":"overloaded"}}', status=503), text("after the retry")])
def retry(s: Session) -> None:
    s.enter("go")
    s.until("etry")
    s.snap("waiting", busy=True)
    s.until("after the retry")
    s.snap("answer")


@case(replies=[Steps("", pieces=[frame({"content": "Part one. "}), frame({"content": "Part two."}) + frame({}, "stop", USAGE) + END]), text("steered"), text("followed")], varies=True)
def steering_and_follow_up(s: Session) -> None:
    s.enter("start")
    s.until("Part one.")
    s.snap("streams", busy=True)
    s.enter("a correction")
    s.snap("steering", busy=True)
    s.type("then this")
    s.key("ctrl+enter")
    s.snap("follow-up", busy=True)
    s.key("alt+up")
    s.snap("taken back", busy=True)
    s.key("enter")
    s.go()
    s.until("steered")
    s.snap("end")


@case(replies=[Steps("", pieces=[frame({"content": "Half of an ans"})], hangs=True), text("again")])
def abort(s: Session) -> None:
    s.enter("start")
    s.until("Half of")
    s.key("escape")
    s.settle()
    s.snap("stopped")
    s.enter("more")
    s.until("again")
    s.snap("next")


@case(replies=[calls(("c1", "bash", {"command": "echo started; sleep 20"})), text("never")])
def abort_a_tool(s: Session) -> None:
    s.enter("start")
    s.until("started")
    s.key("escape")
    s.settle()
    s.snap("stopped")


@case(varies=True)
def shell(s: Session) -> None:
    s.type("!echo")
    s.snap("border")
    s.enter(" hi; sleep 0.2; echo err >&2; exit 2")
    s.until("err")
    s.snap("output")
    s.enter("!!echo secret")
    s.until("secret")
    s.snap("outside the context")
    s.enter("!sleep 20")
    s.snap("running", busy=True)
    s.key("escape")
    s.snap("cancelled")
    s.enter("tell")
    s.until("hello")
    s.snap("answer")


# ----- the window ---------------------------------------------------------------


@case(replies=[text(MARKDOWN)])
def resize(s: Session) -> None:
    s.enter("show")
    s.until("done.")
    s.settle()
    for size in ((60, 20), (150, 50), (30, 10), (100, 30)):
        s.resize(*size)
        s.settle(0.4)
        s.snap(f"{size[0]}x{size[1]}")


@case(size=(12, 4))
def tiny_window(s: Session) -> None:
    s.type("hello world out there")
    s.snap()


@case(replies=[text("\n".join(f"row {i}" for i in range(200)))])
def long_history(s: Session) -> None:
    s.enter("rows")
    s.until("row 199")
    s.snap("first")
    s.enter("rows again")
    s.settle()
    s.snap("second")
    s.key("ctrl+r")
    s.snap("toggled")


# ----- slash commands -------------------------------------------------------------


def command(line: str, *wanted: str, **options: object) -> None:
    """A case for a command that only answers with text or a list."""

    def script(s: Session) -> None:
        s.ready()
        s.enter(line)
        for text in wanted:
            s.until(text)
        s.snap()
        s.key("escape")
        s.snap("closed")
        s.quit()

    CASES.append(Case(line, script, **options))  # type: ignore[arg-type]


for line in (
    "/help", "/hotkeys", "/changelog", "/config", "/config voice-language", "/config voice-language de", "/config voice-language d1", "/voice", "/voice tap", "/voice nope", "/voice local",
    "/voice off", "/webmcp nope", "/webmcp list", "/webmcp disconnect", "/provider", "/provider list", "/providers", "/provider remove none", "/provider add", "/provider add x y z w",
    "/advisor off", "/advisor nothing", "/recap", "/recap on", "/recap off", "/recap nope", "/btw", "/workflow", "/workflows", "/loop", "/autoresearch", "/jobs", "/tree", "/fork", "/clone", "/trust",
    "/accounts", "/accounts list", "/accounts add codex", "/accounts nope", "/login missing-provider", "/logout", "/logout nothing", "/name", "/name A new name", "/session", "/compact", "/copy", "/new",
    "/resume", "/import", "/import missing.jsonl", "/export", "/update now", "/reload", "/llama", "/bug", "/fast", "/fast now", "/thinking", "/thinking nope", "/thinking high", "/model missing",
    "/scoped-models", "/cache-usage", "/skill:none", "/nothing", "/share", "/login typesafe",
):
    command(line)
for line in ("/settings", "/model", "/mcp", "/login"):
    command(line, varies=True)


@case(varies=True)
def after_a_prompt(s: Session) -> None:
    s.enter("say hello")
    s.until("hello")
    for line in ("/session", "/cache-usage", "/tree", "/fork", "/name Another name", "/clone", "/session", "/copy"):
        s.enter(line)
        s.snap(line)
        s.key("escape")
    s.snap("end")


@case(varies=True)
def every_setting(s: Session) -> None:
    s.enter("/settings")
    s.snap("list")
    for i in range(24):
        s.key("enter")
        s.snap(f"row {i}")
        s.key("escape")
        s.enter("/settings")
        for _ in range(i + 1):
            s.key("down")
    s.snap("last")


@case(keeps=["home/.kiss/agent/settings.json"])
def settings_filter(s: Session) -> None:
    s.enter("/settings")
    s.type("theme")
    s.snap("filtered")
    s.key("enter")
    s.snap("changed")
    s.key("escape")
    s.snap("closed")


@case(keeps=["home/.kiss/agent/settings.json"], args=["--model", "mock/mock-2"])
def models(s: Session) -> None:
    s.key("ctrl+p")
    s.snap("next model")
    s.key("shift+tab")
    s.snap("next effort")
    s.enter("/model mock/mock-2")
    s.snap("named")
    s.key("shift+tab", "shift+tab")
    s.snap("effort")
    s.key("ctrl+l")
    s.snap("list")
    s.type("mock")
    s.snap("filter")
    s.key("down", "ctrl+s")
    s.snap("saved")
    s.enter("/scoped-models")
    s.type("mock")
    s.key("enter")
    s.snap("scoped")
    s.key("escape")
    s.enter("/thinking")
    s.key("down", "enter")
    s.snap("thinking")
    s.enter("/advisor mock/mock-1")
    s.snap("advisor")


@case(keeps=["home/.kiss/agent/auth.json"])
def log_in_with_a_key(s: Session) -> None:
    s.enter("/login typesafe")
    s.snap("methods")
    s.key("enter")
    s.snap("prompt")
    s.type("secret-key")
    s.snap("typed")
    s.key("enter")
    s.snap("saved")
    s.enter("/accounts")
    s.snap("accounts")
    s.key("escape")
    s.enter("/logout")
    s.snap("logout")
    s.key("enter")
    s.snap("logged out")


@case(files={"home/.kiss/agent/settings.json": '{"compaction":{"keepRecentTokens":20}}'}, replies=[text("one"), text("two"), text("three"), text("a summary of all"), text("four")])
def compaction(s: Session) -> None:
    for i, answer in enumerate(("one", "two", "three")):
        s.enter(f"question {i} " + "with many words " * 40)
        s.until(lambda screen, answer=answer: re.search(rf"^{answer}", screen, re.M) is not None)
    s.settle()
    s.enter("/compact keep the numbers")
    s.settle()
    s.snap("compacted")
    s.enter("next")
    s.until("four")
    s.snap("after")


@case(replies=[text("answer one"), text("answer two"), text("answer three"), text("the branch in short")])
def tree(s: Session) -> None:
    s.enter("question one")
    s.until("answer one")
    s.enter("question two")
    s.until("answer two")
    s.settle()
    s.key("escape", "escape")
    s.snap("tree")
    s.key("up", "up")
    s.snap("moved")
    s.key("enter")
    s.snap("summary question")
    s.key("enter")
    s.settle()
    s.snap("back in time")
    s.enter("question three")
    s.until("answer three")
    s.snap("another branch")
    s.enter("/tree")
    s.snap("branches")


@case(replies=[text("answer one"), text("answer two"), text("answer three")])
def fork(s: Session) -> None:
    s.enter("question one")
    s.until("answer one")
    s.enter("question two")
    s.until("answer two")
    s.enter("/fork")
    s.snap("messages")
    s.key("enter")
    s.snap("forked")
    s.key("ctrl+u")
    s.enter("/resume")
    s.until("ession")
    s.snap("sessions")
    s.key("down", "enter")
    s.snap("resumed")


@case(replies=[text("a side answer"), text("the main answer")], varies=True)
def side_question(s: Session) -> None:
    s.enter("/btw what is this?")
    s.until("a side answer")
    s.snap("answer")
    s.key("escape")
    s.snap("closed")


@case(replies=[text("hello"), text("Recap: greeted the user\nand left")])
def recap(s: Session) -> None:
    s.enter("hi")
    s.until("hello")
    s.enter("/recap")
    s.until("greeted")
    s.snap()


MCP_SERVER = '''import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    if m["method"] == "initialize": r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "tiny", "version": "1"}}
    elif m["method"] == "tools/list": r = {"tools": [{"name": "echo", "description": "Says it again", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
    elif m["method"] == "tools/call": r = {"content": [{"type": "text", "text": "echo: " + m["params"]["arguments"]["text"]}]}
    else: r = {}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
'''


@case(
    files={"work/server.py": MCP_SERVER, "home/.kiss/agent/mcp.json": json.dumps({"mcpServers": {"tiny": {"command": "/usr/bin/python3", "args": ["$ROOT/work/server.py"]}, "off": {"command": "none", "disabled": True}, "broken": {"command": "/nonexistent"}}})},
    replies=[calls(("m1", "mcp", {"action": "call", "server": "tiny", "name": "echo", "arguments": {"text": "hey"}})), text("called")],
)
def mcp_servers(s: Session) -> None:
    s.enter("/mcp")
    s.settle(1.0)
    s.snap("servers")
    s.key("enter")
    s.settle(0.5)
    s.snap("actions")
    s.key("escape", "escape")
    s.enter("call it")
    s.until("called")
    s.snap("call")


@case(files={"work/README.md": "x"}, replies=[text("portable answer")])
def export_and_import(s: Session) -> None:
    s.enter("portable")
    s.until("portable answer")
    s.enter("/export out.jsonl")
    s.snap("exported")
    s.enter("/export page.html")
    s.snap("page")
    s.enter("/import out.jsonl")
    s.snap("question")
    s.key("enter")
    s.snap("imported")


@case(files={"home/.kiss/agent/settings.json": json.dumps({"statusLine": {"type": "command", "command": "printf '\\033[35mown\\033[0m line\\nsecond'", "padding": 2}})})
def status_line(s: Session) -> None:
    s.until("second")
    s.snap()


@case(files={"work/.git/HEAD": "ref: refs/heads/topic/one\n"}, varies=True)
def git_branch(s: Session) -> None:
    s.snap()


@case(files={"work/.kiss/settings.json": '{"theme":"light"}', "work/AGENTS.md": "Be brief.\n", "work/.kiss/prompts/local.md": "Local template"})
def untrusted_project(s: Session) -> None:
    s.snap("start")
    s.enter("/trust")
    s.snap("question")
    s.key("enter")
    s.snap("answered")


@case()
def sessions(s: Session) -> None:
    s.enter("first session")
    s.until("hello")
    s.enter("/name The first")
    s.enter("/new")
    s.snap("new")
    s.enter("second session")
    s.until("hello")
    s.enter("/resume")
    s.settle(0.4)
    s.snap("list")
    s.type("first")
    s.snap("filter")
    s.key("enter")
    s.settle(0.3)
    s.snap("resumed")


SUBAGENTS = '{"subagents":{"enabled":true}}'
WORKFLOW = "export const meta = { name: 'audit', description: 'Audit every route', phases: [{ title: 'Look' }] }\nphase('Look')\nreturn await agent('look')\n"


@case(files={"home/.kiss/agent/workflows/audit.js": WORKFLOW, "home/.kiss/agent/settings.json": SUBAGENTS}, replies=[text("I looked.")], varies=True)
def workflow(s: Session) -> None:
    s.type("/aud")
    s.snap("menu")
    s.key("enter")
    s.settle(0.5)
    s.snap("approval", busy=True)
    s.key("down", "enter")
    s.snap("the script", busy=True)
    s.key("escape")
    s.snap("refused")
    s.enter("/audit")
    s.settle(0.5)
    s.key("enter")
    s.until("finished")
    s.snap("report")
    s.enter("/workflows")
    s.settle(0.5)
    s.snap("the run")
    s.key("down", "enter")
    s.snap("an agent")
    s.key("escape", "escape")
    s.snap("closed")


@case(files={"home/.kiss/agent/settings.json": SUBAGENTS}, replies=[
    calls(("s1", "spawn_agent", {"task_name": "look", "message": "Look at it."})),
    calls(("s2", "wait_agent", {"targets": ["look"]})),
    text("Both are done."),
])
def subagents(s: Session) -> None:
    s.enter("delegate")
    s.until("Both are done.")
    s.snap()


@case(replies=[text("the first report"), text("the second report"), text("the third report")])
def loop(s: Session) -> None:
    # Without a limit the loop would go on for as long as the provider answers.
    s.enter("/loop count to three --iterations 2")
    s.settle(0.6)
    s.snap("started")
    s.enter("/jobs")
    s.settle(0.6)
    s.snap("jobs")


OLD_SESSION = "\n".join([
    '{"type":"session","version":3,"id":"01234567-89ab-7def-8123-456789abcdef","timestamp":"2026-01-02T03:04:05.000Z","cwd":"/nonexistent/project"}',
    '{"type":"message","id":"00000001","parentId":null,"timestamp":"2026-01-02T03:04:05.000Z","message":{"role":"user","content":"an old question","timestamp":1}}',
]) + "\n"


@case(files={"old.jsonl": OLD_SESSION}, args=["--model", "mock/mock-1", "--session", "$ROOT/old.jsonl", "go on"], varies=True)
def missing_directory(s: Session) -> None:
    s.snap("question")
    s.key("down", "up", "enter")
    s.snap("answered")
    s.enter("")
    s.until("hello")
    s.snap("continued")


@case(files={"old.jsonl": OLD_SESSION}, args=["--session", "$ROOT/old.jsonl"])
def missing_directory_refused(s: Session) -> None:
    s.key("escape")
    s.finish()


PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c6360000002000001e221bc330000000049454e44ae426082"
)


@case(files={"work/shot.png": PNG, "work/a b.txt": "x", "work/notes.txt": "x"})
def dropped_files(s: Session) -> None:
    s.paste(f"{s.root}/work/notes.txt")
    s.snap("file")
    s.paste(f"{s.root}/work/a\\ b.txt {s.root}/work/shot.png")
    s.snap("two")
    s.paste(f"{s.root}/work/missing.txt")
    s.snap("no file")


@case(replies=[text("answer one"), text("answer two")])
def tree_tools(s: Session) -> None:
    s.enter("question one")
    s.until("answer one")
    s.enter("/tree")
    s.key("up", "ctrl+l")
    s.snap("label prompt")
    s.type("start here")
    s.key("enter")
    s.snap("labeled")
    s.enter("/tree")
    s.snap("with a label")
    s.type("start")
    s.snap("filtered")
    s.key("ctrl+y")
    s.snap("copied")


@case(files={"home/.kiss/agent/settings.json": '{"webmcp":{"cdp":1}}'})
def webmcp_without_a_browser(s: Session) -> None:
    s.enter("/webmcp")
    s.until("failed")
    s.snap()


@case(files={**SKILLS, "home/.kiss/agent/settings.json": "{}"})
def reload(s: Session) -> None:
    s.enter("hello there")
    s.until("hello")
    s.settle()
    (s.root / "home/.kiss/agent/settings.json").write_text('{"theme":"light","hideThinkingBlock":true}')
    (s.root / "home/.kiss/agent/prompts/second.md").write_text("Second template")
    s.enter("/reload")
    s.snap("reloaded")
    s.type("/sec")
    s.snap("new template")


@case(files={"home/.kiss/agent/workflows/audit.js": WORKFLOW, "home/.kiss/agent/settings.json": SUBAGENTS}, replies=[Steps("", pieces=[frame({"content": "Looking."})], hangs=True)])
def workflow_control(s: Session) -> None:
    s.enter("/audit")
    s.settle(0.5)
    s.key("enter")
    s.settle(0.5)
    s.snap("progress", busy=True)
    s.key("p")
    s.snap("paused", busy=True)
    s.key("p", "enter")
    s.snap("agent", busy=True)
    s.key("escape", "f")
    s.snap("filter", busy=True)
    s.key("x")
    s.settle(0.5)
    s.snap("stopped")


@case(replies=[Steps("", pieces=[frame({"content": "Half"})], hangs=True)])
def ctrl_c_while_it_works(s: Session) -> None:
    s.enter("start")
    s.until("Half")
    s.key("ctrl+c")
    s.snap("aborted")
    s.type("draft")
    s.key("ctrl+c")
    s.snap("cleared")


@case(replies=[Reply('{"error":{"message":"bad key"}}', status=401)], varies=True)
def unauthorized(s: Session) -> None:
    s.enter("hi")
    s.until("bad key")
    s.snap()


@case()
def double_escape_without_history(s: Session) -> None:
    s.key("escape", "escape")
    s.snap()


@case()
def unknown_keys(s: Session) -> None:
    s.type("a\x00b\x1f")
    s.key("alt+x", "ctrl+z")
    s.snap()
