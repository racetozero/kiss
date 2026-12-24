/**
 * A connection to one native KISS RPC session.
 */
export class KissClient {
  private constructor()
  free(): void
  [Symbol.dispose](): void
  /**
   * Cancel the current operation.
   */
  abort(): Promise<any>
  /**
   * Stop delivering events to the current callback.
   */
  clearEventHandler(): void
  /**
   * Close the WebSocket. Every pending command promise rejects.
   */
  close(): void
  /**
   * Connect to an RPC WebSocket, resolving only once it is open.
   *
   * Start the other side with, for example:
   * `kiss --mode rpc --rpc-listen 127.0.0.1:9944 --no-session`.
   */
  static connect(url: string): Promise<any>
  /**
   * Run one protocol command. `command` is a plain JavaScript object and the
   * promise resolves to the plain response object with the matching id.
   */
  execute(command: any): Promise<any>
  /**
   * Receive event objects. The callback is invoked once per event and never
   * for command responses.
   */
  onEvent(callback: Function): void
  /**
   * Send a prompt. The promise resolves when the native agent accepts it;
   * listen for `agent_settled` to know the whole run has finished.
   */
  prompt(message: string): Promise<any>
  /**
   * Return message counts, token usage, cache reads and writes, cost, and context use.
   */
  sessionStats(): Promise<any>
}

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module

export interface InitOutput {
  readonly memory: WebAssembly.Memory
}

export type SyncInitInput = BufferSource | WebAssembly.Module

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, compiles it directly.
 */
export default function init(
  module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>,
): Promise<InitOutput>
