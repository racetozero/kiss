// The cost of the border to the library, in microseconds: node oracle/node_bench.cjs PACKAGE_FOLDER
const { mkdtempSync } = require("node:fs")
const { tmpdir } = require("node:os")
const { join, resolve } = require("node:path")

process.env.HOME = mkdtempSync(join(tmpdir(), "kiss-home-"))
const started = performance.now()
const { MockProvider, Session } = require(resolve(process.argv[2], "dist/index.js"))
const loaded = performance.now() - started

async function measure(name, rounds, use) {
  const times = []
  for (let round = 0; round < rounds; round += 1) {
    const before = performance.now()
    await use()
    times.push((performance.now() - before) * 1000)
  }
  times.sort((a, b) => a - b)
  const [median, high] = [times[rounds >> 1], times[Math.floor(rounds * 0.95)]]
  console.log(`${name.padEnd(32)} median ${median.toFixed(1).padStart(9)}  p95 ${high.toFixed(1).padStart(9)}`)
}

async function main() {
  console.log(`${"load".padEnd(32)} once   ${(loaded * 1000).toFixed(1).padStart(9)}`)
  const folder = mkdtempSync(join(tmpdir(), "kiss-bench-"))
  const provider = await MockProvider.start(folder, [[{ text: "x".repeat(400) }]])
  const create = () => Session.create({ cwd: folder, model: "mock/mock-1", modelsFile: provider.catalogPath, noContextFiles: true })
  await measure("create", 30, create)
  const session = await create()
  await measure("ping", 5000, () => session.ping())
  await measure("state", 3000, () => session.state())
  await measure("32 pings at once", 300, () => Promise.all(Array.from({ length: 32 }, () => session.ping())))
  await measure("all models", 30, () => session.availableModels())
  await measure("bash true", 50, () => session.bash("true"))
  const events = session.events()
  await measure("prompt with its events", 200, async () => {
    const pending = session.prompt("go")
    while ((await events.next()).value.type !== "agent_settled");
    await pending
  })
  console.log(`${"peak memory in MB".padEnd(32)} ${(process.resourceUsage().maxRSS / 1024).toFixed(1).padStart(16)}`)
  provider.stop()
  process.exit(0)
}
main()
