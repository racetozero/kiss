// Runs the same connections with the Rust build and the Blood build of the browser RPC client and
// compares what the page and the server see:
//
//   deno run --allow-net --allow-read oracle/wasm_client_check.ts ../crates/kiss-wasm/pkg bindings/wasm/pkg
// deno-lint-ignore-file no-explicit-any

const folders = Deno.args
if (folders.length !== 2) throw new Error("usage: wasm_client_check.ts RUST_PKG BLOOD_PKG")

type Log = (...values: unknown[]) => void
type Answer = (socket: WebSocket, line: string) => void

const tick = (ms: number) => new Promise((done) => setTimeout(done, ms))

async function withServer(answer: Answer, use: (url: string) => Promise<void>, log: Log) {
  const server = Deno.serve({ hostname: "127.0.0.1", port: 0, onListen: () => {} }, (request) => {
    const { socket, response } = Deno.upgradeWebSocket(request)
    socket.onmessage = (message) => {
      log("server", String(message.data))
      answer(socket, String(message.data))
    }
    return response
  })
  try {
    await use(`ws://127.0.0.1:${(server.addr as Deno.NetAddr).port}`)
  } finally {
    await server.shutdown()
  }
}

const commands = [
  { type: "ping" },
  { type: "prompt", message: "hé   \"x\"", images: [{ data: "AA", mimeType: "image/png" }], streamingBehavior: "steer" },
  { type: "steer", message: "m" },
  { type: "set_model", provider: "p", modelId: "m", extra: 1 },
  { type: "get_entries", since: null },
  { type: "get_entries" },
  { type: "set_steering_mode", mode: "all" },
  { type: "set_auto_retry", enabled: false },
  { type: "bash", command: "ls" },
  { type: "fork", entryId: "e" },
]
const wrong = [
  { type: "teleport" },
  {},
  { type: "prompt" },
  { type: "bash" },
  { type: "set_steering_mode", mode: "never" },
]

const connections: Record<string, (KissClient: any, log: Log) => Promise<void>> = {
  "commands and answers": (KissClient, log) =>
    withServer(
      (socket, line) => {
        const { id, type } = JSON.parse(line)
        socket.send(JSON.stringify({ type: "response", id, command: type, success: true, data: { a: [1, 2.5, null, "é"], big: 9007199254740991 }, extra: 1 }))
      },
      async (url) => {
        const client = await KissClient.connect(url)
        for (const command of commands) log("answer", await client.execute(command))
        for (const command of wrong) log("refused", await client.execute(command).catch(String))
        log("answer", await client.prompt("hi"))
        log("answer", await client.abort())
        log("answer", await client.sessionStats())
        client.close()
        log("closed", await client.execute({ type: "ping" }).catch(String))
        client.onEvent(() => {})
        client.close()
      },
      log,
    ),
  "failures, events and nonsense": (KissClient, log) =>
    withServer(
      (socket, line) => {
        const { id, type } = JSON.parse(line)
        for (const text of [
          "",
          "{",
          "5",
          "{}",
          '{"type":"response"}',
          '{"type":"response","id":"c99","command":"x","success":true}',
          '{"type":"response","command":"x","success":true}',
          '{"type":"agent_start","deep":{"x":[1,null,"\\u2028"]}}',
          JSON.stringify({ type: "response", id, command: type, success: false, error: type === "ping" ? "told" : undefined }),
        ]) socket.send(text)
        socket.send(new Uint8Array([1, 2, 3]))
      },
      async (url) => {
        const client = await KissClient.connect(url)
        client.onEvent((event: unknown) => {
          log("event", event)
          throw new Error("a broken callback")
        })
        log("failed", await client.execute({ type: "ping" }).catch(String))
        log("failed", await client.execute({ type: "get_state" }).catch(String))
        await tick(20)
        client.clearEventHandler()
        log("failed", await client.execute({ type: "ping" }).catch(String))
        await tick(20)
        client.close()
      },
      log,
    ),
  "the server ends": (KissClient, log) =>
    withServer(
      (socket, line) => {
        // After the last command only: Deno reports a close while data arrives in different ways.
        const { type } = JSON.parse(line)
        if (type === "ping") socket.close(4001, "enough")
        if (type === "abort") socket.close(4002)
      },
      async (url) => {
        for (const type of ["ping", "abort"]) {
          const client = await KissClient.connect(url)
          const both = [client.execute({ type: "get_state" }), client.execute({ type })]
          log("ended", ...(await Promise.all(both.map((pending) => pending.catch(String)))))
          log("later", await client.execute({ type: "ping" }).catch(String))
        }
      },
      log,
    ),
}

async function record(KissClient: any, connection: (KissClient: any, log: Log) => Promise<void>) {
  const lines: string[] = []
  const log: Log = (...values) => {
    lines.push(values.map((value) => (typeof value === "string" ? value : JSON.stringify(value))).join(" "))
  }
  const complain = console.error
  console.error = (...values) => log("console", ...values.map(String))
  try {
    await connection(KissClient, log)
  } catch (error) {
    log("failed", String(error))
  } finally {
    console.error = complain
  }
  return lines
}

async function load(folder: string) {
  const module = await import(`file://${Deno.cwd()}/${folder}/kiss_wasm.js`)
  await module.default({ module_or_path: await Deno.readFile(`${folder}/kiss_wasm_bg.wasm`) })
  return module.KissClient
}

const [rust, blood] = [await load(folders[0]), await load(folders[1])]
let differences = 0
let count = 0
for (const [name, connection] of Object.entries(connections)) {
  const [expected, actual] = [await record(rust, connection), await record(blood, connection)]
  count += expected.length
  for (let line = 0; line < Math.max(expected.length, actual.length); line += 1) {
    if (expected[line] === actual[line]) continue
    differences += 1
    console.log(`${name}: line ${line}\n  rust:  ${expected[line]}\n  blood: ${actual[line]}`)
  }
}
console.log(`${Object.keys(connections).length} connections, ${count} lines, ${differences} differences`)
Deno.exit(differences === 0 ? 0 : 1)
