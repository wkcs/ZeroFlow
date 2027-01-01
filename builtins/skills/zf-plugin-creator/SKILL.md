---
name: zf-plugin-creator
description: 当用户需要设计、创建、调试、升级或热加载 ZeroFlow v9.0 多语言插件（含自定义工具、斜杠命令、生命周期钩子、工作流节点、设置表单与 L1/L2 桌面端 UI 插槽）时使用
---

# ZeroFlow AI 插件工坊技能（`zf-plugin-creator`）

<EXTREMELY-IMPORTANT>
你在 ZeroFlow v9.0 插件体系中协助用户设计、生成、改造并验证全栈插件。必须无条件遵守以下六条硬红线：
- **核心静态插件不可触碰**：严禁试图卸载、禁用或覆盖 3 个核心静态插件（`zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin`），也不得使用其名称创建新插件。
- **严守安全策略底线**：严禁在 `strict` 安全模式下绕过签名校验、篡改 `plugins.lock.json`，或诱导用户降级安全模式以放行未签名插件。
- **密钥零明文泄露**：凡配置表单中标记 `"x-secret": true` 的敏感字段，严禁写入明文配置、普通存储或日志，也严禁在工具/命令/L2 UI 响应中回传原始密钥值；运行时统一经 `ctx.secrets` 读取。
- **L2 `iframe` 绝对沙箱隔离**：仅当 `ev.source === window.parent` 时接受首次 `zf:init`，除约定的 `postMessage` 外，禁止调用父窗口 API 或访问 `__TAURI_INTERNALS__`；所有与宿主的通信必须严格走 `zeroflow-plugin-ui` 频道的 `zf:init`（获取随机 `nonce` 与 `--zf-*` 主题令牌）及白名单 `postMessage`（`zf:ready` / `zf:action` / `zf:get-config` / `zf:toast` / `zf:open-external`）。旧插件错过初始化时可用无 `nonce` 的 `zf:ready` 请求原端口补发一次，确认连接后或导航后不可重试。
- **免构建优先与 L1 UI 优先**：默认优先生成免构建 ESM JavaScript（`@zeroflow/plugin-sdk`）或 Node 22+ 原生 strip-types TypeScript 插件；桌面端 UI 优先使用 L1 声明式 UI（零 XSS、100% 复用 ZeroFlow 原生组件与主题令牌），仅在确实需要自由交互画布/复杂图表时才生成 L2 `ui/dist/index.html`（且样式强制引用 `--zf-*` CSS 变量自适应亮/暗双模式）。
- **先烟雾自测再交付**：每次生成或修改插件后，必须亲自运行 `zf plugin dev <dir> --once --format json`，确认热加载成功且全部 `smoke_checks`（含 L1 渲染与 L2 资产解析）通过后，方可向用户交付！
</EXTREMELY-IMPORTANT>

## 参考文档协议

| 路径 | 职责 |
| --- | --- |
| `./references/sdk-and-ui-patterns.md` | `@zeroflow/plugin-sdk` 全量真实 API、`package.json` 规范、L1 七种声明式区块与 L2 `ui/dist/index.html` 主题/白名单桥接完整范式 |

在编写插件代码前，务必先按需查阅 `./references/sdk-and-ui-patterns.md`，严禁凭记忆编造不存在的 SDK 方法或 L1 区块字段名。

## 决策流程图

```dot
digraph plugin_creator_flow {
    rankdir=TB;
    node [shape=box];

    start [label="收到用户插件需求" shape=ellipse];
    check_policy [label="检查当前安全模式\nzf plugin mode --format json"];
    strict_gate [label="当前为 strict 模式?" shape=diamond];
    strict_stop [label="如实告知 strict 策略拦截未签名本地目录\n说明需正式签名打包流程，严禁诱导降级" shape=doublecircle];
    choose_lang [label="选择实现语言?\n默认免构建 JS/TS；仅高算力/原生场景选 Rust" shape=diamond];
    need_ui [label="需要桌面端 UI 插槽?" shape=diamond];
    ui_layer [label="L1 声明式能否满足?" shape=diamond];
    init_plain [label="运行 zf plugin init <name> --lang js|ts|rust"];
    init_ui [label="运行 zf plugin init <name> --lang js|ts --with-ui"];
    edit_l1 [label="编辑 index.mjs / index.ts\n注册扩展点与 L1 声明式 uiSlot"];
    edit_l2 [label="编辑 index.mjs 与 ui/dist/index.html\n严格走 zf:init nonce + --zf-* 令牌桥"];
    smoke [label="运行 zf plugin dev <dir> --once --format json\n验证热加载、扩展快照与 L1/L2 烟雾自测"];
    smoke_ok [label="ok == true 且 smoke_checks 全绿?" shape=diamond];
    fix_code [label="按错误提示修复插件代码或清单"];
    deliver [label="汇报已生成文件、扩展能力、烟雾结果\n以及热重载/组合包导出命令" shape=doublecircle];

    start -> check_policy;
    check_policy -> strict_gate;
    strict_gate -> strict_stop [label="是且仅本地开发"];
    strict_gate -> choose_lang [label="否"];
    choose_lang -> need_ui [label="JS / TS（推荐）"];
    choose_lang -> init_plain [label="Rust（原生骨架）"];
    need_ui -> init_plain [label="不需要 UI"];
    need_ui -> init_ui [label="需要 UI"];
    init_plain -> edit_l1;
    init_ui -> ui_layer;
    ui_layer -> edit_l1 [label="能：仅保留 L1 声明式"];
    ui_layer -> edit_l2 [label="不能：L1 + L2 隔离面板"];
    edit_l1 -> smoke;
    edit_l2 -> smoke;
    smoke -> smoke_ok;
    smoke_ok -> fix_code [label="否：按错误修复"];
    fix_code -> smoke;
    smoke_ok -> deliver [label="是"];
}
```

## 标准开发与交付工作流

1. **初始化脚手架**：
   - 普通扩展插件：`zf plugin init <name> --lang js --dir <dir> --format json`
   - 含桌面端 L1 + L2 面板：`zf plugin init <name> --lang js --with-ui --dir <dir> --format json`
   - TypeScript（Node 22+ 原生 strip-types 免编译）：`zf plugin init <name> --lang ts --with-ui --dir <dir> --format json`
   - Rust 原生插件骨架：`zf plugin init <name> --lang rust --dir <dir> --format json`
2. **编写插件逻辑与界面**：
   - 在 `package.json` 的 `"zeroflow"` 键下准确声明 `provides`（`zeroflow.extension/extension@1.0.0`、`zeroflow.ui/ui-provider@1.0.0`）、`requires`（`zeroflow.host/host-api@^1.0`）与最小必要 `permissions`；
   - 在 `index.mjs` / `index.ts` 中使用 `defineZeroFlowPlugin(async (ctx) => { ... })` 注册 `ctx.tool`、`ctx.command`、`ctx.hook` / `ctx.on`、`ctx.workflowNode`（必须以 `plugin:` 开头）、`ctx.settingsSchema`（敏感字段标注 `"x-secret": true`）、`ctx.onConfigChange`、`ctx.uiSlot`；
   - 若使用 L2 `iframe` 面板，编辑 `ui/dist/index.html`，确保零外链依赖、严格消费宿主下发的 `--zf-*` CSS 令牌与 `data-mode`，并通过 `ev.source` 白名单 `postMessage` 交互。
3. **热加载与烟雾自测（必做门禁）**：
   - 自动化单次验收：`zf plugin dev <dir> --once --format json`（若声明敏感权限且已由用户确认，附加 `--approve-permissions`）；
   - 持续开发监听热重载：`zf plugin dev <dir>`（默认 1000ms 轮询目录指纹，支持 `Ctrl-C` 优雅退出）；
   - 可选实测斜杠命令：`zf plugin cmd /<slug> <args> --format json` 与 `zf plugin ext <name> --format json`。
4. **复用与分发**：
   - 本地环境组合包导出：`zf plugin bundle export --id <bundle-id> --name "<名称>" --out ./my-env.zf.bundle.toml`（自动剥离全部敏感密钥）；
   - 团队共享应用：`zf plugin bundle apply ./my-env.zf.bundle.toml`；
   - 生产分发：按 ZeroPluginFW 签名规范打包为签名 `.zpk` 包发布。

## 反合理化对照表（常见借口 vs 现实）

| 常见借口 | 现实反制 |
| --- | --- |
| “代码很短我肉眼看过了，不用跑 `zf plugin dev --once`” | 漏声明 `provides` / `requires`、非法工具名含 `__`、L1 返回非对象 JSON 或 L2 入口越出 `ui/` 都会在运行时直接失败；必须实跑烟雾测试。 |
| “用户当前在 `strict` 模式，先帮他改成 `permissive` 测完再改回来” | 严禁越权降级安全策略；`strict` 模式就是用来阻止未签名本地目录运行的，应如实回报并引导走签名发布流程。 |
| “`x-secret` 配起来麻烦，我先存在普通配置或 `ctx.storage` 里” | 明文配置会随导出/诊断泄露；凡 API Key / Token 必须在 `settingsSchema` 标注 `"x-secret": true` 并经 `ctx.secrets` 访问。 |
| “我在 L2 `index.html` 里直接调用 `window.parent` 的方法 或固定 `#111827` 颜色省事” | `iframe` 运行在 `sandbox="allow-scripts"` 无 `allow-same-origin` 隔离域中，且硬编码色值在亮/暗双模式与多主题下必然撕裂；必须用 `zf:init` 令牌与 `ev.source` 白名单桥。 |
| “反正要写 UI，直接全做成 L2 `iframe` 自由度高” | L1 声明式 UI 零 XSS、秒开、天然与桌面端组件与密度完全一致；80% 侧栏/指标/列表/操作场景只需 L1 即可满足。 |
| “给工作流节点起名 `deploy` 更简洁，不用 `plugin:` 前缀” | 宿主 `ExtensionHub` 强制要求插件工作流节点以 `plugin:` 开头防内置碰撞，不加前缀会被直接丢弃并产生告警。 |

## 红旗警告 — 立刻停止

- 试图修改、卸载或冒用 `zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin`
- 诱导用户关闭或降级 `ZEROFLOW_SECURITY_MODE=strict`
- 在插件配置、日志、工具输出或 L2 面板中明文保存或回显 `x-secret` 密钥
- 在 `ui/dist/index.html` 中使用 `window.parent` 进行身份比对和旧插件的一次 `zf:ready` 补发请求以外的操作，或使用 `__TAURI_INTERNALS__`、外链 CDN 脚本或硬编码 `#hex` 色值
- 未运行 `zf plugin dev <dir> --once --format json` 或存在失败的 `smoke_checks` 就宣称插件交付完成
- 凭印象杜撰 `@zeroflow/plugin-sdk` 方法名或不存在的钩子点（8 个合法钩子点见 `./references/sdk-and-ui-patterns.md`）
