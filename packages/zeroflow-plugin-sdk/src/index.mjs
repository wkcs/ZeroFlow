// @zeroflow/plugin-sdk：ZeroFlow Cordis 风格零依赖 JS/TS 插件 SDK。
// 完整封装 `zeroflow:extension@1.0.0` 全部 6 个服务端方法、`zeroflow:ui@1.0.0` 全部 3 个 UI 扩展方法
// 与 `zeroflow:host@1.0.0` 全部 12 个宿主逆向能力方法。

import {
  Codec,
  decodeCborValue,
  definePlugin,
  encodeCborValue,
  ZpfError,
} from "@zpf/plugin-sdk";

export { ZpfError };

export const EXTENSION_INTERFACE = "zeroflow.extension/extension@1.0.0";
export const UI_PROVIDER_INTERFACE = "zeroflow.ui/ui-provider@1.0.0";
export const HOST_API_REQUIREMENT = "zeroflow.host/host-api@^1.0";

// ─────────────────────────── WIT CBOR 描述符（严格对齐 contracts/zeroflow.wit） ───────────────────────────

const STR = Object.freeze({ k: "string" });
const OPT_STR = Object.freeze({ k: "option", inner: STR });
const EMPTY_RECORD_DESC = Object.freeze({ k: "record", fields: [] });

const RESULT_STRING_DESC = Object.freeze({ k: "result", ok: STR, err: STR });
const RESULT_OPT_STRING_DESC = Object.freeze({ k: "result", ok: OPT_STR, err: STR });
const RESULT_UNIT_DESC = Object.freeze({ k: "result", ok: null, err: STR });

const TOOL_DESCRIPTOR_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "name", js: "name", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "input-schema-json", js: "inputSchemaJson", ty: STR, optional: false },
  ],
});

const COMMAND_DESCRIPTOR_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "name", js: "name", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "argument-hint", js: "argumentHint", ty: OPT_STR, optional: true },
  ],
});

const HOOK_REGISTRATION_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "point", js: "point", ty: STR, optional: false },
    { wit: "priority", js: "priority", ty: { k: "s32" }, optional: false },
  ],
});

const WORKFLOW_NODE_DESCRIPTOR_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "node-type", js: "nodeType", ty: STR, optional: false },
    { wit: "display-name", js: "displayName", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "input-schema-json", js: "inputSchemaJson", ty: STR, optional: false },
    { wit: "output-schema-json", js: "outputSchemaJson", ty: STR, optional: false },
  ],
});

const EXTENSION_MANIFEST_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "tools", js: "tools", ty: { k: "list", elem: TOOL_DESCRIPTOR_DESC }, optional: false },
    { wit: "commands", js: "commands", ty: { k: "list", elem: COMMAND_DESCRIPTOR_DESC }, optional: false },
    { wit: "hooks", js: "hooks", ty: { k: "list", elem: HOOK_REGISTRATION_DESC }, optional: false },
    {
      wit: "workflow-nodes",
      js: "workflowNodes",
      ty: { k: "list", elem: WORKFLOW_NODE_DESCRIPTOR_DESC },
      optional: false,
    },
    { wit: "settings-schema-json", js: "settingsSchemaJson", ty: OPT_STR, optional: true },
  ],
});

const RESULT_EXTENSION_MANIFEST_DESC = Object.freeze({
  k: "result",
  ok: EXTENSION_MANIFEST_DESC,
  err: STR,
});

const EXECUTE_TOOL_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "tool-name", js: "toolName", ty: STR, optional: false },
    { wit: "args-json", js: "argsJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
});

const EXECUTE_COMMAND_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "command", js: "command", ty: STR, optional: false },
    { wit: "args", js: "args", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
});

const RUN_HOOK_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "point", js: "point", ty: STR, optional: false },
    { wit: "payload-json", js: "payloadJson", ty: STR, optional: false },
  ],
});

const EXECUTE_WORKFLOW_NODE_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "node-type", js: "nodeType", ty: STR, optional: false },
    { wit: "input-json", js: "inputJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
});

const ON_CONFIG_CHANGE_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [{ wit: "config-json", js: "configJson", ty: STR, optional: false }],
});

// zeroflow:ui@1.0.0/ui-provider 类型与参数描述符

const UI_LAYER_CASES = Object.freeze(["declarative", "iframe"]);

const UI_SLOT_KIND_CASES = Object.freeze([
  "sidebar",
  "drawer-tab",
  "node-inspector",
  "statusbar-item",
  "message-card",
  "node-summary",
]);

const UI_LAYER_DESC = Object.freeze({
  k: "enum",
  cases: UI_LAYER_CASES,
});

const UI_SLOT_KIND_DESC = Object.freeze({
  k: "enum",
  cases: UI_SLOT_KIND_CASES,
});

const UI_SLOT_DESCRIPTOR_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "slot-id", js: "slotId", ty: STR, optional: false },
    { wit: "kind", js: "kind", ty: UI_SLOT_KIND_DESC, optional: false },
    { wit: "layer", js: "layer", ty: UI_LAYER_DESC, optional: false },
    { wit: "title", js: "title", ty: STR, optional: false },
    { wit: "icon", js: "icon", ty: OPT_STR, optional: true },
    { wit: "entry-rel-path", js: "entryRelPath", ty: OPT_STR, optional: true },
    { wit: "order", js: "order", ty: { k: "s32" }, optional: false },
  ],
});

const RESULT_UI_SLOT_LIST_DESC = Object.freeze({
  k: "result",
  ok: { k: "list", elem: UI_SLOT_DESCRIPTOR_DESC },
  err: STR,
});

const RENDER_DECLARATIVE_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "slot-id", js: "slotId", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
});

const INVOKE_UI_ACTION_ARGS_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "slot-id", js: "slotId", ty: STR, optional: false },
    { wit: "action-id", js: "actionId", ty: STR, optional: false },
    { wit: "payload-json", js: "payloadJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
});

// zeroflow:host@1.0.0/host-api 类型与参数描述符

const KV_ENTRY_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "key", js: "key", ty: STR, optional: false },
    { wit: "value-json", js: "valueJson", ty: STR, optional: false },
  ],
});

const RESULT_KV_LIST_DESC = Object.freeze({
  k: "result",
  ok: { k: "list", elem: KV_ENTRY_DESC },
  err: STR,
});

const NOTIFY_REQUEST_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "title", js: "title", ty: STR, optional: false },
    { wit: "summary", js: "summary", ty: STR, optional: false },
    { wit: "flow-id", js: "flowId", ty: OPT_STR, optional: true },
    { wit: "level", js: "level", ty: STR, optional: false },
  ],
});

const LLM_REQUEST_DESC = Object.freeze({
  k: "record",
  fields: [
    { wit: "runtime-id", js: "runtimeId", ty: OPT_STR, optional: true },
    { wit: "model", js: "model", ty: OPT_STR, optional: true },
    { wit: "system-prompt", js: "systemPrompt", ty: OPT_STR, optional: true },
    { wit: "prompt", js: "prompt", ty: STR, optional: false },
  ],
});

const HOST_STORAGE_GET_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "key", js: "key", ty: STR, optional: false }],
});

const HOST_STORAGE_SET_ARGS = Object.freeze({
  k: "record",
  fields: [
    { wit: "key", js: "key", ty: STR, optional: false },
    { wit: "value-json", js: "valueJson", ty: STR, optional: false },
  ],
});

const HOST_STORAGE_DELETE_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "key", js: "key", ty: STR, optional: false }],
});

const HOST_STORAGE_LIST_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "prefix", js: "prefix", ty: STR, optional: false }],
});

const HOST_SECRET_GET_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "name", js: "name", ty: STR, optional: false }],
});

const HOST_SECRET_SET_ARGS = Object.freeze({
  k: "record",
  fields: [
    { wit: "name", js: "name", ty: STR, optional: false },
    { wit: "value", js: "value", ty: STR, optional: false },
  ],
});

const HOST_WORKSPACE_READ_FILE_ARGS = Object.freeze({
  k: "record",
  fields: [
    { wit: "workspace-id", js: "workspaceId", ty: STR, optional: false },
    { wit: "rel-path", js: "relPath", ty: STR, optional: false },
  ],
});

const HOST_WORKSPACE_DIFF_ARGS = Object.freeze({
  k: "record",
  fields: [
    { wit: "workspace-id", js: "workspaceId", ty: STR, optional: false },
    { wit: "flow-id", js: "flowId", ty: OPT_STR, optional: true },
  ],
});

const HOST_FLOW_GET_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "flow-id", js: "flowId", ty: STR, optional: false }],
});

const HOST_FLOW_LIST_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "workspace-id", js: "workspaceId", ty: OPT_STR, optional: true }],
});

const HOST_NOTIFY_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "req", js: "req", ty: NOTIFY_REQUEST_DESC, optional: false }],
});

const HOST_LLM_COMPLETE_ARGS = Object.freeze({
  k: "record",
  fields: [{ wit: "req", js: "req", ty: LLM_REQUEST_DESC, optional: false }],
});

// ─────────────────────────── 内部工具函数 ───────────────────────────

const DEFAULT_OBJECT_SCHEMA = Object.freeze({ type: "object", properties: {} });
const S32_MIN = -0x80000000;
const S32_MAX = 0x7fffffff;

const LOG_LEVEL_MAP = Object.freeze({
  trace: 0,
  debug: 1,
  info: 2,
  warn: 3,
  warning: 3,
  error: 4,
});

function normalizeLogLevel(level) {
  if (typeof level === "number" && Number.isFinite(level)) {
    return level;
  }
  if (typeof level === "string") {
    const mapped = LOG_LEVEL_MAP[level.trim().toLowerCase()];
    if (mapped !== undefined) return mapped;
  }
  return 2;
}

function isPlainObject(v) {
  return v !== null && typeof v === "object" && !Array.isArray(v);
}

function cloneJsonObject(obj) {
  if (!isPlainObject(obj)) return {};
  return JSON.parse(JSON.stringify(obj));
}

function parseInitialConfig(rawText) {
  if (typeof rawText !== "string" || rawText.trim().length === 0) {
    return {};
  }
  try {
    const parsed = JSON.parse(rawText);
    return isPlainObject(parsed) ? cloneJsonObject(parsed) : {};
  } catch {
    return {};
  }
}

function normalizeSchemaJson(schema, fallbackObj = DEFAULT_OBJECT_SCHEMA) {
  if (schema === undefined || schema === null) {
    return JSON.stringify(fallbackObj);
  }
  if (typeof schema === "string") {
    const parsed = JSON.parse(schema);
    if (!isPlainObject(parsed)) {
      throw new TypeError("JSON Schema 字符串必须是 JSON 对象");
    }
    return schema;
  }
  if (isPlainObject(schema)) {
    return JSON.stringify(schema);
  }
  throw new TypeError("JSON Schema 必须是对象或 JSON 字符串");
}

function normalizeCommandKey(raw) {
  if (typeof raw !== "string") {
    throw new TypeError("斜杠命令名必须是字符串");
  }
  const trimmed = raw.trim();
  const stripped = trimmed.startsWith("/") ? trimmed.slice(1) : trimmed;
  if (stripped.length === 0) {
    throw new TypeError("斜杠命令名不能为空");
  }
  return `/${stripped.toLowerCase()}`;
}

function clampS32Priority(raw) {
  const num = raw === undefined || raw === null ? 100 : Number(raw);
  if (!Number.isFinite(num)) return 100;
  const intVal = Math.trunc(num);
  if (intVal < S32_MIN) return S32_MIN;
  if (intVal > S32_MAX) return S32_MAX;
  return intVal;
}

function parseJsonParam(raw, label, defaultValue = {}) {
  if (typeof raw !== "string" || raw.trim().length === 0) {
    return defaultValue;
  }
  try {
    return JSON.parse(raw);
  } catch (err) {
    throw new Error(`解析 ${label} JSON 失败: ${err?.message ?? String(err)}`);
  }
}

function tryJsonParse(raw) {
  try {
    return JSON.parse(raw);
  } catch {
    return raw;
  }
}

function formatErrorMessage(err) {
  if (err instanceof Error && typeof err.message === "string" && err.message.length > 0) {
    return err.message;
  }
  return String(err ?? "未知插件错误");
}

function serializeOutput(value, emptyDefault = "") {
  if (value === undefined) return emptyDefault;
  if (typeof value === "string") return value;
  const json = JSON.stringify(value);
  if (typeof json !== "string") {
    throw new TypeError("插件返回值无法序列化为合法 JSON 字符串（不支持函数或 Symbol）");
  }
  return json;
}

function encodeOk(desc, val) {
  return {
    payload: encodeCborValue(desc, { tag: "ok", val }),
    codec: Codec.CBOR,
  };
}

function encodeErr(desc, err) {
  return {
    payload: encodeCborValue(desc, { tag: "err", val: formatErrorMessage(err) }),
    codec: Codec.CBOR,
  };
}

// ─────────────────────────── Cordis 风格 defineZeroFlowPlugin ───────────────────────────

/**
 * 定义一个 ZeroFlow 全栈 JS/TS 插件。
 * 支持传入 `setup(ctx)` 函数或 `{ setup(ctx), stop?(ctx) }` 对象，自动注册 `zeroflow.extension/extension@1.0.0`
 * 并将全部扩展注册与宿主句柄挂载至 `EffectScope`，卸载时原子清理。
 */
export function defineZeroFlowPlugin(setupOrOptions) {
  let setupFn;
  let userStopFn = null;

  if (typeof setupOrOptions === "function") {
    setupFn = setupOrOptions;
  } else if (
    setupOrOptions &&
    typeof setupOrOptions === "object" &&
    typeof setupOrOptions.setup === "function"
  ) {
    setupFn = setupOrOptions.setup;
    if (typeof setupOrOptions.stop === "function") {
      userStopFn = setupOrOptions.stop;
    }
  } else {
    throw new TypeError("defineZeroFlowPlugin 需要传入 setup(ctx) 函数或包含 setup(ctx) 的配置对象");
  }

  return definePlugin({
    async init(zpfCtx) {
      let currentConfig = parseInitialConfig(zpfCtx.configText());

      /** @type {Map<string, { name: string, description: string, inputSchemaJson: string, handler: Function }>} */
      const tools = new Map();
      /** @type {Map<string, { name: string, description: string, argumentHint: string | null, handler: Function }>} */
      const commands = new Map();
      /** @type {Map<string, Array<{ point: string, priority: number, seq: number, handler: Function }>>} */
      const hooks = new Map();
      /** @type {Map<string, { nodeType: string, displayName: string, description: string, inputSchemaJson: string, outputSchemaJson: string, handler: Function }>} */
      const workflowNodes = new Map();
      /** @type {Map<string, { slotId: string, kind: string, layer: string, title: string, icon: string | null, entryRelPath: string | null, order: number, render: Function | null, onAction: Function | null }>} */
      const uiSlots = new Map();
      /** @type {{ json: string } | null} */
      let activeSettingsSchema = null;
      /** @type {Array<{ fn: Function }>} */
      const configListeners = [];
      let hookSeq = 0;

      // 在调用 setupFn 之前无条件先登记宿主能力句柄释放副作用：
      // 利用 EffectScope LIFO 逆序特性，保证用户 setup() 内注册的清理 effect 仍可安全使用 ctx.storage/ctx.secrets，
      // 随后才释放 hostApiRef；同时确保在途 lookupOne 完成后立即静默释放句柄、绝不悬空泄漏。
      let hostApiRefPromise = null;
      let hostApiRef = null;
      let hostApiDisposed = false;
      const releasedHostApiHandles = new Set();

      async function releaseHostApiOnce(ref) {
        if (!ref) return;
        const key = ref.id ?? ref;
        if (releasedHostApiHandles.has(key)) return;
        releasedHostApiHandles.add(key);
        await zpfCtx.release(ref).catch(() => {});
      }

      zpfCtx.effect(async () => {
        hostApiDisposed = true;
        const ref = hostApiRef;
        hostApiRef = null;
        hostApiRefPromise = null;
        if (ref) {
          await releaseHostApiOnce(ref);
        }
      });

      async function getHostApiService() {
        if (hostApiDisposed) {
          throw ZpfError.unavailable("插件作用域已释放，无法继续调用宿主逆向能力");
        }
        if (hostApiRef) {
          return hostApiRef;
        }
        if (!hostApiRefPromise) {
          const lookupPromise = zpfCtx
            .lookupOne(HOST_API_REQUIREMENT, "", "rebindable")
            .then(async (svc) => {
              if (hostApiDisposed) {
                await releaseHostApiOnce(svc);
                throw ZpfError.unavailable("插件作用域已释放，无法继续调用宿主逆向能力");
              }
              hostApiRef = svc;
              return svc;
            })
            .catch((err) => {
              if (hostApiRefPromise === lookupPromise) {
                hostApiRefPromise = null;
              }
              if (hostApiDisposed && err instanceof ZpfError) {
                throw err;
              }
              throw new Error(
                `获取宿主能力服务 ${HOST_API_REQUIREMENT} 失败（请确认插件清单已声明 requires）: ${formatErrorMessage(err)}`,
              );
            });
          hostApiRefPromise = lookupPromise;
        }
        return await hostApiRefPromise;
      }

      async function callHostApi(method, argsDesc, argsObj, retDesc, timeoutMs) {
        const svc = await getHostApiService();
        const payload = encodeCborValue(argsDesc, argsObj);
        const reply = await zpfCtx.invoke(svc, method, payload, Codec.CBOR, { timeoutMs });
        const decoded = decodeCborValue(retDesc, reply.payload);
        if (decoded.tag === "err") {
          throw new Error(decoded.val);
        }
        return decoded.val;
      }

      const zfCtx = {
        raw: zpfCtx,

        pluginId() {
          return zpfCtx.pluginId();
        },

        log(level, msg) {
          zpfCtx.log(normalizeLogLevel(level), String(msg ?? ""));
        },

        effect(fn) {
          return zpfCtx.effect(fn);
        },

        timer(ms, fn) {
          return zpfCtx.timer(ms, fn);
        },

        config() {
          return cloneJsonObject(currentConfig);
        },

        tool(name, spec, handler) {
          if (typeof name !== "string" || name.trim().length === 0) {
            throw new TypeError("ctx.tool 需要非空字符串工具名");
          }
          if (typeof handler !== "function") {
            throw new TypeError("ctx.tool 需要传入处理函数");
          }
          const normalizedName = name.trim();
          const entry = {
            name: normalizedName,
            description: String(spec?.description ?? ""),
            inputSchemaJson: normalizeSchemaJson(spec?.inputSchema, DEFAULT_OBJECT_SCHEMA),
            handler,
          };
          tools.set(normalizedName, entry);
          return zpfCtx.effect(() => {
            if (tools.get(normalizedName) === entry) {
              tools.delete(normalizedName);
            }
          });
        },

        command(name, spec, handler) {
          if (typeof handler !== "function") {
            throw new TypeError("ctx.command 需要传入处理函数");
          }
          const key = normalizeCommandKey(name);
          const entry = {
            name: key,
            description: String(spec?.description ?? ""),
            argumentHint:
              spec?.argumentHint === undefined || spec?.argumentHint === null
                ? null
                : String(spec.argumentHint),
            handler,
          };
          commands.set(key, entry);
          return zpfCtx.effect(() => {
            if (commands.get(key) === entry) {
              commands.delete(key);
            }
          });
        },

        hook(point, optsOrHandler, maybeHandler) {
          if (typeof point !== "string" || point.trim().length === 0) {
            throw new TypeError("ctx.hook 需要非空钩子点名称");
          }
          const fn = typeof optsOrHandler === "function" ? optsOrHandler : maybeHandler;
          if (typeof fn !== "function") {
            throw new TypeError("ctx.hook 需要传入钩子处理函数");
          }
          const rawPriority =
            typeof optsOrHandler === "object" && optsOrHandler !== null
              ? optsOrHandler.priority
              : undefined;
          const entry = {
            point: point.trim(),
            priority: clampS32Priority(rawPriority),
            seq: hookSeq++,
            handler: fn,
          };
          const list = hooks.get(entry.point) ?? [];
          list.push(entry);
          hooks.set(entry.point, list);
          return zpfCtx.effect(() => {
            const cur = hooks.get(entry.point);
            if (!cur) return;
            const idx = cur.indexOf(entry);
            if (idx >= 0) cur.splice(idx, 1);
            if (cur.length === 0) hooks.delete(entry.point);
          });
        },

        on(eventPoint, handler) {
          return this.hook(eventPoint, { priority: 100 }, handler);
        },

        workflowNode(nodeType, spec, handler) {
          if (typeof nodeType !== "string" || nodeType.trim().length === 0) {
            throw new TypeError("ctx.workflowNode 需要非空节点类型");
          }
          if (typeof handler !== "function") {
            throw new TypeError("ctx.workflowNode 需要传入处理函数");
          }
          const normalizedType = nodeType.trim();
          const entry = {
            nodeType: normalizedType,
            displayName: String(spec?.displayName ?? normalizedType),
            description: String(spec?.description ?? ""),
            inputSchemaJson: normalizeSchemaJson(spec?.inputSchema, DEFAULT_OBJECT_SCHEMA),
            outputSchemaJson: normalizeSchemaJson(spec?.outputSchema, DEFAULT_OBJECT_SCHEMA),
            handler,
          };
          workflowNodes.set(normalizedType, entry);
          return zpfCtx.effect(() => {
            if (workflowNodes.get(normalizedType) === entry) {
              workflowNodes.delete(normalizedType);
            }
          });
        },

        settingsSchema(schema) {
          const entry = { json: normalizeSchemaJson(schema) };
          activeSettingsSchema = entry;
          return zpfCtx.effect(() => {
            if (activeSettingsSchema === entry) {
              activeSettingsSchema = null;
            }
          });
        },

        onConfigChange(handler) {
          if (typeof handler !== "function") {
            throw new TypeError("ctx.onConfigChange 需要传入回调函数");
          }
          const entry = { fn: handler };
          configListeners.push(entry);
          return zpfCtx.effect(() => {
            const idx = configListeners.indexOf(entry);
            if (idx >= 0) configListeners.splice(idx, 1);
          });
        },

        uiSlot(slotId, spec, handlers = {}) {
          if (typeof slotId !== "string" || slotId.trim().length === 0) {
            throw new TypeError("ctx.uiSlot 需要非空字符串 slotId");
          }
          if (!isPlainObject(spec)) {
            throw new TypeError("ctx.uiSlot 需要传入插槽配置对象 spec");
          }
          if (handlers !== undefined && handlers !== null && !isPlainObject(handlers)) {
            throw new TypeError("ctx.uiSlot 的 handlers 必须是对象");
          }

          const normalizedSlotId = slotId.trim().toLowerCase();
          const kind = typeof spec.kind === "string" ? spec.kind.trim().toLowerCase() : "";
          if (!UI_SLOT_KIND_CASES.includes(kind)) {
            throw new TypeError(
              `ctx.uiSlot 的 kind 非法（收到 ${JSON.stringify(spec.kind)}，允许值: ${UI_SLOT_KIND_CASES.join(", ")}）`,
            );
          }

          const rawLayer =
            spec.layer === undefined || spec.layer === null ? "declarative" : spec.layer;
          const layer = typeof rawLayer === "string" ? rawLayer.trim().toLowerCase() : "";
          if (!UI_LAYER_CASES.includes(layer)) {
            throw new TypeError(
              `ctx.uiSlot 的 layer 非法（收到 ${JSON.stringify(spec.layer)}，允许值: ${UI_LAYER_CASES.join(", ")}）`,
            );
          }

          const title = typeof spec.title === "string" ? spec.title.trim() : "";
          if (title.length === 0) {
            throw new TypeError("ctx.uiSlot 需要非空字符串 title");
          }

          const rawIcon = spec.icon;
          const icon =
            rawIcon === undefined || rawIcon === null || String(rawIcon).trim().length === 0
              ? null
              : String(rawIcon).trim();

          const rawEntry = spec.entryRelPath !== undefined ? spec.entryRelPath : spec.entry;
          const entryRelPath =
            rawEntry === undefined || rawEntry === null || String(rawEntry).trim().length === 0
              ? null
              : String(rawEntry).trim();
          if (layer === "iframe" && entryRelPath === null) {
            throw new TypeError(
              `ctx.uiSlot(${normalizedSlotId}): iframe 层级必须提供位于 ui/ 目录下的 entry（如 "ui/dist/index.html"）`,
            );
          }

          const renderFn =
            handlers?.render !== undefined
              ? handlers.render
              : spec.render !== undefined
                ? spec.render
                : null;
          if (renderFn !== null && typeof renderFn !== "function") {
            throw new TypeError("ctx.uiSlot 的 render 必须是函数");
          }

          const onActionFn =
            handlers?.onAction !== undefined
              ? handlers.onAction
              : spec.onAction !== undefined
                ? spec.onAction
                : null;
          if (onActionFn !== null && typeof onActionFn !== "function") {
            throw new TypeError("ctx.uiSlot 的 onAction 必须是函数");
          }

          const entry = {
            slotId: normalizedSlotId,
            kind,
            layer,
            title,
            icon,
            entryRelPath,
            order: clampS32Priority(spec.order),
            render: renderFn,
            onAction: onActionFn,
          };
          uiSlots.set(normalizedSlotId, entry);
          return zpfCtx.effect(() => {
            if (uiSlots.get(normalizedSlotId) === entry) {
              uiSlots.delete(normalizedSlotId);
            }
          });
        },

        storage: {
          async get(key) {
            const raw = await callHostApi(
              "storage-get",
              HOST_STORAGE_GET_ARGS,
              { key: String(key) },
              RESULT_OPT_STRING_DESC,
              10000,
            );
            if (raw === null || raw === undefined) return null;
            return tryJsonParse(raw);
          },
          async set(key, value) {
            const valueJson = value === undefined ? "null" : JSON.stringify(value);
            if (typeof valueJson !== "string") {
              throw new TypeError(
                "ctx.storage.set 的值无法序列化为合法 JSON 字符串（不支持函数或 Symbol）",
              );
            }
            await callHostApi(
              "storage-set",
              HOST_STORAGE_SET_ARGS,
              { key: String(key), valueJson },
              RESULT_UNIT_DESC,
              10000,
            );
          },
          async delete(key) {
            await callHostApi(
              "storage-delete",
              HOST_STORAGE_DELETE_ARGS,
              { key: String(key) },
              RESULT_UNIT_DESC,
              10000,
            );
          },
          async list(prefix = "") {
            const entries = await callHostApi(
              "storage-list",
              HOST_STORAGE_LIST_ARGS,
              { prefix: String(prefix ?? "") },
              RESULT_KV_LIST_DESC,
              10000,
            );
            return entries.map((item) => ({
              key: item.key,
              value: tryJsonParse(item.valueJson),
              valueJson: item.valueJson,
            }));
          },
        },

        secrets: {
          async get(name) {
            const val = await callHostApi(
              "secret-get",
              HOST_SECRET_GET_ARGS,
              { name: String(name) },
              RESULT_OPT_STRING_DESC,
              10000,
            );
            return val === undefined ? null : val;
          },
          async set(name, value) {
            await callHostApi(
              "secret-set",
              HOST_SECRET_SET_ARGS,
              { name: String(name), value: String(value) },
              RESULT_UNIT_DESC,
              10000,
            );
          },
        },

        workspace: {
          async readFile(workspaceId, relPath) {
            return await callHostApi(
              "workspace-read-file",
              HOST_WORKSPACE_READ_FILE_ARGS,
              { workspaceId: String(workspaceId), relPath: String(relPath) },
              RESULT_STRING_DESC,
              10000,
            );
          },
          async diff(workspaceId, flowId = null) {
            return await callHostApi(
              "workspace-diff",
              HOST_WORKSPACE_DIFF_ARGS,
              {
                workspaceId: String(workspaceId),
                flowId: flowId === null || flowId === undefined ? null : String(flowId),
              },
              RESULT_STRING_DESC,
              15000,
            );
          },
        },

        flows: {
          async get(flowId) {
            const raw = await callHostApi(
              "flow-get",
              HOST_FLOW_GET_ARGS,
              { flowId: String(flowId) },
              RESULT_STRING_DESC,
              10000,
            );
            return JSON.parse(raw);
          },
          async list(workspaceId = null) {
            const raw = await callHostApi(
              "flow-list",
              HOST_FLOW_LIST_ARGS,
              {
                workspaceId:
                  workspaceId === null || workspaceId === undefined ? null : String(workspaceId),
              },
              RESULT_STRING_DESC,
              10000,
            );
            return JSON.parse(raw);
          },
        },

        async notify({ title, summary, flowId = null, level = "info" } = {}) {
          await callHostApi(
            "notify",
            HOST_NOTIFY_ARGS,
            {
              req: {
                title: String(title ?? ""),
                summary: String(summary ?? ""),
                flowId: flowId === null || flowId === undefined ? null : String(flowId),
                level: String(level ?? "info"),
              },
            },
            RESULT_UNIT_DESC,
            10000,
          );
        },

        llm: {
          async complete({
            prompt,
            runtimeId = null,
            model = null,
            systemPrompt = null,
          } = {}) {
            return await callHostApi(
              "llm-complete",
              HOST_LLM_COMPLETE_ARGS,
              {
                req: {
                  runtimeId:
                    runtimeId === null || runtimeId === undefined ? null : String(runtimeId),
                  model: model === null || model === undefined ? null : String(model),
                  systemPrompt:
                    systemPrompt === null || systemPrompt === undefined
                      ? null
                      : String(systemPrompt),
                  prompt: String(prompt ?? ""),
                },
              },
              RESULT_STRING_DESC,
              120000,
            );
          },
        },
      };

      await setupFn(zfCtx);
      const hasExtensions =
        tools.size > 0 ||
        commands.size > 0 ||
        hooks.size > 0 ||
        workflowNodes.size > 0 ||
        activeSettingsSchema !== null ||
        configListeners.length > 0;
      const hasUiSlots = uiSlots.size > 0;

      // 在 setup 之后登记主动反注册：LIFO 销毁时最先摘除对外扩展/UI 服务，再运行用户清理 effect，最后释放 hostApiRef
      if (hasExtensions || !hasUiSlots) {
        const regId = await zpfCtx.register(EXTENSION_INTERFACE, {});
        zpfCtx.effect(async () => {
          if (typeof zpfCtx.unregister === "function") {
            await zpfCtx.unregister(regId).catch(() => {});
          }
        });
      }
      if (hasUiSlots) {
        const uiRegId = await zpfCtx.register(UI_PROVIDER_INTERFACE, {});
        zpfCtx.effect(async () => {
          if (typeof zpfCtx.unregister === "function") {
            await zpfCtx.unregister(uiRegId).catch(() => {});
          }
        });
      }

      function buildManifest() {
        const hookRegistrations = [];
        for (const [point, list] of hooks.entries()) {
          if (list.length === 0) continue;
          let minPriority = list[0].priority;
          for (let i = 1; i < list.length; i++) {
            if (list[i].priority < minPriority) {
              minPriority = list[i].priority;
            }
          }
          hookRegistrations.push({ point, priority: minPriority });
        }

        return {
          tools: [...tools.values()].map((t) => ({
            name: t.name,
            description: t.description,
            inputSchemaJson: t.inputSchemaJson,
          })),
          commands: [...commands.values()].map((c) => ({
            name: c.name,
            description: c.description,
            argumentHint: c.argumentHint,
          })),
          hooks: hookRegistrations,
          workflowNodes: [...workflowNodes.values()].map((n) => ({
            nodeType: n.nodeType,
            displayName: n.displayName,
            description: n.description,
            inputSchemaJson: n.inputSchemaJson,
            outputSchemaJson: n.outputSchemaJson,
          })),
          settingsSchemaJson: activeSettingsSchema ? activeSettingsSchema.json : null,
        };
      }

      return {
        async invoke(call) {
          switch (call.method) {
            case "manifest-ext": {
              try {
                decodeCborValue(EMPTY_RECORD_DESC, call.payload);
                return encodeOk(RESULT_EXTENSION_MANIFEST_DESC, buildManifest());
              } catch (err) {
                return encodeErr(RESULT_EXTENSION_MANIFEST_DESC, err);
              }
            }

            case "execute-tool": {
              try {
                const args = decodeCborValue(EXECUTE_TOOL_ARGS_DESC, call.payload);
                const tool = tools.get(args.toolName);
                if (!tool) {
                  return encodeErr(RESULT_STRING_DESC, `未找到工具: ${args.toolName}`);
                }
                const parsedArgs = parseJsonParam(args.argsJson, "args-json", {});
                const parsedCtx = parseJsonParam(args.ctxJson, "ctx-json", {});
                const out = await tool.handler(parsedArgs, parsedCtx);
                return encodeOk(RESULT_STRING_DESC, serializeOutput(out, ""));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            case "execute-command": {
              try {
                const args = decodeCborValue(EXECUTE_COMMAND_ARGS_DESC, call.payload);
                const key = normalizeCommandKey(args.command);
                const cmd = commands.get(key);
                if (!cmd) {
                  return encodeErr(RESULT_STRING_DESC, `未找到斜杠命令: ${args.command}`);
                }
                const parsedCtx = parseJsonParam(args.ctxJson, "ctx-json", {});
                const out = await cmd.handler(args.args, parsedCtx);
                return encodeOk(RESULT_STRING_DESC, serializeOutput(out, ""));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            case "run-hook": {
              try {
                const args = decodeCborValue(RUN_HOOK_ARGS_DESC, call.payload);
                const list = hooks.get(args.point);
                if (!list || list.length === 0) {
                  return encodeErr(RESULT_STRING_DESC, `未注册钩子扩展点: ${args.point}`);
                }
                const ordered = [...list].sort(
                  (a, b) => a.priority - b.priority || a.seq - b.seq,
                );
                let current = parseJsonParam(args.payloadJson, "payload-json", {});
                for (const item of ordered) {
                  const next = await item.handler(current);
                  if (next !== undefined) {
                    current = next;
                  }
                }
                return encodeOk(RESULT_STRING_DESC, serializeOutput(current, "{}"));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            case "execute-workflow-node": {
              try {
                const args = decodeCborValue(EXECUTE_WORKFLOW_NODE_ARGS_DESC, call.payload);
                const node = workflowNodes.get(args.nodeType);
                if (!node) {
                  return encodeErr(RESULT_STRING_DESC, `未找到工作流节点: ${args.nodeType}`);
                }
                const parsedInput = parseJsonParam(args.inputJson, "input-json", {});
                const parsedCtx = parseJsonParam(args.ctxJson, "ctx-json", {});
                const out = await node.handler(parsedInput, parsedCtx);
                return encodeOk(RESULT_STRING_DESC, serializeOutput(out, "{}"));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            case "on-config-change": {
              try {
                const args = decodeCborValue(ON_CONFIG_CHANGE_ARGS_DESC, call.payload);
                const parsed = parseJsonParam(args.configJson, "config-json", {});
                if (!isPlainObject(parsed)) {
                  return encodeErr(RESULT_UNIT_DESC, "config-json 必须是 JSON 对象");
                }
                currentConfig = cloneJsonObject(parsed);
                for (const listener of [...configListeners]) {
                  await listener.fn(cloneJsonObject(currentConfig));
                }
                return encodeOk(RESULT_UNIT_DESC, null);
              } catch (err) {
                return encodeErr(RESULT_UNIT_DESC, err);
              }
            }

            case "list-ui-slots": {
              try {
                decodeCborValue(EMPTY_RECORD_DESC, call.payload);
                const list = [...uiSlots.values()].map((slot) => ({
                  slotId: slot.slotId,
                  kind: slot.kind,
                  layer: slot.layer,
                  title: slot.title,
                  icon: slot.icon,
                  entryRelPath: slot.entryRelPath,
                  order: slot.order,
                }));
                return encodeOk(RESULT_UI_SLOT_LIST_DESC, list);
              } catch (err) {
                return encodeErr(RESULT_UI_SLOT_LIST_DESC, err);
              }
            }

            case "render-declarative": {
              try {
                const args = decodeCborValue(RENDER_DECLARATIVE_ARGS_DESC, call.payload);
                const key = String(args.slotId ?? "").trim().toLowerCase();
                const slot = uiSlots.get(key);
                if (!slot) {
                  return encodeErr(RESULT_STRING_DESC, `未找到 UI 插槽: ${args.slotId}`);
                }
                if (slot.layer !== "declarative") {
                  return encodeErr(
                    RESULT_STRING_DESC,
                    `UI 插槽 ${args.slotId} 层级为 ${slot.layer}，不支持声明式渲染`,
                  );
                }
                if (typeof slot.render !== "function") {
                  return encodeErr(
                    RESULT_STRING_DESC,
                    `UI 插槽 ${args.slotId} 未注册 render 处理函数`,
                  );
                }
                const parsedCtx = parseJsonParam(args.ctxJson, "ctx-json", {});
                const out = await slot.render(parsedCtx);
                return encodeOk(RESULT_STRING_DESC, serializeOutput(out, "{}"));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            case "invoke-action": {
              try {
                const args = decodeCborValue(INVOKE_UI_ACTION_ARGS_DESC, call.payload);
                const key = String(args.slotId ?? "").trim().toLowerCase();
                const slot = uiSlots.get(key);
                if (!slot) {
                  return encodeErr(RESULT_STRING_DESC, `未找到 UI 插槽: ${args.slotId}`);
                }
                if (typeof slot.onAction !== "function") {
                  return encodeErr(
                    RESULT_STRING_DESC,
                    `UI 插槽 ${args.slotId} 未注册 onAction 处理函数`,
                  );
                }
                const parsedPayload = parseJsonParam(args.payloadJson, "payload-json", {});
                const parsedCtx = parseJsonParam(args.ctxJson, "ctx-json", {});
                const out = await slot.onAction(args.actionId, parsedPayload, parsedCtx);
                return encodeOk(RESULT_STRING_DESC, serializeOutput(out, "{}"));
              } catch (err) {
                return encodeErr(RESULT_STRING_DESC, err);
              }
            }

            default:
              throw ZpfError.notFound(`未知的 ZeroFlow 插件方法: ${call.method}`);
          }
        },

        async stop() {
          if (userStopFn) {
            await userStopFn(zfCtx);
          }
        },
      };
    },
  });
}
