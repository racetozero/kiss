// What the loaders of both browser packages share: text and JSON for a Blood module, and the
// functions `init` and `initSync` with the contract of wasm-bindgen. build-wasm.mjs puts it into each
// loader, so a package has one JavaScript file.

export const encoder = new TextEncoder()
export const decoder = new TextDecoder("utf-8", { ignoreBOM: true })

/** JSON for the module. A lone half of a surrogate pair is no text and becomes U+FFFD. */
export function toJson(value) {
  const json = JSON.stringify(value) ?? "null"
  if (!json.includes("\\ud")) return json
  return json.replace(/\\(\\|ud[89a-f][0-9a-f]{2})/g, (found) => (found === "\\\\" ? found : "\\ufffd"))
}

/** One WebAssembly instance and the strings that go in and out of it. */
export class Instance {
  /** What the last export answered. */
  reply = new Uint8Array()

  constructor(module, imports) {
    const kiss_reply = (pointer, length) => {
      this.reply = this.bytes(pointer, length).slice()
    }
    this.exports = new WebAssembly.Instance(module, { env: { kiss_reply, ...imports(this) } }).exports
    this.exports.__wasm_call_ctors?.()
  }

  // The memory can grow, which ends every older view.
  bytes(pointer, length) {
    return new Uint8Array(this.exports.memory.buffer, pointer >>> 0, length >>> 0)
  }

  text(pointer, length) {
    return decoder.decode(this.bytes(pointer, length))
  }

  answer() {
    return decoder.decode(this.reply)
  }

  /** Calls `use` with the address and the length of a copy of each input. */
  lend(inputs, use) {
    const lent = inputs.map((input) => {
      const bytes = typeof input === "string" ? encoder.encode(input) : input
      if (bytes.length === 0) return [0, 0]
      const pointer = this.exports.blood_alloc(bytes.length, 16) >>> 0
      if (pointer === 0) throw new Error("KISS_LIMIT: the page has no memory for this input")
      this.bytes(pointer, bytes.length).set(bytes)
      return [pointer, bytes.length]
    })
    try {
      return use(...lent.flat())
    } finally {
      for (const [pointer, length] of lent) if (length > 0) this.exports.blood_free(pointer, length)
    }
  }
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

/** wasm-bindgen prefers an object with one member as the argument. */
function unwrap(argument, key) {
  if (argument !== undefined && Object.getPrototypeOf(argument) === Object.prototype) return argument[key]
  return argument
}

/** Loads the module at `file` once. `imports` gets an instance and gives its import functions. */
export class Loader {
  module
  /** Made by the first `init`, which answers its exports. */
  first
  #file
  #imports

  constructor(file, imports) {
    this.#file = file
    this.#imports = imports
  }

  instance() {
    return new Instance(this.module, this.#imports)
  }

  #finish(module) {
    if (!this.first) {
      this.module = module
      this.first = this.instance()
    }
    return this.first.exports
  }

  initSync = (argument) => {
    if (this.first) return this.first.exports
    const source = unwrap(argument, "module")
    return this.#finish(source instanceof WebAssembly.Module ? source : new WebAssembly.Module(source))
  }

  init = async (argument) => {
    if (this.first) return this.first.exports
    let source = unwrap(argument, "module_or_path") ?? this.#file()
    if (
      typeof source === "string" ||
      (typeof Request === "function" && source instanceof Request) ||
      (typeof URL === "function" && source instanceof URL)
    ) {
      source = fetch(source)
    }
    return this.#finish(await compile(await source))
  }
}
