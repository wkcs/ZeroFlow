// @zeroflow/plugin-sdk TypeScript 类型声明。

import type { HostContext, InboundCall } from "@zpf/plugin-sdk";

export { ZpfError } from "@zpf/plugin-sdk";

export declare const EXTENSION_INTERFACE: "zeroflow.extension/extension@1.0.0";
export declare const UI_PROVIDER_INTERFACE: "zeroflow.ui/ui-provider@1.0.0";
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

/** UI 扩展渲染层级：L1 声明式原生组件 vs L2 隔离 iframe 微前端。 */
export type UiLayer = "declarative" | "iframe";

/** UI 扩展插槽位置。 */
export type UiSlotKind =
  | "sidebar"
  | "drawer-tab"
  | "node-inspector"
  | "statusbar-item"
  | "message-card"
  | "node-summary";

/** L1 声明式 UI 结构化描述文档（前端映射为原生 components/ui 组件，零 HTML 注入）。 */
export interface DeclarativeUiDocument extends JsonObject {
  version?: number;
  title?: string;
  subtitle?: string;
  blocks?: JsonObject[];
}

/** UI 插槽处理回调集合。 */
export interface UiSlotHandlers<TCtx = JsonObject, TPayload = JsonObject> {
  render?: (
    ctx: TCtx,
  ) => DeclarativeUiDocument | JsonObject | string | Promise<DeclarativeUiDocument | JsonObject | string>;
  onAction?: (
    actionId: string,
    payload: TPayload,
    ctx: TCtx,
  ) => unknown | Promise<unknown>;
}

/** UI 插槽声明规范（支持将 `render` / `onAction` 直接内联或在第三个参数 `handlers` 中传入）。 */
export interface UiSlotSpec<TCtx = JsonObject, TPayload = JsonObject>
  extends UiSlotHandlers<TCtx, TPayload> {
  kind: UiSlotKind;
  layer?: UiLayer;
  title: string;
  icon?: string | null;
  /** 仅 `iframe` 层级必填：相对插件根目录的 `ui/` 内 HTML 入口路径（如 `ui/dist/index.html`）。 */
  entry?: string | null;
  /** `entry` 的显式别名，优先于 `entry`。 */
  entryRelPath?: string | null;
  /** 同插槽位内的升序排序权重，默认 100。 */
  order?: number;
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

  uiSlot<TCtx = JsonObject, TPayload = JsonObject>(
    slotId: string,
    spec: UiSlotSpec<TCtx, TPayload>,
    handlers?: UiSlotHandlers<TCtx, TPayload>,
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
