// A browser client for `kiss --mode rpc --rpc-listen`. The protocol is in kiss_wasm_bg.wasm: it
// checks the commands and reads the answers. This file holds the socket and the promises.
import { Loader, toJson } from "../../scripts/module.js"

const loader = new Loader(() => new URL("kiss_wasm_bg.wasm", import.meta.url), () => ({}))

const CLOSED = "The connection is closed. Connect to KISS again before you send a command."

// The results of kiss_decode.
const EVENT = 1
const RESPONSE = 2

/** The connection. Only the socket and the client know it, so that a lost client can go away. */
class Connection {
  isOpen = false
  onEvent = null
  #socket
  #nextId = 1
  #pending = new Map()
  #rejectOpen

  constructor(url, opened, failed) {
    this.#rejectOpen = failed
    this.#socket = new WebSocket(url)
    this.#socket.binaryType = "arraybuffer"
    this.#socket.onopen = () => {
      if (!this.#rejectOpen) return
      this.#rejectOpen = null
      this.isOpen = true
      opened()
    }
    this.#socket.onerror = (event) => this.end(event.message || "WebSocket connection failed")
    this.#socket.onclose = (event) => this.end(event.reason || `KISS WebSocket closed with code ${event.code}`)
    this.#socket.onmessage = (event) => {
      if (this.isOpen && typeof event.data === "string") this.#read(event.data)
    }
  }

  #read(line) {
    const kind = loader.first.lend([line], loader.first.exports.kiss_decode)
    if (kind !== EVENT && kind !== RESPONSE) {
      return console.error(`invalid KISS RPC message: ${loader.first.answer()}`)
    }
    const message = JSON.parse(loader.first.answer())
    if (kind === EVENT) {
      try {
        this.onEvent?.(message)
      } catch {
        // A broken callback must not stop the connection.
      }
      return
    }
    const waiting = this.#pending.get(message.id)
    this.#pending.delete(message.id)
    if (message.success) waiting?.resolve(message)
    else waiting?.reject(new Error(message.error ?? "KISS command failed"))
  }

  execute(command) {
    const id = `c${this.#nextId}`
    if (loader.first.lend([id, toJson(command)], loader.first.exports.kiss_encode) !== 1) {
      throw new Error(loader.first.answer())
    }
    if (!this.isOpen || this.#socket.readyState !== WebSocket.OPEN) {
      this.end(CLOSED)
      throw new Error(CLOSED)
    }
    this.#nextId += 1
    this.#socket.send(loader.first.answer())
    return new Promise((resolve, reject) => this.#pending.set(id, { resolve, reject }))
  }

  /** Fails everything that waits. The first reason counts. */
  end(reason) {
    const waiting = [...this.#pending.values()]
    this.#pending.clear()
    this.isOpen = false
    this.onEvent = null
    this.#rejectOpen?.(new Error(reason))
    this.#rejectOpen = null
    for (const { reject } of waiting) reject(new Error(reason))
  }

  close(reason) {
    this.end(reason)
    this.#socket.close()
  }
}

const lost = new FinalizationRegistry((connection) => connection.close("The client was freed."))

/** A connection to one native KISS RPC session. */
export class KissClient {
  #connection

  constructor(connection) {
    if (!(connection instanceof Connection)) throw new Error("Use KissClient.connect(url) to make a client.")
    this.#connection = connection
    lost.register(this, connection)
  }

  /**
   * Connect to an RPC WebSocket, resolving only once it is open.
   *
   * Start the other side with, for example:
   * `kiss --mode rpc --rpc-listen 127.0.0.1:9944 --no-session`.
   */
  static connect(url) {
    return new Promise((resolve, reject) => {
      if (!loader.first) throw new Error("Await init() before KissClient.connect(url).")
      const connection = new Connection(url, () => resolve(new KissClient(connection)), reject)
    })
  }

  /**
   * Run one protocol command. `command` is a plain JavaScript object and the
   * promise resolves to the plain response object with the matching id.
   */
  async execute(command) {
    return this.#connection.execute(command)
  }

  /**
   * Send a prompt. The promise resolves when the native agent accepts it;
   * listen for `agent_settled` to know the whole run has finished.
   */
  prompt(message) {
    return this.execute({ type: "prompt", message })
  }

  /** Cancel the current operation. */
  abort() {
    return this.execute({ type: "abort" })
  }

  /** Return message counts, token usage, cache reads and writes, cost, and context use. */
  sessionStats() {
    return this.execute({ type: "get_session_stats" })
  }

  /**
   * Receive event objects. The callback is invoked once per event and never
   * for command responses.
   */
  onEvent(callback) {
    if (this.#connection.isOpen) this.#connection.onEvent = callback
  }

  /** Stop delivering events to the current callback. */
  clearEventHandler() {
    this.#connection.onEvent = null
  }

  /** Close the WebSocket. Every pending command promise rejects. */
  close() {
    this.#connection.close("The connection was closed. Connect to KISS again before you send a command.")
  }

  /** Close the WebSocket and give the client up. */
  free() {
    this.#connection.close("The client was freed. Connect to KISS again before you send a command.")
  }
}
if (Symbol.dispose) KissClient.prototype[Symbol.dispose] = KissClient.prototype.free

export const initSync = loader.initSync
export default loader.init
