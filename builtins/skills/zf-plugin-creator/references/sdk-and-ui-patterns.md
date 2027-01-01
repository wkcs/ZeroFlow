# `@zeroflow/plugin-sdk` 与 L1 / L2 UI 面板完整开发范式

本参考手册中的所有接口名称、方法签名、字段结构与通信协议均严格对应 ZeroFlow v9.0 源码（`packages/zeroflow-plugin-sdk/src/index.mjs`、`crates/zf-host/src/extension_hub.rs` 与 `apps/desktop/src/components/plugins/`），可直接复制运行。

---

## 1. `package.json` 完整声明范式

免构建 JS/TS 插件由 ZeroFlow 内置的 `@zeroflow/plugin-sdk` 虚拟模块驱动，无需提前运行 `npm install` 或打包器。关键约束：
- 必须设置 `"type": "module"` 与 `"main": "./index.mjs"`（TypeScript 免构建使用 `"main": "./index.ts"`，需 Node 22+ 原生 strip-types 语法）；
- 使用 `"zeroflow"` 键声明扩展接口、宿主能力依赖与最小权限集；
- 若注册任何 `ctx.uiSlot`，必须在 `provides` 中加入 `"zeroflow.ui/ui-provider@1.0.0"`；
- 若调用 `ctx.storage` / `ctx.secrets` / `ctx.workspace` / `ctx.flows` / `ctx.notify` / `ctx.llm`，必须在 `requires` 中声明 `"zeroflow.host/host-api@^1.0"`。

```json
{
  "name": "@acme/release-assistant",
  "version": "0.1.0",
  "description": "ZeroFlow 发布巡检全栈示例插件（含工具、命令、钩子、节点与 L1/L2 UI）",
  "type": "module",
  "main": "./index.mjs",
  "zeroflow": {
    "displayName": "发布巡检助手",
    "loader": "js",
    "provides": [
      "zeroflow.extension/extension@1.0.0",
      "zeroflow.ui/ui-provider@1.0.0"
    ],
    "requires": [
      "zeroflow.host/host-api@^1.0"
    ],
    "permissions": {
      "net": ["api.example.com"]
    }
  }
}
```

> 说明：仅在确实需要访问外网、文件系统或子进程时才声明 `permissions`；声明敏感权限后，首次安装或 `zf plugin dev` 时宿主会要求人工复核并传入 `--approve-permissions`。无外网请求时省略 `permissions` 即可免审批加载。

---

## 2. `defineZeroFlowPlugin(ctx => { ... })` 全量真实 API

`defineZeroFlowPlugin` 支持传入 `async (ctx) => { ... }` 函数或 `{ setup(ctx), stop?(ctx) }` 对象。所有注册均自动挂载至 `EffectScope`，热卸载/热重载时原子清理，零状态残留。

### 2.1 完整插件入口示例（`index.mjs`）

```javascript
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin(async (ctx) => {
  let checkCount = 0;

  // 1. 注册自定义工具（宿主自动命名空间化为 `<plugin_slug>__<name>`；严禁含 `__` 或宿主保留名）
  ctx.tool(
    "inspect_release",
    {
      description: "检查当前发布版本号与配置摘要",
      inputSchema: {
        type: "object",
        properties: {
          tag: { type: "string", description: "待检查的版本标签" },
        },
      },
    },
    async (args, execCtx) => {
      const cfg = ctx.config();
      checkCount += 1;
      await ctx.storage.set("last_check", {
        tag: args.tag ?? "latest",
        count: checkCount,
      });
      return {
        ok: true,
        tag: args.tag ?? "latest",
        env: cfg.environment ?? "staging",
        check_count: checkCount,
        workspace_id: execCtx.workspace_id ?? null,
      };
    },
  );

  // 2. 注册斜杠命令（宿主统一规范化为小写 `/cmd`，仅允许 [a-zA-Z0-9_-]）
  ctx.command(
    "/release-check",
    {
      description: "执行一次快速发布巡检并记录到插件隔离存储",
      argumentHint: "[tag]",
    },
    async (args, cmdCtx) => {
      const tag = args.trim() || "HEAD";
      const tokenConfigured = Boolean(await ctx.secrets.get("api_token"));
      await ctx.storage.set("last_cmd_tag", tag);
      await ctx.notify({
        title: "发布巡检完成",
        summary: `标签 ${tag} 检查通过（来源：${cmdCtx.source ?? "cli"}）`,
        flowId: cmdCtx.flow_id ?? null,
        level: "info",
      });
      return `发布巡检通过：tag=${tag}，密钥已配置=${tokenConfigured}`;
    },
  );

  // 3. 注册声明式生命周期钩子与事件监听
  // 合法钩子点仅限以下 8 个：
  // prompt:transform | node:before | node:after | tool:before | tool:after |
  // approval:before | flow:completed | flow:failed
  ctx.hook("prompt:transform", { priority: 50 }, async (payload) => {
    return payload;
  });

  ctx.on("flow:completed", async (payload) => {
    ctx.log("info", `收到工作流完成事件：${JSON.stringify(payload)}`);
  });

  // 4. 注册自定义工作流节点（nodeType 必须以 `plugin:` 开头防内置节点碰撞）
  ctx.workflowNode(
    "plugin:release-gate",
    {
      displayName: "发布门禁校验",
      description: "验证目标版本是否满足发布前置条件",
      inputSchema: {
        type: "object",
        properties: { tag: { type: "string" } },
      },
      outputSchema: {
        type: "object",
        properties: { passed: { type: "boolean" } },
      },
    },
    async (input) => {
      return { passed: Boolean(input.tag), tag: input.tag ?? null };
    },
  );

  // 5. 注册设置表单 Schema（敏感字段必须标注 `"x-secret": true`，自动加密落入 SecretVault）
  ctx.settingsSchema({
    type: "object",
    properties: {
      environment: {
        type: "string",
        title: "默认环境",
        default: "staging",
        enum: ["staging", "production"],
      },
      api_token: {
        type: "string",
        title: "发布平台令牌",
        description: "安全存储于宿主 SecretVault，绝不以明文落盘",
        "x-secret": true,
      },
    },
  });

  // 6. 监听非敏感配置热更新
  ctx.onConfigChange((nextConfig) => {
    ctx.log("info", `配置已热更新，当前环境：${nextConfig.environment ?? "staging"}`);
  });

  // 7. 注册 L1 声明式桌面端 UI 插槽（零 XSS，100% 复用 ZeroFlow 原生组件与主题令牌）
  ctx.uiSlot(
    "release-overview",
    {
      kind: "sidebar",
      layer: "declarative",
      title: "发布巡检概览",
      icon: "sparkles",
      order: 10,
    },
    {
      async render(uiCtx) {
        const last = await ctx.storage.get("last_check");
        return {
          title: "发布巡检概览",
          subtitle: "L1 声明式原生面板",
          badge: { text: "运行中", tone: "ok" },
          summary: "无需手写 CSS，自动适配 ZeroFlow 亮/暗模式与紧凑密度。",
          blocks: [
            {
              type: "metrics",
              items: [
                { label: "巡检次数", value: String(checkCount), tone: "accent" },
                { label: "最近标签", value: last?.tag ?? "暂无", tone: "info" },
              ],
            },
            {
              type: "notice",
              tone: "info",
              content: "所有敏感令牌均托管于 SecretVault，不会向 UI 面板暴露明文。",
            },
            {
              type: "badges",
              items: [
                { label: "L1 声明式", tone: "ok" },
                { label: ctx.pluginId(), tone: "neutral", mono: true },
              ],
            },
            {
              type: "kv",
              title: "当前上下文",
              items: [
                { label: "工作空间", value: uiCtx.workspace_id ?? "全局", mono: true },
                { label: "工作流", value: uiCtx.flow_id ?? "未绑定", mono: true },
              ],
            },
            {
              type: "list",
              title: "快捷检查项",
              items: [
                {
                  id: "chk-1",
                  title: "执行一次巡检计数",
                  subtitle: "触发 onAction 并刷新视图",
                  badge: "就绪",
                  badge_tone: "ok",
                  action_id: "run_check",
                  action_label: "立即执行",
                  payload: { source: "list" },
                },
              ],
            },
            {
              type: "text",
              content: "可点击下方动作按钮直接回调插件 onAction。",
              muted: true,
            },
            {
              type: "actions",
              items: [
                {
                  action_id: "run_check",
                  label: "触发巡检",
                  variant: "primary",
                  payload: { source: "button" },
                },
                {
                  action_id: "reset_counter",
                  label: "重置计数",
                  variant: "secondary",
                },
              ],
            },
          ],
        };
      },
      async onAction(actionId, payload) {
        if (actionId === "run_check") {
          checkCount += 1;
          return { ok: true, actionId, checkCount, payload };
        }
        if (actionId === "reset_counter") {
          checkCount = 0;
          return { ok: true, actionId, checkCount };
        }
        return { ok: false, error: `未知动作: ${actionId}` };
      },
    },
  );

  // 8. 注册 L2 隔离 iframe 微前端面板（入口路径必须严格位于 `ui/` 目录下）
  ctx.uiSlot(
    "release-workbench",
    {
      kind: "drawer-tab",
      layer: "iframe",
      title: "发布交互面板",
      icon: "panel-right",
      entry: "ui/dist/index.html",
      order: 20,
    },
    {
      async onAction(actionId, payload) {
        if (actionId === "ping") {
          return {
            ok: true,
            checkCount,
            echo: payload?.note ?? "pong",
            timestamp: new Date().toISOString(),
          };
        }
        if (actionId === "increment") {
          checkCount += 1;
          return { ok: true, checkCount };
        }
        return { ok: false, error: `未知动作: ${actionId}` };
      },
    },
  );
});
```

### 2.2 全部宿主逆向能力速查（`ctx.*`）

| 能力 | 真实方法签名 | 说明 |
| --- | --- | --- |
| 隔离 KV 存储 | `ctx.storage.get(key)` / `set(key, value)` / `delete(key)` / `list(prefix?)` | 按插件隔离存储 JSON 值 |
| 加密密钥库 | `ctx.secrets.get(name)` / `set(name, value)` | 对应 `x-secret: true` 密钥隔离读写 |
| 桌面通知 | `ctx.notify({ title, summary, flowId?, level? })` | 向桌面端发送通知卡片 |
| 工作区只读 | `ctx.workspace.readFile(workspaceId, relPath)` / `diff(workspaceId, flowId?)` | 读取受控工作区文件与 Diff |
| 工作流查询 | `ctx.flows.get(flowId)` / `list(workspaceId?)` | 查询工作流详情与清单 |
| 模型补全 | `ctx.llm.complete({ prompt, runtimeId?, model?, systemPrompt? })` | 调用宿主统一 LLM 通道 |
| 生命周期与配置 | `ctx.pluginId()` / `ctx.config()` / `ctx.log(level, msg)` / `ctx.effect(fn)` / `ctx.timer(ms, fn)` | 热卸载时自动清理副作用与定时器 |

---

## 3. L1 声明式 UI 插槽位置与 7 种区块契约

### 3.1 合法插槽位置（`kind`）
- `sidebar`：桌面端左侧边栏导航视图
- `drawer-tab`：项目会话/工作台右侧抽屉标签页
- `node-inspector`：工作流节点属性面板区域
- `statusbar-item`：侧栏底部状态指示项（支持返回极简形态 `{ label, value?, tone?, tooltip?, action_id?, payload? }`）
- `message-card`：对话流扩展消息卡片
- `node-summary`：节点执行摘要区

### 3.2 7 种 L1 声明式区块（`blocks`）
所有字段均经 `normalizeDeclarativeUiDocument` 严格清洗，零原始 HTML 透传：
1. `text`：`{ type: "text", content: string, muted?: boolean }`
2. `notice`：`{ type: "notice", tone: "neutral"|"info"|"ok"|"warn"|"err", content: string }`
3. `badges`：`{ type: "badges", items: [{ label, tone: "neutral"|"accent"|"ok"|"warn"|"err"|"info"|"dynamic", mono?: boolean }] }`
4. `kv`：`{ type: "kv", title?: string, items: [{ label, value, mono?: boolean }] }`
5. `metrics`：`{ type: "metrics", items: [{ label, value, hint?: string, tone? }] }`
6. `list`：`{ type: "list", title?: string, items: [{ id, title, subtitle?, badge?, badge_tone?, action_id?, action_label?, payload? }] }`
7. `actions`：`{ type: "actions", items: [{ action_id, label, variant: "primary"|"secondary"|"ghost"|"danger", payload? }] }`

---

## 4. L2 `ui/dist/index.html` 隔离微前端面板完整参考模板

安全与主题红线：
- 运行于 `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" />`（无 `allow-same-origin`）；
- 静态资源经 `zf-plugin://` 协议严格限制在插件 `ui/` 目录内，CSP 默认 `connect-src 'none'`；
- **严禁直接访问宿主全局对象或任何未授权内部 API**；仅当 `ev.source === window.parent` 时接受首次 `zf:init`，锁定 `ev.source`、`nonce` 与 `--zf-*` CSS 令牌，监听 `zf:theme` 实时切换亮/暗双模式，再经 `ev.source.postMessage` 发送 `zf:ready`、`zf:action`、`zf:get-config`、`zf:toast`、`zf:open-external`。
- 请在页面加载完成前注册 `message` 监听器，收到初始化后用携带 `nonce` 的 `zf:ready` 确认连接。若旧插件延迟注册监听器并错过首条初始化，可发送同频道、不含 `nonce` 字段的 `zf:ready`。宿主仅在原入口文档端口已绑定、页面加载完成且尚未收到任何有效带凭据消息时，沿原端口补发一次 `zf:init`。页面导航或自行重载后需要通过宿主刷新面板重新授权。

```html
<!doctype html>
<html lang="zh-Hans">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>ZeroFlow 插件隔离面板</title>
  <style>
    :root {
      color-scheme: light dark;
    }
    * {
      box-sizing: border-box;
    }
    body {
      margin: 0;
      padding: var(--zf-card-pad, 16px);
      font-family: var(--zf-font-sans, system-ui, -apple-system, sans-serif);
      font-size: var(--zf-text-sm, 13px);
      line-height: 1.5;
      background: var(--zf-bg-canvas, Canvas);
      color: var(--zf-text-primary, CanvasText);
    }
    .panel {
      display: flex;
      flex-direction: column;
      gap: var(--zf-space-3, 12px);
      padding: var(--zf-card-pad, 16px);
      border-radius: var(--zf-radius-lg, 12px);
      background: var(--zf-bg-surface, Canvas);
      border: 1px solid var(--zf-border-subtle, GrayText);
    }
    .title-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: var(--zf-space-2, 8px);
    }
    h1 {
      margin: 0;
      font-size: var(--zf-text-md, 15px);
      font-weight: 600;
    }
    .badge {
      padding: 2px 8px;
      border-radius: var(--zf-radius-sm, 6px);
      font-size: var(--zf-text-xs, 12px);
      font-weight: 500;
      background: var(--zf-accent-soft, ButtonFace);
      color: var(--zf-accent, ButtonText);
      border: 1px solid var(--zf-accent-border, GrayText);
    }
    .muted {
      margin: 0;
      font-size: var(--zf-text-xs, 12px);
      color: var(--zf-text-muted, GrayText);
    }
    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: var(--zf-space-2, 8px);
    }
    button {
      cursor: pointer;
      border-radius: var(--zf-radius-md, 8px);
      padding: 6px 12px;
      font-size: var(--zf-text-xs, 12px);
      font-weight: 500;
      border: 1px solid var(--zf-border-default, GrayText);
      background: var(--zf-bg-elevated, ButtonFace);
      color: var(--zf-text-primary, ButtonText);
      transition: background-color 140ms ease, border-color 140ms ease;
    }
    button.primary {
      background: var(--zf-accent, Highlight);
      color: var(--zf-accent-fg, HighlightText);
      border-color: var(--zf-accent, Highlight);
    }
    button:focus-visible {
      outline: 2px solid var(--zf-focus-ring, Highlight);
      outline-offset: 1px;
    }
    pre {
      margin: 0;
      padding: var(--zf-space-3, 12px);
      border-radius: var(--zf-radius-md, 8px);
      background: var(--zf-bg-inset, Canvas);
      border: 1px solid var(--zf-border-subtle, GrayText);
      font-family: var(--zf-font-mono, ui-monospace, monospace);
      font-size: var(--zf-text-xs, 12px);
      overflow: auto;
      white-space: pre-wrap;
      word-break: break-word;
    }
  </style>
</head>
<body>
  <main class="panel">
    <div class="title-row">
      <h1 id="panel-title">插件交互面板</h1>
      <span id="mode-badge" class="badge">等待握手…</span>
    </div>
    <p class="muted">本面板运行在受控隔离沙箱中，自动同步 ZeroFlow 亮/暗主题与设计令牌。</p>
    <div class="actions">
      <button id="btn-ping" class="primary" type="button">触发插件动作</button>
      <button id="btn-config" type="button">读取脱敏配置</button>
      <button id="btn-toast" type="button">发送提示</button>
    </div>
    <pre id="output">等待宿主下发 zf:init 握手…</pre>
  </main>

  <script>
    (() => {
      const CHANNEL = "zeroflow-plugin-ui";
      let hostSource = null;
      let sessionNonce = "";
      let reqSeq = 0;
      const pending = new Map();

      const outputEl = document.getElementById("output");
      const modeBadgeEl = document.getElementById("mode-badge");
      const titleEl = document.getElementById("panel-title");

      function applyTheme(themePayload) {
        if (!themePayload || typeof themePayload !== "object") return;
        const root = document.documentElement;
        if (typeof themePayload.mode === "string") {
          root.dataset.mode = themePayload.mode;
          modeBadgeEl.textContent = themePayload.mode === "dark" ? "暗色模式" : "亮色模式";
        }
        if (typeof themePayload.theme === "string") {
          root.dataset.theme = themePayload.theme;
        }
        if (typeof themePayload.density === "string") {
          root.dataset.density = themePayload.density;
        }
        const tokens = themePayload.tokens;
        if (tokens && typeof tokens === "object") {
          for (const [name, value] of Object.entries(tokens)) {
            if (name.startsWith("--zf-") && typeof value === "string") {
              root.style.setProperty(name, value);
            }
          }
        }
      }

      function postToHost(payload) {
        if (!hostSource || typeof hostSource.postMessage !== "function" || !sessionNonce) {
          throw new Error("尚未完成宿主 zf:init 安全握手");
        }
        hostSource.postMessage(
          Object.assign({ channel: CHANNEL, nonce: sessionNonce }, payload),
          "*",
        );
      }

      function invokeRpc(type, extra) {
        return new Promise((resolve, reject) => {
          const requestId = `req-${Date.now()}-${++reqSeq}`;
          pending.set(requestId, { resolve, reject });
          try {
            postToHost(Object.assign({ type, requestId }, extra || {}));
          } catch (err) {
            pending.delete(requestId);
            reject(err);
          }
        });
      }

      window.addEventListener("message", (ev) => {
        const msg = ev.data;
        if (!msg || typeof msg !== "object" || msg.channel !== CHANNEL) return;

        if (msg.type === "zf:init" && typeof msg.nonce === "string" && msg.nonce.length > 0) {
          if (hostSource || ev.source !== window.parent) return;
          hostSource = ev.source;
          sessionNonce = msg.nonce;
          if (typeof msg.pluginName === "string") {
            titleEl.textContent = msg.pluginName;
          }
          applyTheme(msg.theme);
          outputEl.textContent = JSON.stringify(
            { status: "connected", pluginName: msg.pluginName, slotId: msg.slotId, context: msg.context ?? {} },
            null,
            2,
          );
          postToHost({ type: "zf:ready" });
          return;
        }

        if (!hostSource || ev.source !== hostSource || !sessionNonce || msg.nonce !== sessionNonce) return;

        if (msg.type === "zf:theme") {
          applyTheme(msg.theme);
          return;
        }

        if (msg.type === "zf:context") {
          outputEl.textContent = JSON.stringify({ event: "zf:context", context: msg.context ?? {} }, null, 2);
          return;
        }

        if (msg.type === "zf:response" && typeof msg.requestId === "string") {
          const entry = pending.get(msg.requestId);
          if (!entry) return;
          pending.delete(msg.requestId);
          if (msg.ok) {
            entry.resolve(msg.result);
          } else {
            entry.reject(new Error(String(msg.error ?? "插件 RPC 调用失败")));
          }
        }
      });

      document.getElementById("btn-ping").addEventListener("click", async () => {
        try {
          const res = await invokeRpc("zf:action", { actionId: "ping", payload: { note: "from-l2" } });
          outputEl.textContent = JSON.stringify(res, null, 2);
        } catch (err) {
          outputEl.textContent = `动作失败：${String(err)}`;
        }
      });

      document.getElementById("btn-config").addEventListener("click", async () => {
        try {
          const cfg = await invokeRpc("zf:get-config");
          outputEl.textContent = JSON.stringify(cfg, null, 2);
        } catch (err) {
          outputEl.textContent = `读取配置失败：${String(err)}`;
        }
      });

      document.getElementById("btn-toast").addEventListener("click", () => {
        try {
          postToHost({ type: "zf:toast", level: "ok", message: "L2 隔离面板白名单通信正常" });
        } catch (err) {
          outputEl.textContent = `发送提示失败：${String(err)}`;
        }
      });
    })();
  </script>
</body>
</html>
```

---

## 5. `zf plugin` 开发者体验 CLI 速查

| 命令 | 用途 |
| --- | --- |
| `zf plugin init <name> --lang js --with-ui --dir <dir>` | 一键生成免构建 JS + L1/L2 UI 全栈脚手架 |
| `zf plugin init <name> --lang ts --with-ui --dir <dir>` | 生成 Node 22+ 原生 strip-types TS 脚手架 |
| `zf plugin init <name> --lang rust --dir <dir>` | 生成 `schema = 2` 原生 Rust 插件骨架 |
| `zf plugin dev <dir> --once --format json` | 单次热加载 + L1/L2 烟雾自测（严格服从 `SecurityPolicy`） |
| `zf plugin dev <dir> --poll-ms 500` | 持续轮询文件变更自动热重载，`Ctrl-C` 优雅退出 |
| `zf plugin ext [name] --format json` | 检查已索引工具、命令、钩子、节点、设置 Schema 与 UI 插槽 |
| `zf plugin cmd /<cmd> [args...] --format json` | 直接在终端测试插件斜杠命令 |
| `zf plugin bundle export --id <id> --name <name> --out <file>` | 导出脱敏环境组合包（`zf.bundle`） |
