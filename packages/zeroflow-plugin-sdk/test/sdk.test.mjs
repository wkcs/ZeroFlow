import assert from "node:assert/strict";
import fs from "node:fs";
import Module from "node:module";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

function resolveZpfSdkEntry() {
  const candidates = [];
  if (process.env.ZPF_PLUGIN_SDK_ENTRY) {
    candidates.push(process.env.ZPF_PLUGIN_SDK_ENTRY);
  }
  // 优先从本仓库根 Cargo.toml 中读取 zpf-sdk 的本地 path 依赖，推导 ZeroPluginFW 根目录（零个人路径硬编码）
  const workspaceCargoToml = path.resolve(__dirname, "../../../Cargo.toml");
  if (fs.existsSync(workspaceCargoToml)) {
    const rawToml = fs.readFileSync(workspaceCargoToml, "utf8");
    const match = rawToml.match(/^\s*zpf-sdk\s*=\s*\{[^}]*\bpath\s*=\s*"([^"]+)"/m);
    if (match?.[1]) {
      const zpfSdkCrateDir = path.resolve(path.dirname(workspaceCargoToml), match[1]);
      candidates.push(path.resolve(zpfSdkCrateDir, "../../packages/plugin-sdk/src/index.mjs"));
    }
  }
  // 兄弟目录兜底
  candidates.push(
    path.resolve(__dirname, "../../../../ZeroPluginFW/packages/plugin-sdk/src/index.mjs"),
    path.resolve(__dirname, "../../../ZeroPluginFW/packages/plugin-sdk/src/index.mjs"),
  );
  for (const p of candidates) {
    if (p && fs.existsSync(p)) {
      return pathToFileURL(fs.realpathSync(p)).href;
    }
  }
  throw new Error(`找不到 @zpf/plugin-sdk 入口文件，已尝试: ${candidates.join(", ")}`);
}

const ZPF_SDK_URL = resolveZpfSdkEntry();
Module.registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "@zpf/plugin-sdk") {
      return { url: ZPF_SDK_URL, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});

const {
  Codec,
  decodeCborValue,
  encodeCborValue,
  ErrorCode,
  HostContext,
  runPluginSession,
  ServiceRef,
  ZpfError,
  ZppConnection,
  ZppMethod,
} = await import("@zpf/plugin-sdk");

const { defineZeroFlowPlugin } = await import("../src/index.mjs");

// ─────────────────────────── 测试侧独立 CBOR 描述符（严格对照 contracts/zeroflow.wit） ───────────────────────────

const EMPTY_REC = { k: "record", fields: [] };
const STR = { k: "string" };
const OPT_STR = { k: "option", inner: STR };

const TOOL_DESC = {
  k: "record",
  fields: [
    { wit: "name", js: "name", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "input-schema-json", js: "inputSchemaJson", ty: STR, optional: false },
  ],
};
const CMD_DESC = {
  k: "record",
  fields: [
    { wit: "name", js: "name", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "argument-hint", js: "argumentHint", ty: OPT_STR, optional: true },
  ],
};
const HOOK_DESC = {
  k: "record",
  fields: [
    { wit: "point", js: "point", ty: STR, optional: false },
    { wit: "priority", js: "priority", ty: { k: "s32" }, optional: false },
  ],
};
const NODE_DESC = {
  k: "record",
  fields: [
    { wit: "node-type", js: "nodeType", ty: STR, optional: false },
    { wit: "display-name", js: "displayName", ty: STR, optional: false },
    { wit: "description", js: "description", ty: STR, optional: false },
    { wit: "input-schema-json", js: "inputSchemaJson", ty: STR, optional: false },
    { wit: "output-schema-json", js: "outputSchemaJson", ty: STR, optional: false },
  ],
};
const EXT_MANIFEST_DESC = {
  k: "record",
  fields: [
    { wit: "tools", js: "tools", ty: { k: "list", elem: TOOL_DESC }, optional: false },
    { wit: "commands", js: "commands", ty: { k: "list", elem: CMD_DESC }, optional: false },
    { wit: "hooks", js: "hooks", ty: { k: "list", elem: HOOK_DESC }, optional: false },
    { wit: "workflow-nodes", js: "workflowNodes", ty: { k: "list", elem: NODE_DESC }, optional: false },
    { wit: "settings-schema-json", js: "settingsSchemaJson", ty: OPT_STR, optional: true },
  ],
};

const RES_MANIFEST = { k: "result", ok: EXT_MANIFEST_DESC, err: STR };
const RES_STR = { k: "result", ok: STR, err: STR };
const RES_UNIT = { k: "result", ok: null, err: STR };
const RES_OPT_STR = { k: "result", ok: OPT_STR, err: STR };
const KV_ENTRY = {
  k: "record",
  fields: [
    { wit: "key", js: "key", ty: STR, optional: false },
    { wit: "value-json", js: "valueJson", ty: STR, optional: false },
  ],
};
const RES_KV_LIST = { k: "result", ok: { k: "list", elem: KV_ENTRY }, err: STR };

const EXEC_TOOL_ARGS = {
  k: "record",
  fields: [
    { wit: "tool-name", js: "toolName", ty: STR, optional: false },
    { wit: "args-json", js: "argsJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
};
const EXEC_CMD_ARGS = {
  k: "record",
  fields: [
    { wit: "command", js: "command", ty: STR, optional: false },
    { wit: "args", js: "args", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
};
const RUN_HOOK_ARGS = {
  k: "record",
  fields: [
    { wit: "point", js: "point", ty: STR, optional: false },
    { wit: "payload-json", js: "payloadJson", ty: STR, optional: false },
  ],
};
const EXEC_NODE_ARGS = {
  k: "record",
  fields: [
    { wit: "node-type", js: "nodeType", ty: STR, optional: false },
    { wit: "input-json", js: "inputJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
};
const CONFIG_CHANGE_ARGS = {
  k: "record",
  fields: [{ wit: "config-json", js: "configJson", ty: STR, optional: false }],
};

function createFakeHostContext({
  pluginId = "@test/sdk-demo@0.1.0#local",
  initialConfig = "",
  onHostInvoke = null,
} = {}) {
  const registered = [];
  const unregistered = [];
  const released = [];
  const lookups = [];
  const logs = [];

  const fakeConn = {
    allocCallId: (() => {
      let id = 1n;
      return () => id++;
    })(),
    async request(method, params) {
      if (method === ZppMethod.HOST_REGISTER) {
        registered.push(params);
        return { registration: BigInt(registered.length) };
      }
      if (method === ZppMethod.HOST_UNREGISTER) {
        unregistered.push(params.registration);
        return {};
      }
      if (method === ZppMethod.HOST_LOOKUP_ONE) {
        lookups.push(params);
        return { handle: 77n };
      }
      if (method === ZppMethod.HOST_RELEASE) {
        released.push(params.handle);
        return {};
      }
      if (method === ZppMethod.HOST_INVOKE) {
        if (!onHostInvoke) {
          throw ZpfError.unavailable("测试未配置 onHostInvoke");
        }
        return await onHostInvoke(params);
      }
      return {};
    },
    async notify(method, params) {
      if (method === ZppMethod.HOST_LOG) {
        logs.push(params);
      }
    },
  };

  const ctx = new HostContext(fakeConn, pluginId);
  ctx._setConfig(new TextEncoder().encode(initialConfig));
  return { ctx, registered, unregistered, released, lookups, logs };
}

test("入站 6 个 zeroflow:extension@1.0.0 方法 CBOR 编解码与配置缓存更新", async () => {
  const observedConfigs = [];
  const hookTrace = [];

  const plugin = defineZeroFlowPlugin((ctx) => {
    assert.equal(ctx.pluginId(), "@test/full@1.0.0#local");
    assert.deepEqual(ctx.config(), { project_key: "INIT" });

    // 修改返回的 config 副本不得污染内部缓存
    const cfgCopy = ctx.config();
    cfgCopy.project_key = "MUTATED";
    assert.equal(ctx.config().project_key, "INIT");

    ctx.log("info", "插件初始化");

    ctx.tool(
      "create_issue",
      {
        description: "创建工单",
        inputSchema: { type: "object", properties: { title: { type: "string" } } },
      },
      async (args, execCtx) => ({
        created: true,
        title: args.title,
        flowId: execCtx.flow_id,
        project: ctx.config().project_key,
      }),
    );

    ctx.command(
      "jira",
      { description: "Jira 命令", argumentHint: "<subcmd>" },
      async (args, execCtx) => `jira:${args}:${execCtx.workspace_id}`,
    );

    // 同一点注册两条 hook：优先级 20 先注册、优先级 5 后注册，应按 (5, 20) 串联且 manifest 报最小优先级 5
    ctx.hook("prompt:transform", { priority: 20 }, (p) => {
      hookTrace.push("p20");
      return { ...p, prompt: `${p.prompt}[p20]` };
    });
    ctx.hook("prompt:transform", { priority: 5 }, (p) => {
      hookTrace.push("p5");
      return { ...p, prompt: `${p.prompt}[p5]` };
    });
    ctx.on("flow:completed", (p) => {
      hookTrace.push(`done:${p.flow_id}`);
    });

    ctx.workflowNode(
      "plugin:jira-sync",
      {
        displayName: "Jira 同步",
        description: "同步节点",
        inputSchema: { type: "object", properties: { issue: { type: "string" } } },
        outputSchema: { type: "object", properties: { synced: { type: "boolean" } } },
      },
      async (input, execCtx) => ({
        synced: true,
        issue: input.issue,
        nodeId: execCtx.node_id,
      }),
    );

    ctx.settingsSchema({
      type: "object",
      properties: {
        project_key: { type: "string" },
        api_token: { type: "string", "x-secret": true },
      },
    });

    ctx.onConfigChange((nextCfg) => {
      observedConfigs.push(nextCfg);
    });
  });

  const fake = createFakeHostContext({
    pluginId: "@test/full@1.0.0#local",
    initialConfig: JSON.stringify({ project_key: "INIT" }),
  });

  const inst = await plugin.init(fake.ctx);
  assert.equal(fake.registered.length, 1);
  assert.equal(fake.registered[0].interface, "zeroflow.extension/extension@1.0.0");

  // 1. manifest-ext
  const manRep = await inst.invoke({
    method: "manifest-ext",
    payload: encodeCborValue(EMPTY_REC, {}),
    codec: Codec.CBOR,
  });
  assert.equal(manRep.codec, Codec.CBOR);
  const manRes = decodeCborValue(RES_MANIFEST, manRep.payload);
  assert.equal(manRes.tag, "ok");
  assert.equal(manRes.val.tools.length, 1);
  assert.equal(manRes.val.tools[0].name, "create_issue");
  assert.equal(manRes.val.commands.length, 1);
  assert.equal(manRes.val.commands[0].name, "/jira");
  assert.equal(manRes.val.commands[0].argumentHint, "<subcmd>");
  assert.deepEqual(manRes.val.hooks, [
    { point: "prompt:transform", priority: 5 },
    { point: "flow:completed", priority: 100 },
  ]);
  assert.equal(manRes.val.workflowNodes.length, 1);
  assert.equal(manRes.val.workflowNodes[0].nodeType, "plugin:jira-sync");
  assert.equal(manRes.val.workflowNodes[0].displayName, "Jira 同步");
  assert.ok(manRes.val.settingsSchemaJson.includes("x-secret"));

  // 2. on-config-change (unit result<_, string>)
  const cfgRep = await inst.invoke({
    method: "on-config-change",
    payload: encodeCborValue(CONFIG_CHANGE_ARGS, {
      configJson: JSON.stringify({ project_key: "ZF-99", api_token: "vault:ref" }),
    }),
    codec: Codec.CBOR,
  });
  const cfgRes = decodeCborValue(RES_UNIT, cfgRep.payload);
  assert.deepEqual(cfgRes, { tag: "ok", val: null });
  assert.deepEqual(observedConfigs, [{ project_key: "ZF-99", api_token: "vault:ref" }]);

  // 3. execute-tool（验证读到更新后的 ctx.config()）
  const toolRep = await inst.invoke({
    method: "execute-tool",
    payload: encodeCborValue(EXEC_TOOL_ARGS, {
      toolName: "create_issue",
      argsJson: JSON.stringify({ title: "修 Bug" }),
      ctxJson: JSON.stringify({ flow_id: "f-42" }),
    }),
    codec: Codec.CBOR,
  });
  const toolRes = decodeCborValue(RES_STR, toolRep.payload);
  assert.equal(toolRes.tag, "ok");
  assert.deepEqual(JSON.parse(toolRes.val), {
    created: true,
    title: "修 Bug",
    flowId: "f-42",
    project: "ZF-99",
  });

  // 4. execute-command（支持带/不带 / 且大小写不敏感）
  for (const cmdInput of ["/jira", "jira", "/JIRA"]) {
    const cmdRep = await inst.invoke({
      method: "execute-command",
      payload: encodeCborValue(EXEC_CMD_ARGS, {
        command: cmdInput,
        args: "list open",
        ctxJson: JSON.stringify({ workspace_id: "ws-1" }),
      }),
      codec: Codec.CBOR,
    });
    const cmdRes = decodeCborValue(RES_STR, cmdRep.payload);
    assert.deepEqual(cmdRes, { tag: "ok", val: "jira:list open:ws-1" });
  }

  // 5. run-hook（Waterfall 串联 + Parallel void 事件）
  const wfRep = await inst.invoke({
    method: "run-hook",
    payload: encodeCborValue(RUN_HOOK_ARGS, {
      point: "prompt:transform",
      payloadJson: JSON.stringify({ prompt: "hello" }),
    }),
    codec: Codec.CBOR,
  });
  const wfRes = decodeCborValue(RES_STR, wfRep.payload);
  assert.equal(wfRes.tag, "ok");
  assert.deepEqual(JSON.parse(wfRes.val), { prompt: "hello[p5][p20]" });

  const evRep = await inst.invoke({
    method: "run-hook",
    payload: encodeCborValue(RUN_HOOK_ARGS, {
      point: "flow:completed",
      payloadJson: JSON.stringify({ flow_id: "f-done" }),
    }),
    codec: Codec.CBOR,
  });
  const evRes = decodeCborValue(RES_STR, evRep.payload);
  assert.equal(evRes.tag, "ok");
  assert.deepEqual(hookTrace, ["p5", "p20", "done:f-done"]);

  // 6. execute-workflow-node
  const nodeRep = await inst.invoke({
    method: "execute-workflow-node",
    payload: encodeCborValue(EXEC_NODE_ARGS, {
      nodeType: "plugin:jira-sync",
      inputJson: JSON.stringify({ issue: "ZF-101" }),
      ctxJson: JSON.stringify({ node_id: "n-1" }),
    }),
    codec: Codec.CBOR,
  });
  const nodeRes = decodeCborValue(RES_STR, nodeRep.payload);
  assert.equal(nodeRes.tag, "ok");
  assert.deepEqual(JSON.parse(nodeRes.val), {
    synced: true,
    issue: "ZF-101",
    nodeId: "n-1",
  });
});

test("出站全部 12 个 zeroflow:host@1.0.0 能力方法 CBOR 编解码、ServiceRef 缓存与释放", async () => {
  const hostCalls = [];
  const kvStore = new Map();
  const secretStore = new Map();

  const fake = createFakeHostContext({
    onHostInvoke: async (params) => {
      assert.equal(params.target, 77n);
      assert.equal(params.codec, Codec.CBOR);
      hostCalls.push(params.method);

      switch (params.method) {
        case "storage-set": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                { wit: "key", js: "key", ty: STR, optional: false },
                { wit: "value-json", js: "valueJson", ty: STR, optional: false },
              ],
            },
            params.payload,
          );
          kvStore.set(args.key, args.valueJson);
          return { payload: encodeCborValue(RES_UNIT, { tag: "ok", val: null }), codec: Codec.CBOR };
        }
        case "storage-get": {
          const args = decodeCborValue(
            { k: "record", fields: [{ wit: "key", js: "key", ty: STR, optional: false }] },
            params.payload,
          );
          const v = kvStore.has(args.key) ? kvStore.get(args.key) : null;
          return { payload: encodeCborValue(RES_OPT_STR, { tag: "ok", val: v }), codec: Codec.CBOR };
        }
        case "storage-list": {
          const args = decodeCborValue(
            { k: "record", fields: [{ wit: "prefix", js: "prefix", ty: STR, optional: false }] },
            params.payload,
          );
          const items = [...kvStore.entries()]
            .filter(([k]) => k.startsWith(args.prefix))
            .map(([key, valueJson]) => ({ key, valueJson }));
          return { payload: encodeCborValue(RES_KV_LIST, { tag: "ok", val: items }), codec: Codec.CBOR };
        }
        case "storage-delete": {
          const args = decodeCborValue(
            { k: "record", fields: [{ wit: "key", js: "key", ty: STR, optional: false }] },
            params.payload,
          );
          kvStore.delete(args.key);
          return { payload: encodeCborValue(RES_UNIT, { tag: "ok", val: null }), codec: Codec.CBOR };
        }
        case "secret-set": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                { wit: "name", js: "name", ty: STR, optional: false },
                { wit: "value", js: "value", ty: STR, optional: false },
              ],
            },
            params.payload,
          );
          secretStore.set(args.name, args.value);
          return { payload: encodeCborValue(RES_UNIT, { tag: "ok", val: null }), codec: Codec.CBOR };
        }
        case "secret-get": {
          const args = decodeCborValue(
            { k: "record", fields: [{ wit: "name", js: "name", ty: STR, optional: false }] },
            params.payload,
          );
          if (args.name === "forbidden") {
            return {
              payload: encodeCborValue(RES_OPT_STR, { tag: "err", val: "权限拒绝" }),
              codec: Codec.CBOR,
            };
          }
          const v = secretStore.has(args.name) ? secretStore.get(args.name) : null;
          return { payload: encodeCborValue(RES_OPT_STR, { tag: "ok", val: v }), codec: Codec.CBOR };
        }
        case "workspace-read-file": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                { wit: "workspace-id", js: "workspaceId", ty: STR, optional: false },
                { wit: "rel-path", js: "relPath", ty: STR, optional: false },
              ],
            },
            params.payload,
          );
          return {
            payload: encodeCborValue(RES_STR, {
              tag: "ok",
              val: `content:${args.workspaceId}:${args.relPath}`,
            }),
            codec: Codec.CBOR,
          };
        }
        case "workspace-diff": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                { wit: "workspace-id", js: "workspaceId", ty: STR, optional: false },
                { wit: "flow-id", js: "flowId", ty: OPT_STR, optional: true },
              ],
            },
            params.payload,
          );
          return {
            payload: encodeCborValue(RES_STR, {
              tag: "ok",
              val: `diff:${args.workspaceId}:${args.flowId ?? "none"}`,
            }),
            codec: Codec.CBOR,
          };
        }
        case "flow-get": {
          const args = decodeCborValue(
            { k: "record", fields: [{ wit: "flow-id", js: "flowId", ty: STR, optional: false }] },
            params.payload,
          );
          return {
            payload: encodeCborValue(RES_STR, {
              tag: "ok",
              val: JSON.stringify({ flow_id: args.flowId, status: "running" }),
            }),
            codec: Codec.CBOR,
          };
        }
        case "flow-list": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [{ wit: "workspace-id", js: "workspaceId", ty: OPT_STR, optional: true }],
            },
            params.payload,
          );
          return {
            payload: encodeCborValue(RES_STR, {
              tag: "ok",
              val: JSON.stringify([{ flow_id: "f-1", workspace_id: args.workspaceId }]),
            }),
            codec: Codec.CBOR,
          };
        }
        case "notify": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                {
                  wit: "req",
                  js: "req",
                  ty: {
                    k: "record",
                    fields: [
                      { wit: "title", js: "title", ty: STR, optional: false },
                      { wit: "summary", js: "summary", ty: STR, optional: false },
                      { wit: "flow-id", js: "flowId", ty: OPT_STR, optional: true },
                      { wit: "level", js: "level", ty: STR, optional: false },
                    ],
                  },
                  optional: false,
                },
              ],
            },
            params.payload,
          );
          assert.equal(args.req.title, "标题");
          assert.equal(args.req.summary, "摘要");
          assert.equal(args.req.flowId, "f-9");
          assert.equal(args.req.level, "info");
          return { payload: encodeCborValue(RES_UNIT, { tag: "ok", val: null }), codec: Codec.CBOR };
        }
        case "llm-complete": {
          const args = decodeCborValue(
            {
              k: "record",
              fields: [
                {
                  wit: "req",
                  js: "req",
                  ty: {
                    k: "record",
                    fields: [
                      { wit: "runtime-id", js: "runtimeId", ty: OPT_STR, optional: true },
                      { wit: "model", js: "model", ty: OPT_STR, optional: true },
                      { wit: "system-prompt", js: "systemPrompt", ty: OPT_STR, optional: true },
                      { wit: "prompt", js: "prompt", ty: STR, optional: false },
                    ],
                  },
                  optional: false,
                },
              ],
            },
            params.payload,
          );
          return {
            payload: encodeCborValue(RES_STR, {
              tag: "ok",
              val: `llm:${args.req.runtimeId ?? "auto"}:${args.req.model ?? "default"}:${args.req.prompt}`,
            }),
            codec: Codec.CBOR,
          };
        }
        default:
          throw new Error(`未预期的方法: ${params.method}`);
      }
    },
  });

  let capturedCtx = null;
  const plugin = defineZeroFlowPlugin((ctx) => {
    capturedCtx = ctx;
  });
  await plugin.init(fake.ctx);

  // storage-set: 对象与字符串均合法 JSON.stringify
  await capturedCtx.storage.set("obj", { a: 1 });
  await capturedCtx.storage.set("str", "plain-text");
  assert.equal(kvStore.get("str"), '"plain-text"');
  kvStore.set("raw_non_json", "not-json-{");

  assert.deepEqual(await capturedCtx.storage.get("obj"), { a: 1 });
  assert.equal(await capturedCtx.storage.get("str"), "plain-text");
  assert.equal(await capturedCtx.storage.get("raw_non_json"), "not-json-{");
  assert.equal(await capturedCtx.storage.get("missing"), null);

  const list = await capturedCtx.storage.list("o");
  assert.deepEqual(list, [{ key: "obj", value: { a: 1 }, valueJson: '{"a":1}' }]);

  await capturedCtx.storage.delete("obj");
  assert.equal(await capturedCtx.storage.get("obj"), null);

  // secrets
  await capturedCtx.secrets.set("tok", "sec-123");
  assert.equal(await capturedCtx.secrets.get("tok"), "sec-123");
  assert.equal(await capturedCtx.secrets.get("none"), null);
  await assert.rejects(() => capturedCtx.secrets.get("forbidden"), /权限拒绝/);

  // workspace
  assert.equal(await capturedCtx.workspace.readFile("ws-1", "README.md"), "content:ws-1:README.md");
  assert.equal(await capturedCtx.workspace.diff("ws-1"), "diff:ws-1:none");
  assert.equal(await capturedCtx.workspace.diff("ws-1", "f-2"), "diff:ws-1:f-2");

  // flows
  assert.deepEqual(await capturedCtx.flows.get("f-1"), { flow_id: "f-1", status: "running" });
  assert.deepEqual(await capturedCtx.flows.list("ws-1"), [{ flow_id: "f-1", workspace_id: "ws-1" }]);
  assert.deepEqual(await capturedCtx.flows.list(), [{ flow_id: "f-1", workspace_id: null }]);

  // notify & llm
  await capturedCtx.notify({ title: "标题", summary: "摘要", flowId: "f-9" });
  assert.equal(
    await capturedCtx.llm.complete({ prompt: "hello", runtimeId: "claude", model: "sonnet" }),
    "llm:claude:sonnet:hello",
  );

  // ServiceRef 惰性查找仅执行 1 次
  assert.equal(fake.lookups.length, 1);
  assert.equal(fake.lookups[0].interface_req, "zeroflow.host/host-api@^1.0");
  assert.equal(new Set(hostCalls).size, 12);

  // 作用域销毁自动 release ServiceRef
  await fake.ctx.disposeEffects();
  assert.deepEqual(fake.released, [77n]);
});

test("业务异常统一封装为 WitResult::Err 且 EffectScope 取消与 stop 卸载彻底清理", async () => {
  const c2s = new TransformStream();
  const s2c = new TransformStream();
  const lifecycle = [];
  let cancelTool = null;

  const plugin = defineZeroFlowPlugin({
    setup(ctx) {
      cancelTool = ctx.tool("boom", { description: "抛错工具" }, async () => {
        throw new Error("业务故意失败");
      });
      ctx.command("failcmd", { description: "抛错命令" }, async () => {
        throw new Error("命令失败");
      });
      ctx.hook("prompt:transform", () => {
        throw new Error("钩子失败");
      });
      ctx.workflowNode("plugin:bad", { description: "抛错节点" }, () => {
        throw new Error("节点失败");
      });
      ctx.onConfigChange(() => {
        throw new Error("配置应用失败");
      });
      ctx.effect(() => {
        lifecycle.push("effect-cleaned");
      });
    },
    stop() {
      lifecycle.push("user-stop");
    },
  });

  const hostConn = new ZppConnection(c2s.readable, s2c.writable, {
    codec: "msgpack",
    isChild: false,
    initialCredit: 4,
  });

  hostConn.requestHandler = async (method, params) => {
    if (method === ZppMethod.ZPP_HELLO) {
      return {
        protocol_version: 1,
        codec: "msgpack",
        max_frame_size: 1024 * 1024,
        initial_credit: 4,
        plugin_id: params.plugin_id,
        worker_threads: 1,
      };
    }
    if (method === ZppMethod.HOST_REGISTER) {
      return { registration: 1n };
    }
    return {};
  };

  const sessionTask = runPluginSession({
    readable: s2c.readable,
    writable: c2s.writable,
    pluginId: "@test/err@0.1.0#local",
    pluginDef: plugin,
  });

  await new Promise((r) => setTimeout(r, 20));
  await hostConn.request(ZppMethod.PLUGIN_INIT, { config: new Uint8Array(0) });
  await hostConn.request(ZppMethod.PLUGIN_START, {});

  const callPlugin = async (method, payload) =>
    await hostConn.request(ZppMethod.PLUGIN_INVOKE, {
      call_id: 1n,
      object_id: 0n,
      method,
      payload,
      codec: Codec.CBOR,
      handles: [],
      meta: { caller: "zf.host.driver@0.1.0#core", origin: [], headers: [] },
    });

  // 各类业务抛错均返回 WitResult::Err 而非导致进程崩溃
  const rTool = decodeCborValue(
    RES_STR,
    (
      await callPlugin(
        "execute-tool",
        encodeCborValue(EXEC_TOOL_ARGS, { toolName: "boom", argsJson: "{}", ctxJson: "{}" }),
      )
    ).payload,
  );
  assert.equal(rTool.tag, "err");
  assert.match(rTool.val, /业务故意失败/);

  const rCmd = decodeCborValue(
    RES_STR,
    (
      await callPlugin(
        "execute-command",
        encodeCborValue(EXEC_CMD_ARGS, { command: "/failcmd", args: "", ctxJson: "{}" }),
      )
    ).payload,
  );
  assert.equal(rCmd.tag, "err");
  assert.match(rCmd.val, /命令失败/);

  const rHook = decodeCborValue(
    RES_STR,
    (
      await callPlugin(
        "run-hook",
        encodeCborValue(RUN_HOOK_ARGS, { point: "prompt:transform", payloadJson: "{}" }),
      )
    ).payload,
  );
  assert.equal(rHook.tag, "err");
  assert.match(rHook.val, /钩子失败/);

  const rNode = decodeCborValue(
    RES_STR,
    (
      await callPlugin(
        "execute-workflow-node",
        encodeCborValue(EXEC_NODE_ARGS, { nodeType: "plugin:bad", inputJson: "{}", ctxJson: "{}" }),
      )
    ).payload,
  );
  assert.equal(rNode.tag, "err");
  assert.match(rNode.val, /节点失败/);

  const rCfg = decodeCborValue(
    RES_UNIT,
    (
      await callPlugin(
        "on-config-change",
        encodeCborValue(CONFIG_CHANGE_ARGS, { configJson: "{}" }),
      )
    ).payload,
  );
  assert.equal(rCfg.tag, "err");
  assert.match(rCfg.val, /配置应用失败/);

  // 未知方法返回 NOT_FOUND 错误
  await assert.rejects(
    () => callPlugin("unknown-method", encodeCborValue(EMPTY_REC, {})),
    (err) => err instanceof ZpfError && err.code === ErrorCode.NOT_FOUND,
  );

  // 提前取消 tool 句柄幂等生效
  cancelTool();
  cancelTool();
  const manAfterCancel = decodeCborValue(
    RES_MANIFEST,
    (await callPlugin("manifest-ext", encodeCborValue(EMPTY_REC, {}))).payload,
  );
  assert.equal(manAfterCancel.tag, "ok");
  assert.equal(manAfterCancel.val.tools.length, 0);

  // stop 后先调用户 stop 再 disposeEffects
  await hostConn.request(ZppMethod.PLUGIN_STOP, {});
  assert.deepEqual(lifecycle, ["user-stop", "effect-cleaned"]);

  await hostConn.request(ZppMethod.ZPP_SHUTDOWN, {});
  await sessionTask;
});

test("EffectScope LIFO 顺序：先反注册服务、再执行用户 ctx.effect(storage.set)、最后释放 hostApiRef", async () => {
  const events = [];
  const written = new Map();

  const fakeConn = {
    allocCallId: (() => {
      let id = 1n;
      return () => id++;
    })(),
    async request(method, params) {
      if (method === ZppMethod.HOST_REGISTER) {
        events.push(`register:${params.interface}`);
        return { registration: 11n };
      }
      if (method === ZppMethod.HOST_UNREGISTER) {
        events.push(`unregister:${params.registration}`);
        return {};
      }
      if (method === ZppMethod.HOST_LOOKUP_ONE) {
        events.push("lookup-host-api");
        return { handle: 88n };
      }
      if (method === ZppMethod.HOST_INVOKE) {
        assert.equal(params.target, 88n);
        assert.equal(params.method, "storage-set");
        const args = decodeCborValue(
          {
            k: "record",
            fields: [
              { wit: "key", js: "key", ty: STR, optional: false },
              { wit: "value-json", js: "valueJson", ty: STR, optional: false },
            ],
          },
          params.payload,
        );
        written.set(args.key, args.valueJson);
        events.push(`storage-set:${args.key}`);
        return { payload: encodeCborValue(RES_UNIT, { tag: "ok", val: null }), codec: Codec.CBOR };
      }
      if (method === ZppMethod.HOST_RELEASE) {
        events.push(`release:${params.handle}`);
        return {};
      }
      return {};
    },
    async notify() {},
  };

  const zpfCtx = new HostContext(fakeConn, "@test/lifo@1.0.0#local");
  let capturedCtx = null;

  const plugin = defineZeroFlowPlugin((ctx) => {
    capturedCtx = ctx;
    // 在 setup 内登记清理副作用：销毁时写入退出状态至 ctx.storage
    ctx.effect(async () => {
      await ctx.storage.set("graceful_bye", { flushed: true });
    });
  });

  await plugin.init(zpfCtx);
  // 运行期预先触发一次 storage.set 缓存 hostApiRef（即便在此处延迟 lookup，也不得破坏 LIFO 顺序！）
  await capturedCtx.storage.set("before_exit", "ok");

  await zpfCtx.disposeEffects();

  assert.equal(written.get("graceful_bye"), '{"flushed":true}');
  // 验证严格 LIFO 顺序：unregister(11) -> user effect storage-set:graceful_bye -> release(88)
  const unregIdx = events.indexOf("unregister:11");
  const byeIdx = events.indexOf("storage-set:graceful_bye");
  const relIdx = events.indexOf("release:88");
  assert.ok(unregIdx >= 0, `应主动调用 unregister，实际事件: ${events.join(", ")}`);
  assert.ok(byeIdx > unregIdx, `应在 unregister 后执行用户清理 effect: ${events.join(", ")}`);
  assert.ok(relIdx > byeIdx, `hostApiRef 必须在用户清理 effect 之后释放: ${events.join(", ")}`);
});

test("卸载竞态：在途 lookupOne 未 resolve 时触发 disposeEffects，resolve 后句柄自动释放不泄漏", async () => {
  let resolveLookup;
  const released = [];
  const unregistered = [];

  const fakeConn = {
    allocCallId: () => 1n,
    async request(method, params) {
      if (method === ZppMethod.HOST_REGISTER) {
        return { registration: 22n };
      }
      if (method === ZppMethod.HOST_UNREGISTER) {
        unregistered.push(params.registration);
        return {};
      }
      if (method === ZppMethod.HOST_LOOKUP_ONE) {
        return await new Promise((resolve) => {
          resolveLookup = resolve;
        });
      }
      if (method === ZppMethod.HOST_RELEASE) {
        released.push(params.handle);
        return {};
      }
      return {};
    },
    async notify() {},
  };

  const zpfCtx = new HostContext(fakeConn, "@test/race@1.0.0#local");
  let capturedCtx = null;

  const plugin = defineZeroFlowPlugin((ctx) => {
    capturedCtx = ctx;
  });
  await plugin.init(zpfCtx);

  // 发起在途 lookupOne（尚未 resolve）
  const pendingRead = capturedCtx.storage.get("inflight");
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(typeof resolveLookup, "function", "lookupOne 应已发出并挂起");

  // 此时触发卸载清理（必须立即完成，不得死锁卡等 lookupOne）
  await zpfCtx.disposeEffects();
  assert.deepEqual(unregistered, [22n]);
  assert.deepEqual(released, []);

  // 延迟 resolve 在途 lookupOne：应自动释放 99n 恰好一次，并拒绝原请求
  resolveLookup({ handle: 99n });
  await assert.rejects(() => pendingRead, /作用域已释放/);
  assert.deepEqual(released, [99n]);
});

test("ctx.storage.set 与插件返回值遇到不可 JSON 序列化值时返回清晰中文错误", async () => {
  const fake = createFakeHostContext();
  let capturedCtx = null;
  const plugin = defineZeroFlowPlugin((ctx) => {
    capturedCtx = ctx;
    ctx.tool("bad_symbol", { description: "返回 Symbol" }, () => Symbol("nope"));
    ctx.tool("bad_fn", { description: "返回函数" }, () => () => {});
  });
  const inst = await plugin.init(fake.ctx);

  await assert.rejects(
    () => capturedCtx.storage.set("k", Symbol("s")),
    (err) => err instanceof TypeError && /无法序列化为合法 JSON/.test(err.message),
  );
  await assert.rejects(
    () => capturedCtx.storage.set("k", () => 1),
    (err) => err instanceof TypeError && /无法序列化为合法 JSON/.test(err.message),
  );

  for (const toolName of ["bad_symbol", "bad_fn"]) {
    const rep = await inst.invoke({
      method: "execute-tool",
      payload: encodeCborValue(EXEC_TOOL_ARGS, { toolName, argsJson: "{}", ctxJson: "{}" }),
      codec: Codec.CBOR,
    });
    const decoded = decodeCborValue(RES_STR, rep.payload);
    assert.equal(decoded.tag, "err");
    assert.match(decoded.val, /无法序列化为合法 JSON/);
  }
});

// ─────────────────────────── zeroflow:ui@1.0.0 UI 插槽测试 ───────────────────────────

const UI_LAYER_DESC = { k: "enum", cases: ["declarative", "iframe"] };
const UI_SLOT_KIND_DESC = {
  k: "enum",
  cases: [
    "sidebar",
    "drawer-tab",
    "node-inspector",
    "statusbar-item",
    "message-card",
    "node-summary",
  ],
};
const UI_SLOT_DESC = {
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
};
const RES_UI_SLOTS = { k: "result", ok: { k: "list", elem: UI_SLOT_DESC }, err: STR };
const RENDER_DECL_ARGS = {
  k: "record",
  fields: [
    { wit: "slot-id", js: "slotId", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
};
const INVOKE_UI_ACTION_ARGS = {
  k: "record",
  fields: [
    { wit: "slot-id", js: "slotId", ty: STR, optional: false },
    { wit: "action-id", js: "actionId", ty: STR, optional: false },
    { wit: "payload-json", js: "payloadJson", ty: STR, optional: false },
    { wit: "ctx-json", js: "ctxJson", ty: STR, optional: false },
  ],
};

test("ctx.uiSlot 支持 list-ui-slots / render-declarative / invoke-action CBOR 编解码与按需注册反注册", async () => {
  let cancelDrawer = null;
  const plugin = defineZeroFlowPlugin((ctx) => {
    ctx.tool("echo", { description: "回声" }, async (a) => a);

    // 风格 1：分离 handlers 参数
    ctx.uiSlot(
      "Jira-Board",
      {
        kind: "sidebar",
        layer: "declarative",
        title: "Jira 看板",
        icon: "kanban",
        order: 10,
      },
      {
        async render(uiCtx) {
          return { title: "Jira 看板", workspace: uiCtx.workspace_id };
        },
        async onAction(actionId, payload, uiCtx) {
          return { action: actionId, id: payload.id, flow: uiCtx.flow_id };
        },
      },
    );

    // 风格 2：spec 内联 handler + entry 别名
    cancelDrawer = ctx.uiSlot("live-graph", {
      kind: "drawer-tab",
      layer: "iframe",
      title: "实时图",
      entry: "ui/dist/index.html",
      order: 20,
      async onAction(actionId, payload) {
        return { iframeAction: actionId, target: payload.target };
      },
    });
  });

  const fake = createFakeHostContext();
  const inst = await plugin.init(fake.ctx);

  // 混合插件同时注册 zeroflow.extension 与 zeroflow.ui
  assert.deepEqual(
    fake.registered.map((r) => r.interface),
    ["zeroflow.extension/extension@1.0.0", "zeroflow.ui/ui-provider@1.0.0"],
  );

  // 1. list-ui-slots
  const listRep = await inst.invoke({
    method: "list-ui-slots",
    payload: encodeCborValue(EMPTY_REC, {}),
    codec: Codec.CBOR,
  });
  const listRes = decodeCborValue(RES_UI_SLOTS, listRep.payload);
  assert.equal(listRes.tag, "ok");
  assert.deepEqual(listRes.val, [
    {
      slotId: "jira-board",
      kind: "sidebar",
      layer: "declarative",
      title: "Jira 看板",
      icon: "kanban",
      entryRelPath: null,
      order: 10,
    },
    {
      slotId: "live-graph",
      kind: "drawer-tab",
      layer: "iframe",
      title: "实时图",
      icon: null,
      entryRelPath: "ui/dist/index.html",
      order: 20,
    },
  ]);

  // 2. render-declarative（大小写不敏感匹配 slot-id）
  const renderRep = await inst.invoke({
    method: "render-declarative",
    payload: encodeCborValue(RENDER_DECL_ARGS, {
      slotId: "JIRA-BOARD",
      ctxJson: JSON.stringify({ workspace_id: "ws-7" }),
    }),
    codec: Codec.CBOR,
  });
  const renderRes = decodeCborValue(RES_STR, renderRep.payload);
  assert.equal(renderRes.tag, "ok");
  assert.deepEqual(JSON.parse(renderRes.val), { title: "Jira 看板", workspace: "ws-7" });

  // 对 iframe 插槽调用 render-declarative 返回 WitResult::Err
  const badRenderRep = await inst.invoke({
    method: "render-declarative",
    payload: encodeCborValue(RENDER_DECL_ARGS, { slotId: "live-graph", ctxJson: "{}" }),
    codec: Codec.CBOR,
  });
  const badRenderRes = decodeCborValue(RES_STR, badRenderRep.payload);
  assert.equal(badRenderRes.tag, "err");
  assert.match(badRenderRes.val, /不支持声明式渲染/);

  // 3. invoke-action（L1 与 L2 均打通）
  const act1Rep = await inst.invoke({
    method: "invoke-action",
    payload: encodeCborValue(INVOKE_UI_ACTION_ARGS, {
      slotId: "jira-board",
      actionId: "open",
      payloadJson: JSON.stringify({ id: "ZF-1" }),
      ctxJson: JSON.stringify({ flow_id: "f-2" }),
    }),
    codec: Codec.CBOR,
  });
  const act1Res = decodeCborValue(RES_STR, act1Rep.payload);
  assert.equal(act1Res.tag, "ok");
  assert.deepEqual(JSON.parse(act1Res.val), { action: "open", id: "ZF-1", flow: "f-2" });

  const act2Rep = await inst.invoke({
    method: "invoke-action",
    payload: encodeCborValue(INVOKE_UI_ACTION_ARGS, {
      slotId: "live-graph",
      actionId: "zoom",
      payloadJson: JSON.stringify({ target: "node-a" }),
      ctxJson: "{}",
    }),
    codec: Codec.CBOR,
  });
  const act2Res = decodeCborValue(RES_STR, act2Rep.payload);
  assert.equal(act2Res.tag, "ok");
  assert.deepEqual(JSON.parse(act2Res.val), { iframeAction: "zoom", target: "node-a" });

  // 4. 提前取消单个 UI 插槽幂等生效
  cancelDrawer();
  cancelDrawer();
  const listAfterCancel = decodeCborValue(
    RES_UI_SLOTS,
    (
      await inst.invoke({
        method: "list-ui-slots",
        payload: encodeCborValue(EMPTY_REC, {}),
        codec: Codec.CBOR,
      })
    ).payload,
  );
  assert.equal(listAfterCancel.tag, "ok");
  assert.equal(listAfterCancel.val.length, 1);

  // 5. EffectScope 销毁时两个接口注册均主动反注册
  await fake.ctx.disposeEffects();
  assert.deepEqual(fake.unregistered, [2n, 1n]);
});

test("纯 UI 插件按需仅注册 zeroflow.ui/ui-provider@1.0.0 且异常统一封装为 WitResult::Err", async () => {
  const plugin = defineZeroFlowPlugin((ctx) => {
    ctx.uiSlot("broken", {
      kind: "statusbar-item",
      layer: "declarative",
      title: "故障徽标",
      render() {
        throw new Error("渲染故意失败");
      },
      onAction() {
        throw new Error("动作故意失败");
      },
    });
    ctx.uiSlot("no-handlers", {
      kind: "message-card",
      title: "无处理器卡片",
    });
  });

  const fake = createFakeHostContext();
  const inst = await plugin.init(fake.ctx);

  assert.deepEqual(
    fake.registered.map((r) => r.interface),
    ["zeroflow.ui/ui-provider@1.0.0"],
  );

  // 业务异常封装为 WitResult::Err
  const rErr = decodeCborValue(
    RES_STR,
    (
      await inst.invoke({
        method: "render-declarative",
        payload: encodeCborValue(RENDER_DECL_ARGS, { slotId: "broken", ctxJson: "{}" }),
        codec: Codec.CBOR,
      })
    ).payload,
  );
  assert.equal(rErr.tag, "err");
  assert.match(rErr.val, /渲染故意失败/);

  const aErr = decodeCborValue(
    RES_STR,
    (
      await inst.invoke({
        method: "invoke-action",
        payload: encodeCborValue(INVOKE_UI_ACTION_ARGS, {
          slotId: "broken",
          actionId: "click",
          payloadJson: "{}",
          ctxJson: "{}",
        }),
        codec: Codec.CBOR,
      })
    ).payload,
  );
  assert.equal(aErr.tag, "err");
  assert.match(aErr.val, /动作故意失败/);

  // 缺失 render / onAction 同样返回清晰 WitResult::Err
  const noRender = decodeCborValue(
    RES_STR,
    (
      await inst.invoke({
        method: "render-declarative",
        payload: encodeCborValue(RENDER_DECL_ARGS, { slotId: "no-handlers", ctxJson: "{}" }),
        codec: Codec.CBOR,
      })
    ).payload,
  );
  assert.equal(noRender.tag, "err");
  assert.match(noRender.val, /未注册 render/);

  const noAction = decodeCborValue(
    RES_STR,
    (
      await inst.invoke({
        method: "invoke-action",
        payload: encodeCborValue(INVOKE_UI_ACTION_ARGS, {
          slotId: "no-handlers",
          actionId: "click",
          payloadJson: "{}",
          ctxJson: "{}",
        }),
        codec: Codec.CBOR,
      })
    ).payload,
  );
  assert.equal(noAction.tag, "err");
  assert.match(noAction.val, /未注册 onAction/);

  await fake.ctx.disposeEffects();
  assert.deepEqual(fake.unregistered, [1n]);
});
