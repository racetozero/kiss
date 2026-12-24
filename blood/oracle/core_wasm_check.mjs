// Runs the same pages on the Rust build and on the Blood build of the browser agent and compares
// every event, every request, every result and every error text:
//
//   node oracle/core_wasm_check.mjs ../crates/kiss-core-wasm/pkg bindings/core-wasm/pkg
//
// Two error texts are known to differ and are not in the pages: a string where a list belongs gives
// "Reflect.get called on non-object" in Rust, and a checkpoint that lacks a member has a line and a
// column there.
import { readFile } from "node:fs/promises"
import { resolve } from "node:path"
import { pathToFileURL } from "node:url"

const folders = process.argv.slice(2)
if (folders.length !== 2) throw new Error("usage: core_wasm_check.mjs RUST_PKG BLOOD_PKG")

async function load(folder) {
  const module = await import(pathToFileURL(resolve(folder, "kiss_core_wasm.js")).href)
  await module.default({ module_or_path: await readFile(resolve(folder, "kiss_core_wasm_bg.wasm")) })
  return module.KissAgent
}

const text = (value, more = {}) => ({ content: [{ type: "text", text: value }], ...more })
const calls = (...list) => ({
  content: list.map(([name, args, id], index) => ({ type: "toolCall", id: id ?? `c${index}`, name, arguments: args })),
})
const tool = (name, parameters = { type: "object" }, more = {}) => ({ name, description: `the ${name}`, parameters, ...more })
const tick = (ms) => new Promise((done) => setTimeout(done, ms))
const model = { id: "m", provider: "p", api: "a", reasoning: true, contextWindow: 1000 }

/** A provider that gives the answers one after the other; a function is called. */
function script(log, ...answers) {
  let turn = 0
  return async (request, emit, signal) => {
    log("request", request)
    const next = answers[Math.min(turn++, answers.length - 1)]
    return typeof next === "function" ? next(request, emit, signal) : next
  }
}

const strict = {
  type: "object",
  properties: { n: { type: "integer" }, s: { type: "string" }, list: { type: "array", items: { type: "number" } }, o: { type: "null" } },
  required: ["n"],
  additionalProperties: false,
}

const scenarios = {
  async "two tools at the same time end in their own order"(KissAgent, log) {
    const agent = KissAgent.create({ model, systemPrompt: "s" }, script(log, calls(["slow", { a: 1 }], ["fast", {}], ["fails", {}]), text("done")))
    agent.registerTool(tool("slow"), async (args, { toolCallId, onUpdate }) => {
      log("slow", args, toolCallId)
      onUpdate("half")
      await tick(30)
      onUpdate({ content: [{ type: "text", text: "most" }], details: { x: [1, 2.5, null] } })
      return { content: "slow result", details: { deep: { a: 1 } } }
    })
    agent.registerTool(tool("fast"), async () => {
      log("fast")
      await tick(5)
      return { content: [{ type: "text", text: "fast result" }, { type: "image", data: "AA==", mimeType: "image/png" }], isError: true }
    })
    agent.registerTool(tool("fails"), async () => {
      log("fails")
      await tick(15)
      throw new Error("no luck")
    })
    log("result", await agent.prompt("go", (event) => log("event", event)))
    log("messages", agent.messages())
    log("state", agent.state())
  },
  async "one sequential tool makes the batch run in order"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, calls(["a", {}], ["b", {}]), text("done")))
    agent.registerTool(tool("a", undefined, { executionMode: "sequential", label: "A" }), async () => {
      log("a starts")
      await tick(10)
      log("a ends")
      return "a"
    })
    agent.registerTool(tool("b", undefined, { executionMode: "parallel" }), () => {
      log("b")
      return { terminate: true }
    })
    log("result", await agent.prompt({ content: "go" }, (event) => log("event", event)))
  },
  async "a batch stops the run when all of it asks"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, calls(["a", {}], ["a", {}])))
    agent.registerTool(tool("a"), () => ({ content: "x", terminate: true }))
    log("result", await agent.prompt("go", (event) => log("event", event)))
  },
  async "arguments are coerced and checked"(KissAgent, log) {
    const agent = KissAgent.create(
      { model },
      script(
        log,
        calls(["t", { n: "5", s: 3, list: 7, o: null }], ["t", { n: "x", extra: 1 }], ["t", {}], ["t", { n: 1, list: [1, "a", "2"], s: null }], ["gone", {}]),
        text("done"),
      ),
    )
    agent.registerTool(tool("t", strict), (args) => {
      log("args", args)
      return "ok"
    })
    log("result", await agent.prompt("go"))
  },
  async "stream events reach the page"(KissAgent, log) {
    const agent = KissAgent.create({ model, temperature: 0.5, maxTokens: 77, thinkingLevel: "high" }, script(log, async (_request, emit) => {
      emit({ type: "thinking_start", contentIndex: 0 })
      emit({ type: "thinking_delta", contentIndex: 0, delta: "hm" })
      emit({ type: "thinking_end", contentIndex: 0, content: "hm" })
      await tick(1)
      emit({ type: "text_start", contentIndex: 1 })
      for (const delta of ["a", "é", "🎉", "\"\\", " ", "\ud83d"]) emit({ type: "text_delta", contentIndex: 1, delta })
      emit({ type: "text_end", contentIndex: 1, content: "aé🎉" })
      emit({ type: "toolcall_start", contentIndex: 2, toolCall: { id: "x", name: "t", arguments: {} } })
      emit({ type: "toolcall_delta", contentIndex: 2, delta: "{}" })
      emit({ type: "toolcall_end", contentIndex: 2, toolCall: { id: "x", name: "t", arguments: { a: 1 }, thoughtSignature: "s" } })
      return {
        content: [{ type: "thinking", thinking: "hm", redacted: false }, { type: "text", text: "aé🎉" }],
        usage: { input: 3, output: 4, cacheRead: 1, cacheWrite: 0, reasoning: 2, totalTokens: 8, cost: { input: 0.1, output: 0.2, cacheRead: 0, cacheWrite: 0, total: 0.3 } },
        responseModel: "m2",
        responseId: "r",
        rawStopReason: "stop",
        providerThinkingLevel: "high",
      }
    }))
    log("result", await agent.prompt("go", (event) => log("event", event)))
  },
  async "abort during a model request"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, (_request, emit, signal) => {
      emit({ type: "text_start", contentIndex: 0 })
      emit({ type: "text_delta", contentIndex: 0, delta: "part" })
      return new Promise((_done, fail) => signal.addEventListener("abort", () => fail(new Error("late"))))
    }, text("again")))
    const pending = agent.prompt("go", (event) => log("event", event))
    await tick(5)
    agent.followUp("dropped")
    agent.abort()
    log("aborted", await pending, agent.state())
    log("next", await agent.prompt([{ type: "text", text: "broken" }]).catch(String))
    log("next", await agent.prompt("more"))
  },
  async "abort during tools"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, calls(["never", {}], ["quick", {}]), text("done")))
    agent.registerTool(tool("never"), (_args, { signal }) => {
      signal.addEventListener("abort", () => log("signal"))
      return new Promise(() => {})
    })
    agent.registerTool(tool("quick"), () => "quick")
    const pending = agent.prompt("go", (event) => log("event", event))
    await tick(10)
    agent.abort()
    log("aborted", await pending)
    log("messages", agent.messages())
  },
  async "close during a prompt"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, () => new Promise(() => {})))
    const pending = agent.prompt("go", (event) => log("event", event))
    await tick(5)
    agent.close()
    agent.close()
    log("closed", await pending, agent.state(), agent.messages())
    for (const use of [
      () => agent.steer("x"),
      () => agent.registerTool(tool("t"), () => ""),
      () => agent.setModel(model),
      () => agent.clearHistory(),
      () => agent.setThinkingLevel("low"),
    ]) log("refused", attempt(use))
    log("refused", await agent.prompt("x").catch(String))
  },
  async "failures of the provider"(KissAgent, log) {
    const bad = [
      () => { throw new Error("thrown") },
      () => { throw "text" },
      () => { throw { odd: 1 } },
      () => ({ content: [{ type: "text" }] }),
      () => ({ content: [{ type: "video" }] }),
      () => ({ stopReason: "error", errorMessage: "from the host" }),
      () => ({ stopReason: "length", content: [{ type: "toolCall", id: "1", name: "t", arguments: {} }] }),
      () => ({}),
      () => ({ usage: { input: 1 } }),
      () => ({ stopReason: "sideways" }),
      () => ({ content: [{ type: "text", text: "x".repeat(5_000_000) }] }),
      (_r, emit) => {
        for (let i = 0; i < 6; i += 1) emit({ type: "text_delta", contentIndex: 0, delta: "y".repeat(1_000_000) })
        return text("late")
      },
    ]
    for (const answer of bad) {
      const agent = KissAgent.create({ model, maxTurns: 2 }, script(() => {}, answer, text("x")))
      agent.registerTool(tool("t"), () => "t")
      log("result", await agent.prompt("go"))
    }
  },
  async "failures of a tool"(KissAgent, log) {
    const bad = [
      () => { throw new Error("thrown") },
      () => 5,
      () => undefined,
      () => null,
      () => ({ content: 5 }),
      () => ({ content: [{ type: "text", text: "t" }], details: null, isError: false }),
      () => ({ content: null }),
      () => ({}),
      () => "z".repeat(1_100_000),
      () => Promise.reject("told"),
      (_args, { onUpdate }) => { onUpdate("u"); return "after" },
    ]
    for (const answer of bad) {
      const agent = KissAgent.create({ model }, script(() => {}, calls(["t", {}]), text("x")))
      agent.registerTool(tool("t"), answer)
      log("result", await agent.prompt("go", (event) => { if (event.type.startsWith("tool")) log("event", event) }))
    }
  },
  async "steering, follow-ups and the limit of turns"(KissAgent, log) {
    const agent = KissAgent.create({ model, maxTurns: 3, maxHistoryMessages: 4 }, script(log, async () => { await tick(5); return text("one") }, text("two"), text("three"), text("four")))
    log("idle", attempt(() => agent.steer("early")))
    const pending = agent.prompt("go", (event) => log("event", event))
    await tick(1)
    agent.steer({ content: [{ type: "text", text: "s1" }] })
    agent.steer("s2")
    agent.followUp("f1")
    log("state", agent.state())
    for (const use of [
      () => agent.registerTool(tool("t"), () => ""),
      () => agent.setModel(model),
      () => agent.clearHistory(),
      () => agent.checkpoint(),
      () => { for (let i = 0; i < 200; i += 1) agent.steer("many") },
    ]) log("busy", attempt(use))
    log("busy", await agent.prompt("x").catch(String))
    log("result", await pending)
    log("messages", agent.messages())
  },
  async "wrong options"(KissAgent, log) {
    const provider = () => text("x")
    for (const options of [
      null,
      {},
      5,
      { model: {} },
      { model: { id: " " } },
      { model: { id: "x", name: "n".repeat(20_000) } },
      { model, maxTurns: 0 },
      { model, maxTurns: 65 },
      { model, maxTurns: "3" },
      { model, maxHistoryMessages: 10_001 },
      { model, systemPrompt: "x".repeat(70_000) },
      { model, systemPrompt: 5 },
      { model, thinkingLevel: "huge" },
      { model, checkpoint: new TextEncoder().encode("{") },
      { model, checkpoint: new TextEncoder().encode('{"version":2,"messages":[]}') },
      { model, checkpoint: [...new TextEncoder().encode('{"version":1,"messages":[{"role":"user","content":"kept","timestamp":5}]}')] },
    ]) log("create", attempt(() => KissAgent.create(options, provider).messages()))
    const agent = KissAgent.create({ model }, provider)
    for (const definition of [
      tool("ok", { type: "object" }),
      tool("ok"),
      tool("bad name"),
      tool("t", 5),
      tool("t", "x"),
      { name: "t", parameters: {} },
      tool("t", { a: "x".repeat(300_000) }),
      { ...tool("t"), description: "d".repeat(70_000) },
      { ...tool("t"), executionMode: "maybe" },
      null,
    ]) log("tool", attempt(() => agent.registerTool(definition, () => "")))
    for (const input of [undefined, 5, {}, { content: 5 }, "p".repeat(1_100_000)]) log("prompt", await agent.prompt(input).catch(String))
    for (const next of [{}, { id: "" }, { id: "x", contextWindow: -1 }, { id: "x", cost: 5 }]) log("model", attempt(() => agent.setModel(next)))
    log("level", attempt(() => agent.setThinkingLevel("wild")), attempt(() => agent.setThinkingLevel("low")), agent.state())
  },
  async "models with every member"(KissAgent, log) {
    const full = {
      ...model,
      name: "n",
      baseUrl: "http://x",
      input: ["text", "image"],
      cost: { input: 1, output: 2.5, cacheRead: 0.1, cacheWrite: 0, tiers: [{ inputTokensAbove: 5, input: 2, output: 3 }] },
      promptCache: { short: 300 },
      maxTokens: 9,
      compat: { supportsTemperature: false },
      thinkingLevelMap: { high: "max", low: null },
      headers: { b: "2", a: "1" },
      samplingParams: { top_p: 0.5 },
      samplingParamsByThinkingLevel: { high: { top_k: 3 } },
    }
    const agent = KissAgent.create({ model: full, thinkingLevel: "high" }, script(log, text("x")))
    log("state", agent.state())
    log("result", await agent.prompt("go"))
    const saved = agent.checkpoint()
    log("checkpoint", saved instanceof Uint8Array, JSON.parse(new TextDecoder().decode(saved)))
    const restored = KissAgent.create({ model, checkpoint: saved }, script(log, text("y")))
    log("restored", await restored.prompt("more"), restored.state())
  },
  async "calls from inside of callbacks"(KissAgent, log) {
    const agent = KissAgent.create({ model }, script(log, calls(["t", {}]), text("one"), text("two")))
    agent.registerTool(tool("t"), () => {
      log("in tool", agent.state().isStreaming)
      agent.steer("from the tool")
      return "t"
    })
    log("result", await agent.prompt("go", (event) => {
      log("event", event.type, agent.state().messageCount)
      if (event.type === "turn_start") throw new Error("a broken callback")
    }))
    const stopper = KissAgent.create({ model }, script(log, (_request, emit) => { emit({ type: "text_start", contentIndex: 0 }); return tick(20).then(() => text("late")) }))
    log("stopped", await stopper.prompt("go", (event) => { if (event.type === "message_update") stopper.abort() }))
  },
  async "two hundred turns of tools"(KissAgent, log) {
    const agent = KissAgent.create({ model, maxTurns: 64 }, script(() => {}, calls(["t", { a: "x".repeat(1000) }], ["t", {}])))
    agent.registerTool(tool("t"), (args) => JSON.stringify(args))
    const result = await agent.prompt("go")
    log("result", result.messages.length, result.state, result.messages.at(-1))
  },
}

function attempt(use) {
  try {
    return use() ?? "nothing"
  } catch (error) {
    return String(error)
  }
}

async function record(KissAgent, scenario) {
  const lines = []
  const log = (...values) =>
    lines.push(
      values
        .map((value) => (typeof value === "string" ? value : JSON.stringify(value, (key, x) => (key === "timestamp" ? 0 : x))))
        .join(" ")
        .slice(0, 20_000),
    )
  const complain = console.error
  console.error = (...values) => log("console", ...values.map(String))
  try {
    await scenario(KissAgent, log)
    await tick(5)
  } catch (error) {
    log("failed", String(error))
  } finally {
    console.error = complain
  }
  return lines
}

const [rust, blood] = [await load(folders[0]), await load(folders[1])]
let differences = 0
let count = 0
for (const [name, scenario] of Object.entries(scenarios)) {
  const [expected, actual] = [await record(rust, scenario), await record(blood, scenario)]
  count += expected.length
  for (let line = 0; line < Math.max(expected.length, actual.length); line += 1) {
    if (expected[line] === actual[line]) continue
    differences += 1
    // The part around the first character that differs.
    const [left, right] = [expected[line] ?? "", actual[line] ?? ""]
    let from = 0
    while (from < left.length && left[from] === right[from]) from += 1
    from = Math.max(0, from - 60)
    console.log(`${name}: line ${line}\n  rust:  ${left.slice(from, from + 200)}\n  blood: ${right.slice(from, from + 200)}`)
  }
}
console.log(`${Object.keys(scenarios).length} pages, ${count} lines, ${differences} differences`)
process.exit(differences === 0 ? 0 : 1)
