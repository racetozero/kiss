/**
 * One in-browser KISS conversation and agent loop.
 */
export class KissAgent {
  private constructor()
  free(): void
  [Symbol.dispose](): void
  /**
   * Abort the active model/tool callback and agent loop.
   */
  abort(): void
  /**
   * Serialize bounded, versioned conversation history.
   */
  checkpoint(): Uint8Array
  /**
   * Clear conversation history while retaining model and tools.
   */
  clearHistory(): void
  /**
   * Idempotently abort and release every host capability.
   */
  close(): void
  /**
   * Create an agent around an explicit host model provider.
   */
  static create(options: any, model_provider: Function): KissAgent
  /**
   * Add a user message after the active run would otherwise settle.
   */
  followUp(input: any): void
  /**
   * Return the retained KISS messages.
   */
  messages(): any
  /**
   * Run a prompt through the in-WASM model/tool loop.
   */
  prompt(input: any, on_event?: Function | null): Promise<any>
  /**
   * Register an explicitly host-provided tool capability.
   */
  registerTool(definition: any, execute: Function): void
  /**
   * Replace the selected model while idle. The host provider is unchanged.
   */
  setModel(model: any): void
  /**
   * Change reasoning effort while idle.
   */
  setThinkingLevel(level: any): void
  /**
   * Return an immediate snapshot of browser-agent state.
   */
  state(): any
  /**
   * Add a user message after the active model turn and before its next turn.
   */
  steer(input: any): void
}

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module

export interface InitOutput {
  /** The memory of the first agent. Every agent has its own. */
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
