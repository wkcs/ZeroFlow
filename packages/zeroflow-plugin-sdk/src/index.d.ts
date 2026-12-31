// @zeroflow/plugin-sdk TypeScript 类型声明。

import type { HostContext, InboundCall } from "@zpf/plugin-sdk";

export { ZpfError } from "@zpf/plugin-sdk";

export declare const EXTENSION_INTERFACE: "zeroflow.extension/extension@1.0.0";
export declare const HOST_API_REQUIREMENT: "zeroflow.host/host-api@^1.0";

export type DisposeFn = () => void;

export type LogLevelInput = 0 | 1 | 2 | 3 | 4 | "trace" | "debug" | "info" | "warn" | "error";

export type JsonObject = Record<string, unknown>;

export interface ToolSpec {
  description: string;
  inputSchema?: JsonObject | string;
}

export interface CommandSpec {
  description: string;
  argumentHint?: string | null;
}

export interface HookOptions {
  priority?: number;
}

export interface WorkflowNodeSpec {
  displayName?: string;
  description?: string;
  inputSchema?: JsonObject | string;
  outputSchema?: JsonObject | string;
}

export interface StorageListEntry {
  key: string;
  value: unknown;
  valueJson: string;
}

export interface NotifyOptions {
  title: string;
  summary: string;
  flowId?: string | null;
  level?: string;
}

export interface LlmCompleteOptions {
  prompt: string;
  runtimeId?: string | null;
  model?: string | null;
  systemPrompt?: string | null;
}

export interface StorageClient {
  get<T = unknown>(key: string): Promise<T | null>;
  set(key: string, value: unknown): Promise<void>;
  delete(key: string): Promise<void>;
  list(prefix?: string): Promise<StorageListEntry[]>;
}

export interface SecretsClient {
  get(name: string): Promise<string | null>;
  set(name: string, value: string): Promise<void>;
}

export interface WorkspaceClient {
  readFile(workspaceId: string, relPath: string): Promise<string>;
  diff(workspaceId: string, flowId?: string | null): Promise<string>;
}

export interface FlowsClient {
  get<T = JsonObject>(flowId: string): Promise<T>;
  list<T = JsonObject[]>(workspaceId?: string | null): Promise<T>;
}

export interface LlmClient {
  complete(options: LlmCompleteOptions): Promise<string>;
}

export interface ZeroFlowContext {
  /** 原始 `@zpf/plugin-sdk` HostContext。 */
  readonly raw: HostContext;

  pluginId(): string;
  log(level: LogLevelInput, message: string): void;
  effect(disposeFn: () => void | Promise<void>): DisposeFn;
  timer(intervalMs: number, fn: () => void | Promise<void>): DisposeFn;
  config<T extends JsonObject = JsonObject>(): T;

  tool<TArgs = JsonObject, TCtx = JsonObject>(
    name: string,
    spec: ToolSpec,
    handler: (args: TArgs, execCtx: TCtx) => unknown | Promise<unknown>,
  ): DisposeFn;

  command<TCtx = JsonObject>(
    name: string,
    spec: CommandSpec,
    handler: (args: string, execCtx: TCtx) => unknown | Promise<unknown>,
  ): DisposeFn;

  hook<TPayload = JsonObject>(
    point: string,
    handler: (payload: TPayload) => TPayload | void | Promise<TPayload | void>,
  ): DisposeFn;
  hook<TPayload = JsonObject>(
    point: string,
    options: HookOptions,
    handler: (payload: TPayload) => TPayload | void | Promise<TPayload | void>,
  ): DisposeFn;

  on<TPayload = JsonObject>(
    eventPoint: string,
    handler: (payload: TPayload) => void | Promise<void>,
  ): DisposeFn;

  workflowNode<TInput = JsonObject, TCtx = JsonObject>(
    nodeType: string,
    spec: WorkflowNodeSpec,
    handler: (input: TInput, execCtx: TCtx) => unknown | Promise<unknown>,
  ): DisposeFn;

  settingsSchema(schema: JsonObject | string): DisposeFn;

  onConfigChange<TConfig extends JsonObject = JsonObject>(
    handler: (config: TConfig) => void | Promise<void>,
  ): DisposeFn;

  readonly storage: StorageClient;
  readonly secrets: SecretsClient;
  readonly workspace: WorkspaceClient;
  readonly flows: FlowsClient;
  notify(options: NotifyOptions): Promise<void>;
  readonly llm: LlmClient;
}

export type ZeroFlowPluginSetup = (ctx: ZeroFlowContext) => void | Promise<void>;

export interface ZeroFlowPluginOptions {
  setup: ZeroFlowPluginSetup;
  stop?: (ctx: ZeroFlowContext) => void | Promise<void>;
}

export interface DefinedZeroFlowPlugin {
  readonly __zpfPluginDef: true;
  init(ctx: HostContext): Promise<{
    invoke(call: InboundCall): Promise<{ payload: Uint8Array; codec: number }>;
    stop(): Promise<void>;
  }>;
}

export declare function defineZeroFlowPlugin(
  setupOrOptions: ZeroFlowPluginSetup | ZeroFlowPluginOptions,
): DefinedZeroFlowPlugin;
