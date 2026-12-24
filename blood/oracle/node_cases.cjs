// Uses every part of the Node package and prints what a program sees. Run it with each package and
// compare the output, which must be the same:
//
//   node oracle/node_cases.cjs ../crates/kiss-node > build/node-rust.txt
//   node oracle/node_cases.cjs bindings/node > build/node-blood.txt
//   diff build/node-rust.txt build/node-blood.txt
//
// Times, ids and temporary paths are replaced, because they differ between any two runs. The home is
// an empty folder.
const fs = require("node:fs")
const path = require("node:path")
const { tmpdir } = require("node:os")

const HOME = fs.mkdtempSync(path.join(tmpdir(), "kiss-home-"))
process.env.HOME = HOME
const folder = fs.realpathSync(fs.mkdtempSync(path.join(tmpdir(), "kiss-node-cases-")))
const { MockProvider, Session } = require(path.resolve(process.argv[2], "dist/index.js"))
const binding = require(path.resolve(process.argv[2], "native", `${process.platform}-${process.arch}`, "kiss.node"))

function show(...values) {
  const text = values
    .map((value) => (typeof value === "string" ? value : JSON.stringify(value)))
    .join(" ")
    .replaceAll(folder, "FOLDER")
    .replaceAll(HOME, "HOME")
    .replaceAll(path.basename(folder), "FOLDER")
    .replace(/127\.0\.0\.1:\d+/g, "ADDRESS")
    .replace(/"timestamp":(\d{13}|"[^"]+")/g, '"timestamp":0')
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, "UUID")
    .replace(/"(id|parentId|leafId|entryId|targetId)":"[0-9a-f]{8}"/g, '"$1":"ID"')
    .replace(/\d{4}-\d\d-\d\d-\d\d-\d\d-\d\d/g, "TIME")
  console.log(text.slice(0, 4000))
}

async function refused(label, use) {
  try {
    show(label, "gave", (await use()) ?? "nothing")
  } catch (error) {
    show(label, error.constructor.name, String(error.code), error.message)
  }
}

async function start(name, script, options = {}) {
  const place = path.join(folder, name)
  const provider = await MockProvider.start(place, script)
  const session = await Session.create({
    cwd: place,
    model: "mock/mock-1",
    modelsFile: provider.catalogPath,
    noContextFiles: true,
    ...options,
  })
  return { provider, session, place }
}

async function untilSettled(events) {
  const seen = []
  for await (const event of events) {
    seen.push(event)
    if (event.type === "agent_settled") break
  }
  return seen
}

const parts = {
  async conversation() {
    const { provider, session, place } = await start("talk", [
      [{ toolCall: { name: "write", arguments: { path: "a.txt", content: "é\n" } } }],
      [{ text: 'Done, 🎉 "ok".' }],
      [{ text: "again" }],
    ])
    const events = session.events()
    const pending = untilSettled(events)
    show("prompt", (await session.prompt("go")) ?? "nothing")
    show("events", await pending)
    show("file", fs.readFileSync(path.join(place, "a.txt"), "utf8"))
    show("requests", provider.requests())
    show("state", await session.state())
    show("messages", await session.messages())
    show("entries", await session.entries())
    show("stats", await session.sessionStats())
    show("last", await session.lastAssistantText())
    const more = session.events()
    // Not promptDetached: in the Rust package 0.0.51 it ends the whole process with "there is no
    // reactor running" when it starts a run, because it is not called in a task of tokio.
    show("detached", await session.execute({ type: "prompt", message: "more" }))
    show("settled", (await untilSettled(more)).map((event) => event.type))
    await session.setSteeringMode("all")
    await session.setFollowUpMode("all")
    await session.setAutoRetry(false)
    await session.setAutoCompaction(false)
    show("state", await session.state())
    show("levels", await session.availableThinkingLevels(), await session.tools())
    show("models", (await session.availableModels()).length, await session.availableModels("mock"))
    show("bash", await session.bash("echo out; sleep 0.1; echo err >&2; exit 3"))
    await session.abortBash()
    await session.waitIdle()
    session.close()
    session.close()
    show("ended", (await untilSettled(more)).map((event) => event.type))
    show("next", await more.next(), await more.next())
    for (const [label, use] of Object.entries({
      prompt: () => session.prompt("x"),
      detached: () => session.promptDetached("x"),
      steer: () => session.steer("x"),
      bash: () => session.bash("ls"),
      ping: () => session.ping(),
      abort: () => session.abort(),
      idle: () => session.waitIdle(),
      dispose: () => session.dispose(),
    })) await refused(label, use)
    provider.stop()
    provider.stop()
    await refused("path", () => provider.catalogPath)
    show("requests", provider.requests())
  },
  async wrongValues() {
    const { provider, session, place } = await start("wrong", [[{ text: "x" }]])
    for (const command of [
      {},
      [],
      "text",
      null,
      5,
      { type: 5 },
      { type: "teleport" },
      { id: 1, type: "teleport", more: { a: [1] } },
      { type: "prompt" },
      { type: "prompt", message: 5 },
      { type: "prompt", message: "x", images: "y" },
      { type: "prompt", message: "x", streamingBehavior: "never" },
      { type: "set_auto_retry", enabled: 1 },
      { type: "set_steering_mode", mode: "some" },
      { type: "set_model", provider: "no", modelId: "such" },
      { type: "set_thinking_level", level: "wild" },
      { type: "get_entries", since: "nothing" },
      { type: "switch_session", sessionPath: path.join(place, "none.jsonl") },
      { type: "fork", entryId: "none" },
      { type: "steer", message: " " },
      { type: "prompt", message: "" },
      { type: "ping", unknown: 1 },
    ]) await refused(JSON.stringify(command), () => session.execute(command))
    await refused("empty", () => session.prompt(" "))
    await refused("empty", () => session.promptDetached(""))
    session.close()
    const options = { cwd: place, model: "mock/mock-1", modelsFile: provider.catalogPath }
    for (const more of [
      { model: "mock/none" },
      { thinkingLevel: "wild" },
      { session: "elsewhere" },
      { session: `open:${path.join(place, "none.jsonl")}` },
      { modelsFile: path.join(place, "none.json") },
      { tools: 5 },
      { tools: [5] },
      { excludeTools: "x" },
      { tools: null, noTools: "yes", eventCapacity: "x", trustProjectFiles: 1 },
      { tools: ["read", "nothing"] },
    ])
      await refused(`create ${JSON.stringify(more).replace(folder, "FOLDER")}`, async () => {
        const made = await Session.create({ ...options, ...more })
        const { tools } = await made.state()
        made.close()
        return tools
      })
    await refused("create []", () => Session.create([]))
    for (const script of [5, [5], [[{}]], [[{ toolCall: {} }]]]) await refused(`mock ${JSON.stringify(script)}`, () => MockProvider.start(place, script))
    await refused("new", () => new binding.NativeSession())
    await refused("new", () => new binding.NativeEventStream())
    await refused("new", () => new binding.MockProvider())
    show("classes", Object.keys(binding).sort(), binding.NativeSession.name)
  },
  async busy() {
    const slow = { toolCall: { name: "bash", arguments: { command: "sleep 0.3; echo slept" } } }
    const { session } = await start("busy", [[slow], [{ text: "x" }]])
    const events = session.events()
    await session.execute({ type: "prompt", message: "go" })
    for await (const event of events) if (event.type === "tool_execution_start") break
    await refused("busy", () => session.prompt("x"))
    await refused("busy", () => session.promptDetached("x"))
    show("streaming", (await session.state()).isStreaming)
    await session.steer("steered")
    await session.followUp("followed")
    await session.waitIdle()
    show("roles", (await session.messages()).map((m) => (m.role === "user" ? m.content : m.role)))
    const second = await start("abort", [[{ toolCall: { name: "bash", arguments: { command: "sleep 20" } } }], [{ text: "x" }]])
    const seen = second.session.events()
    const pending = second.session.prompt("go")
    for await (const event of seen) if (event.type === "tool_execution_start") break
    second.session.abort()
    await pending
    show("aborted", (await second.session.messages()).map((m) => m.role), (await second.session.state()).isStreaming)
  },
  async streams() {
    const { session } = await start("streams", [[{ text: "x".repeat(40) }]], { eventCapacity: 2 })
    const lagging = session.events()
    await session.prompt("go")
    show("lag", (await lagging.next()).value.type)
    // Calls of next() are answered in their order.
    const queue = session.events()
    const four = [queue.next(), queue.next(), queue.next(), queue.next()]
    for (let i = 0; i < 4; i += 1) {
      await session.bash(`printf ${i}`)
      await new Promise((done) => setTimeout(done, 20))
    }
    show("order", (await Promise.all(four)).map(({ value }) => value.delta ?? value.type))
    session.close()
    const many = await Promise.all(Array.from({ length: 8 }, (_, i) => start(`many${i}`, [[{ text: String(i) }]])))
    await Promise.all(many.map(({ session }) => session.prompt("go")))
    show("many", await Promise.all(many.map(({ session }) => session.lastAssistantText())))
  },
}

async function main() {
  for (const [name, part] of Object.entries(parts)) {
    console.log(`== ${name}`)
    await part()
  }
  // Open sessions and streams that nobody reads must not keep the process alive.
  console.log("end")
}
main()
