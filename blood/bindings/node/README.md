# kiss-agent-sdk

A native N-API TypeScript SDK for the KISS coding agent. It runs on Node.js,
Bun, and Deno's Node-compatibility layer.

```ts
import { Session } from "kiss-agent-sdk"

const session = await Session.create({ tools: ["read", "bash"] })
const events = session.events()
session.promptDetached("List the files here")
for await (const event of events) {
  if (event.type === "message_update" && event.assistantMessageEvent.type === "text_delta") {
    process.stdout.write(event.assistantMessageEvent.delta ?? "")
  }
  if (event.type === "agent_settled") break
}
session.close()
```

Bun loads the same package directly. Deno requires permissions for the native
addon and for whichever tools you enable:

```sh
deno run --allow-ffi --allow-read --allow-write --allow-run --allow-net app.ts
```

Build and test it with Blood, Clang and Bun:

```sh
cd blood/bindings/node
bun install
bun run build
bun run test
bun run test:deno
bun test test/end-to-end.test.cjs   # with HOME set to an empty folder
```

Bun does not hand `process.env.HOME` to native code, so its tests need the empty
home from outside; `test/home.mjs` sets it for Node and Deno.

A call that waits runs on a thread of its own, so the event loop never waits. An
internal fault of the library rejects the call with an `Error` and ends its
session, and the process and its other sessions go on. Running out of stack or
memory still ends the process.

See `docs/sdk.md` and `docs/rpc.md` in the repository for the complete API.
