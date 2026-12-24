// What the border to the library must do: never wait on the event loop, and never crash the process.
const test = require("node:test")
const assert = require("node:assert/strict")
const { execFile } = require("node:child_process")
const { mkdtemp } = require("node:fs/promises")
const { tmpdir } = require("node:os")
const { join, resolve } = require("node:path")
const { promisify } = require("node:util")
const { Worker } = require("node:worker_threads")
const { MockProvider, Session } = require("../dist/index.js")

const bash = (command) => ({ toolCall: { name: "bash", arguments: { command } } })

// A provider stops when the garbage collector finds it.
const providers = []

async function start(script) {
  const directory = await mkdtemp(join(tmpdir(), "kiss-node-"))
  const provider = await MockProvider.start(directory, script)
  providers.push(provider)
  const session = await Session.create({
    cwd: directory,
    model: "mock/mock-1",
    modelsFile: provider.catalogPath,
    noContextFiles: true,
  })
  return { directory, provider, session }
}

test("a detached prompt runs in the background", async () => {
  const { session } = await start([[{ text: "hello" }]])
  const events = session.events()
  assert.equal(session.promptDetached("go"), undefined)
  const kinds = []
  for await (const event of events) {
    kinds.push(event.type)
    if (event.type === "agent_settled") break
  }
  assert.equal(kinds[0], "agent_start")
  assert.equal(await session.lastAssistantText(), "hello")
  session.close()
})

test("the event loop turns while the library works", async () => {
  const { session } = await start([[bash("sleep 0.4")], [{ text: "x" }]])
  let longest = 0
  let count = 0
  let last = performance.now()
  const timer = setInterval(() => {
    const now = performance.now()
    longest = Math.max(longest, now - last)
    last = now
    count += 1
  }, 5)
  await Promise.all([session.prompt("go"), session.waitIdle(), ...Array.from({ length: 20 }, () => session.state())])
  clearInterval(timer)
  assert.ok(count > 20, `only ${count} turns`)
  assert.ok(longest < 200, `a turn took ${longest} ms`)
  session.close()
})

test("closing twice and calls after it give errors", async () => {
  const { provider, session } = await start([[{ text: "x" }]])
  const events = session.events()
  session.close()
  session.close()
  await assert.rejects(session.prompt("x"), /closed/)
  await assert.rejects(session.steer("x"), /closed/)
  assert.deepEqual(await events.next(), { done: true, value: undefined })
  assert.deepEqual(await events.next(), { done: true, value: undefined })
  assert.equal(await session.ping(), true)
  provider.stop()
  provider.stop()
})

test("methods of other objects and wrong arguments are refused", async () => {
  const binding = require(resolve(__dirname, "../native", `${process.platform}-${process.arch}`, "kiss.node"))
  assert.throws(() => new binding.NativeSession(), /can not new it/)
  for (const name of ["abort", "close", "events", "waitIdle"]) {
    assert.throws(() => binding.NativeSession.prototype[name].call({}), /Illegal invocation|belongs to an object/)
  }
  assert.throws(() => binding.NativeSession.create(), /expected a string/)
  assert.throws(() => binding.MockProvider.start("x"), /expected a string/)
})

test("many sessions work at the same time", async () => {
  const many = await Promise.all(Array.from({ length: 12 }, (_, i) => start([[{ text: String(i) }]])))
  await Promise.all(many.map(({ session }) => session.prompt("go")))
  const texts = await Promise.all(many.map(({ session }) => session.lastAssistantText()))
  assert.deepEqual(texts, many.map((_, i) => String(i)))
  for (const { session } of many) session.close()
})

test("another JavaScript thread has its own addon", async () => {
  const code = `
    const { parentPort } = require("node:worker_threads")
    const { MockProvider, Session } = require(${JSON.stringify(resolve(__dirname, "../dist/index.js"))})
    ;(async () => {
      const provider = await MockProvider.start(${JSON.stringify(await mkdtemp(join(tmpdir(), "kiss-worker-")))}, [[{ text: "from a worker" }]])
      const session = await Session.create({ model: "mock/mock-1", modelsFile: provider.catalogPath, noContextFiles: true })
      await session.prompt("go")
      parentPort.postMessage(await session.lastAssistantText())
      // The thread ends while a call waits.
      session.events().next()
      process.exit(0)
    })()`
  const worker = new Worker(code, { eval: true })
  const [text, code_] = await Promise.all([
    new Promise((done, fail) => worker.once("message", done).once("error", fail)),
    new Promise((done) => worker.once("exit", done)),
  ])
  assert.equal(text, "from a worker")
  assert.equal(code_, 0)
})

const program = (rest) => `
  const { MockProvider, Session } = require(${JSON.stringify(resolve(__dirname, "../dist/index.js"))})
  const { mkdtempSync } = require("node:fs")
  ;(async () => {
    const directory = mkdtempSync(${JSON.stringify(join(tmpdir(), "kiss-exit-"))})
    const provider = await MockProvider.start(directory, [[{ toolCall: { name: "bash", arguments: { command: "sleep 30" } } }]])
    const session = await Session.create({ cwd: directory, model: "mock/mock-1", modelsFile: provider.catalogPath })
    ${rest}
  })()`

test("an idle session does not keep the process alive", async () => {
  const done = await promisify(execFile)(process.execPath, ["-e", program(`console.log("idle")`)], { timeout: 10_000 })
  assert.equal(done.stdout, "idle\n")
  assert.equal(done.stderr, "")
})

test("a process can end while the library works", async () => {
  const rest = `
    const events = session.events()
    session.promptDetached("go")
    for await (const event of events) if (event.type === "tool_execution_start") break
    session.waitIdle()
    console.log("leaving")
    process.exit(0)`
  const done = await promisify(execFile)(process.execPath, ["-e", program(rest)], { timeout: 10_000 })
  assert.equal(done.stdout, "leaving\n")
  assert.equal(done.stderr, "")
})
