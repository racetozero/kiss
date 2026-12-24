/* @ts-self-types="./kiss_core_wasm.d.ts" */

// The border between a page and the agent loop in kiss_core_wasm_bg.wasm.
//
// The loop waits for the page in one import, kiss_wait. Asyncify, a pass of wasm-opt, lets it stop
// there: the module copies its stack into a buffer and returns, and the next call of kiss_run puts
// the stack back. Every agent has an instance of its own, so a stopped loop never meets another one.

const encoder = new TextEncoder()
const decoder = new TextDecoder("utf-8", { ignoreBOM: true })

// What a message to the loop is. blood/bindings/core-wasm/page.blood has the same numbers.
const STREAM_EVENT = 0
const RESPONSE = 1
const MODEL_FAILED = 2
const CANCELLED = 3
const TOOL_UPDATE = 4
const TOOL_RESULT = 5
const TOOL_FAILED = 6

// The operations of kiss_call, as in kernel.blood.
const REGISTER_TOOL = 0
const STEER = 1
const FOLLOW_UP = 2
const SET_MODEL = 3
const SET_LEVEL = 4
const MESSAGES = 5
const CLEAR = 6
const STATE = 7
const CHECKPOINT = 8
const ABORT = 9
const CLOSE = 10
const PROMPT = 11
const PROMPT_WITH_EVENTS = 12

const MAX_MODEL_RESPONSE_BYTES = 4 * 1024 * 1024
const MAX_ERROR_CHARS = 8 * 1024
// Room for the stack of a stopped loop. It needs less than a tenth of it.
const STACK_BYTES = 64 * 1024

let wasmModule
let firstInstance

/** JSON for the module. A lone half of a surrogate pair is no text and becomes U+FFFD. */
function toJson(value) {
  const json = JSON.stringify(value) ?? "null"
  if (!json.includes("\\ud")) return json
  return json.replace(/\\(\\|ud[89a-f][0-9a-f]{2})/g, (found) => (found === "\\\\" ? found : "\\ufffd"))
}

function describe(prefix, error) {
  const detail = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  return detail === "" ? prefix : `${prefix}: ${[...detail.slice(0, 2 * MAX_ERROR_CHARS)].slice(0, MAX_ERROR_CHARS).join("")}`
}

/** One WebAssembly instance and the strings that go in and out of it. */
class Instance {
  /** The agent that uses this instance. */
  agent = null
  reply = new Uint8Array()

  constructor(module) {
    const text = (pointer, length) => decoder.decode(this.bytes(pointer, length))
    this.exports = new WebAssembly.Instance(module, {
      env: {
        kiss_reply: (pointer, length) => {
          this.reply = this.bytes(pointer, length).slice()
        },
        kiss_event: (pointer, length) => this.agent.publish(JSON.parse(text(pointer, length))),
        kiss_request: (pointer, length) => this.agent.askModel(JSON.parse(text(pointer, length))),
        kiss_tool: (index, id, idLength, name, nameLength, args, argsLength) =>
          this.agent.startTool(index, text(id, idLength), text(name, nameLength), text(args, argsLength)),
        kiss_wait: () => this.agent.wait(),
        kiss_index: () => this.agent.message.index,
        kiss_size: () => this.agent.message.bytes.length,
        kiss_take: (pointer, length) => this.bytes(pointer, length).set(this.agent.message.bytes),
        kiss_complain: (pointer, length) => console.error(text(pointer, length)),
        kiss_now: () => Date.now(),
      },
    }).exports
    this.exports.__wasm_call_ctors?.()
  }

  // The memory can grow, which ends every older view.
  bytes(pointer, length) {
    return new Uint8Array(this.exports.memory.buffer, pointer >>> 0, length >>> 0)
  }

  /** Calls `use` with the address and the length of a copy of each input. */
  lend(inputs, use) {
    const lent = inputs.map((input) => {
      if (input.length === 0) return [0, 0]
      const pointer = this.exports.blood_alloc(input.length, 16) >>> 0
      if (pointer === 0) throw new Error("KISS_LIMIT: the page has no memory for this input")
      this.bytes(pointer, input.length).set(input)
      return [pointer, input.length]
    })
    try {
      return use(...lent.flat())
    } finally {
      for (const [pointer, length] of lent) if (length > 0) this.exports.blood_free(pointer, length)
    }
  }

  answer() {
    return decoder.decode(this.reply)
  }
}

/** The part of an agent that the module calls, and the prompt that runs. */
class Host {
  /** What the module reads now, set by `wait`. */
  message = null
  tools = new Map()
  #instance
  #handle
  #provider
  #stack
  #queue = []
  #work = new Set()
  #onEvent = null
  #settle = null
  #isStopped = false
  #isScheduled = false
  /** The prompt that runs was aborted. */
  #isCancelled = false
  #fault = null

  constructor(instance, handle, provider) {
    this.#instance = instance
    this.#handle = handle
    this.#provider = provider
    instance.agent = this
  }

  call(op, input = "") {
    if (this.#fault) throw this.#fault
    const text = typeof input === "string" ? encoder.encode(input) : input
    const done = this.#instance.lend([text], (pointer, length) =>
      this.#instance.exports.kiss_call(this.#handle, op, pointer, length),
    )
    if (done !== 1) throw new Error(this.#instance.answer())
    return this.#instance.reply
  }

  read(op) {
    return JSON.parse(decoder.decode(this.call(op)))
  }

  run(input, onEvent) {
    this.call(onEvent ? PROMPT_WITH_EVENTS : PROMPT, toJson(input))
    this.#onEvent = onEvent ?? null
    this.#isCancelled = false
    return new Promise((resolve, reject) => {
      this.#settle = { resolve, reject }
      queueMicrotask(() => this.#step())
    })
  }

  /** Starts or continues the loop. It returns when the loop waits or ends. */
  #step() {
    const { exports } = this.#instance
    try {
      if (this.#isStopped) exports.asyncify_start_rewind(this.#stack)
      exports.kiss_run(this.#handle)
      if (exports.asyncify_get_state() === 1) {
        exports.asyncify_stop_unwind()
        this.#isStopped = true
        return
      }
    } catch (error) {
      // The module cannot go on after a trap.
      this.#fault = new Error(`KISS_INTERNAL: the agent stopped at an internal fault (${error}). Create a new agent`)
      this.#cancelWork()
      this.#finish()?.reject(this.#fault)
      return
    }
    this.#finish()?.resolve(JSON.parse(this.#instance.answer()))
  }

  #finish() {
    const settle = this.#settle
    this.#settle = null
    this.#onEvent = null
    this.#queue = []
    return settle
  }

  /** The import kiss_wait: it runs once to stop the loop, and again when the loop goes on. */
  wait() {
    const { exports } = this.#instance
    if (this.#isStopped) {
      exports.asyncify_stop_rewind()
      this.#isStopped = false
    }
    if (this.#queue.length > 0) {
      this.message = this.#queue.shift()
      return this.message.kind
    }
    this.#stack ??= exports.blood_alloc(STACK_BYTES, 16) >>> 0
    // Asyncify keeps the next free address and the end in the first two words.
    new Uint32Array(exports.memory.buffer, this.#stack, 2).set([this.#stack + 8, this.#stack + STACK_BYTES])
    exports.asyncify_start_unwind(this.#stack)
    return 0
  }

  #push(kind, index, text) {
    this.#queue.push({ kind, index, bytes: encoder.encode(text) })
    // The page sees the output of a tool before onUpdate returns, unless the loop runs right now.
    if (kind === TOOL_UPDATE && this.#isStopped) return this.#step()
    if (this.#isScheduled) return
    this.#isScheduled = true
    queueMicrotask(() => {
      this.#isScheduled = false
      if (this.#isStopped && this.#queue.length > 0) this.#step()
    })
  }

  publish(event) {
    try {
      this.#onEvent?.(event)
    } catch (error) {
      console.error("KISS event callback failed", error)
    }
  }

  /** Work of the page that the loop waits for. Only its first end counts. */
  #begin(cancelled, index, text) {
    const controller = new AbortController()
    const work = {
      signal: controller.signal,
      end: (kind, result) => {
        if (this.#work.delete(work)) this.#push(kind, index, result)
      },
      cancel: () => {
        controller.abort()
        work.end(cancelled, text)
      },
      abortOnly: () => controller.abort(),
    }
    this.#work.add(work)
    return work
  }

  #cancelWork() {
    this.#isCancelled = true
    for (const work of [...this.#work]) work.cancel()
  }

  askModel(request) {
    const work = this.#begin(CANCELLED, 0, "")
    this.#callModel(work, request)
    if (this.#isCancelled) work.cancel()
  }

  #callModel(work, request) {
    if (!this.#provider) return work.end(MODEL_FAILED, "KISS_CLOSED: model provider was released")
    let streamed = 0
    const emit = (event) => {
      let json
      try {
        json = toJson(event)
      } catch (error) {
        console.error(describe("invalid KISS model stream event", error))
        return
      }
      streamed += json.length
      if (streamed > MAX_MODEL_RESPONSE_BYTES) return work.abortOnly()
      if (this.#work.has(work)) this.#push(STREAM_EVENT, 0, json)
    }
    let returned
    try {
      returned = this.#provider(request, emit, work.signal)
    } catch (error) {
      return work.end(MODEL_FAILED, describe("model provider threw", error))
    }
    Promise.resolve(returned).then(
      (response) => {
        if (streamed > MAX_MODEL_RESPONSE_BYTES) {
          return work.end(MODEL_FAILED, `KISS_LIMIT: model stream exceeds ${MAX_MODEL_RESPONSE_BYTES} bytes`)
        }
        try {
          work.end(RESPONSE, toJson(response))
        } catch (error) {
          work.end(MODEL_FAILED, describe("KISS_HOST_RESPONSE", error))
        }
      },
      (error) => work.end(MODEL_FAILED, describe("model provider rejected", error)),
    )
  }

  startTool(index, toolCallId, name, args) {
    const work = this.#begin(TOOL_FAILED, index, "Operation aborted")
    // The calls of a batch start after the loop has announced all of them.
    queueMicrotask(() => {
      const execute = this.tools.get(name)
      if (!execute) return work.end(TOOL_FAILED, "KISS_CLOSED: tool callback was released")
      const onUpdate = (partial) => {
        try {
          if (this.#work.has(work)) this.#push(TOOL_UPDATE, index, toJson(partial))
        } catch (error) {
          console.error(describe("invalid KISS tool update", error))
        }
      }
      let returned
      try {
        returned = execute(JSON.parse(args), { toolCallId, signal: work.signal, onUpdate })
      } catch (error) {
        return work.end(TOOL_FAILED, describe("tool callback threw", error))
      }
      Promise.resolve(returned).then(
        (result) => {
          try {
            work.end(TOOL_RESULT, toJson(result))
          } catch (error) {
            work.end(TOOL_FAILED, describe("KISS_HOST_RESPONSE", error))
          }
        },
        (error) => work.end(TOOL_FAILED, describe("tool callback rejected", error)),
      )
    })
  }

  abort() {
    if (this.#fault) return
    this.call(ABORT)
    this.#cancelWork()
  }

  close() {
    this.#provider = null
    this.tools.clear()
    if (this.#fault) return
    this.call(CLOSE)
    this.#cancelWork()
  }
}

/** One in-browser KISS conversation and agent loop. */
export class KissAgent {
  #host

  constructor(host) {
    if (!(host instanceof Host)) throw new Error("KISS_INVALID_OPTIONS: use KissAgent.create(options, modelProvider)")
    this.#host = host
  }

  /** Create an agent around an explicit host model provider. */
  static create(options, modelProvider) {
    if (wasmModule === undefined) throw new Error("KISS_NOT_READY: await init() before KissAgent.create()")
    // The checkpoint can be large, so it goes in as bytes and not as JSON.
    const { checkpoint, ...rest } = options ?? {}
    let saved
    try {
      saved = checkpoint == null ? new Uint8Array() : Uint8Array.from(checkpoint)
    } catch (error) {
      throw new Error(describe("KISS_INVALID_OPTIONS", error))
    }
    if (checkpoint != null && saved.length === 0) {
      throw new Error("KISS_CHECKPOINT: EOF while parsing a value at line 1 column 0")
    }
    const text = encoder.encode(toJson(options !== null && typeof options === "object" ? rest : options))
    const instance = firstInstance.agent ? new Instance(wasmModule) : firstInstance
    const handle = instance.lend([text, saved], instance.exports.kiss_create)
    if (handle === 0n) throw new Error(instance.answer())
    return new KissAgent(new Host(instance, handle, modelProvider))
  }

  /** Register an explicitly host-provided tool capability. */
  registerTool(definition, execute) {
    this.#host.call(REGISTER_TOOL, toJson(definition))
    this.#host.tools.set(definition.name, execute)
  }

  /** Add a user message after the active model turn and before its next turn. */
  steer(input) {
    this.#host.call(STEER, toJson(input))
  }

  /** Add a user message after the active run would otherwise settle. */
  followUp(input) {
    this.#host.call(FOLLOW_UP, toJson(input))
  }

  /** Replace the selected model while idle. The host provider is unchanged. */
  setModel(model) {
    this.#host.call(SET_MODEL, toJson(model))
  }

  /** Change reasoning effort while idle. */
  setThinkingLevel(level) {
    this.#host.call(SET_LEVEL, toJson(level))
  }

  /** Return the retained KISS messages. */
  messages() {
    return this.#host.read(MESSAGES)
  }

  /** Clear conversation history while retaining model and tools. */
  clearHistory() {
    this.#host.call(CLEAR)
  }

  /** Run a prompt through the in-WASM model/tool loop. */
  prompt(input, onEvent) {
    try {
      return this.#host.run(input, onEvent)
    } catch (error) {
      return Promise.reject(error)
    }
  }

  /** Abort the active model/tool callback and agent loop. */
  abort() {
    this.#host.abort()
  }

  /** Return an immediate snapshot of browser-agent state. */
  state() {
    return this.#host.read(STATE)
  }

  /** Serialize bounded, versioned conversation history. */
  checkpoint() {
    return this.#host.call(CHECKPOINT)
  }

  /** Idempotently abort and release every host capability. */
  close() {
    this.#host.close()
  }

  /** The same as close(). The memory goes away with the last reference to the agent. */
  free() {
    this.#host.close()
  }
}
if (Symbol.dispose) KissAgent.prototype[Symbol.dispose] = KissAgent.prototype.free

function finishInit(module) {
  wasmModule = module
  firstInstance = new Instance(module)
  return firstInstance.exports
}

/** Unwraps `{ module: ... }`, the argument that wasm-bindgen prefers. */
function unwrap(argument, key) {
  if (argument !== undefined && Object.getPrototypeOf(argument) === Object.prototype) return argument[key]
  return argument
}

export function initSync(argument) {
  if (firstInstance) return firstInstance.exports
  const source = unwrap(argument, "module")
  return finishInit(source instanceof WebAssembly.Module ? source : new WebAssembly.Module(source))
}

async function compile(source) {
  if (source instanceof WebAssembly.Module) return source
  if (typeof Response !== "function" || !(source instanceof Response)) return WebAssembly.compile(source)
  if (!source.ok) {
    throw new Error(`failed to fetch Wasm: ${source.status} ${source.statusText} fetching '${source.url}'`)
  }
  // The fast way needs a server that names the type of the file.
  if (typeof WebAssembly.compileStreaming === "function" && source.headers.get("Content-Type") === "application/wasm") {
    return WebAssembly.compileStreaming(source)
  }
  return WebAssembly.compile(await source.arrayBuffer())
}

export default async function init(argument) {
  if (firstInstance) return firstInstance.exports
  let source = unwrap(argument, "module_or_path")
  source ??= new URL("kiss_core_wasm_bg.wasm", import.meta.url)
  if (
    typeof source === "string" ||
    (typeof Request === "function" && source instanceof Request) ||
    (typeof URL === "function" && source instanceof URL)
  ) {
    source = fetch(source)
  }
  const module = await compile(await source)
  return firstInstance ? firstInstance.exports : finishInit(module)
}
