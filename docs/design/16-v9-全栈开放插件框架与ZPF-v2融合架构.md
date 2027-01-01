# 16 v9.0 全栈开放插件框架与 ZPF v2 融合架构

- 状态：阶段四实现与验收中。下文的目标与阶段划分保留原设计意图，运行方式以第 3、5、6 节为准。
- 日期：2026-12-31
- 关联决策：[ADR-012](../adr/ADR-012-全栈多语言插件架构与ZPF-v2深度集成.md)
- 底层规范：同级仓库 `ZeroPluginFW/docs/design/11-v2-开放生态与双安全模式重构总设计.md`、`ADR-019`、`ADR-020`

本文档定义 **ZeroFlow v9.0** 插件框架重构方案。目标是在**不抛弃 `ZeroPluginFW` (`zpf`)**、**100% 保留现有 3 个核心静态插件与 7 组基础设施契约兼容性**的前提下，深度融合 ZPF v2 的开放生态能力，为 ZeroFlow 赋予对标 DeepSeek Harness（`dsh` / Cordis）的全栈多语言扩展能力、npm / Cargo / GitHub / `.zpk` 一键安装体验、严格/宽松双安全模式以及桌面端分层 UI 扩展插槽。

---

## 1. 重构背景与目标

### 1.1 改造前的插件体系局限

1. **宿主仅允许 Rust `native` 动态库**：`crates/zf-host/src/zpf_host.rs` 目前硬性拒绝了所有非 `LoaderKind::Native` 的插件，`Cargo.toml` 也未引入 `zpf-loader-js`、`zpf-loader-wasm`、`zpf-loader-exec`、`zpf-dynamic` 与安装器；社区无法用 TypeScript、Wasm 或 Python 编写插件。
2. **宿主嵌入方式繁琐**：由于 ZPF v1 缺少嵌入式 API，当前 `zf-host` 被迫在启动期向磁盘写入 7 个假契约 `zpf.toml` 和临时 `zpf.app.toml`，并注册假驱动插件 `zf.host.driver` 来捕获 `HostContext`。
3. **分发渠道封闭**：`apps/desktop/src/views/PluginsView.tsx` 仅支持“选择包含 `zpf.toml` 与动态库的本地目录”，不支持从 npm、Cargo（crates.io / 私有 Registry）或 GitHub 直接安装。
4. **扩展面局限于底层基础设施适配器**：现有 `contracts/zeroflow.wit` 仅覆盖 `runtime`、`hook`、`vcs`、`checker`、`market`、`notifier`、`channel` 7 组契约，缺乏 DSH 式的**自定义工具、斜杠命令、全生命周期中间件、自定义工作流节点、声明式设置表单与桌面端 UI 扩展插槽**。

### 1.2 v9.0 核心目标

- **多语言平权**：社区可用 TypeScript（免构建）、Rust（Cargo / Wasm / 预编译 `.zpk`）或任意可执行文件扩展 ZeroFlow 的全部开放能力（含编写新的 Runtime 适配器与 IM 通道）。
- **工具一次编写、全 Runtime 通用**：充分发挥 ZeroFlow 多 Runtime 编排台优势——插件注册的自定义 Tool 由宿主统一聚合并注入受控 MCP Server，自动透传给 **Claude Code、Codex、OpenCode、DSH、Pi 等所有底层 Runtime**。
- **双安全模式**：默认采用 `permissive`（开放社区生态），政企/内网部署可通过系统策略文件或环境变量单向锁定为 `strict`（强签名、来源白名单、禁运行期源码编译、强锁文件）。
- **严守工程与视觉红线**：3 个核心静态必须插件（`zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin`）禁止卸载；UI 扩展与插件管理页严格遵循 `AGENTS.md` 中的 Modern UI 设计规范与三层 `--zf-*` 令牌。

---

## 2. 总体架构与分层关系

```mermaid
flowchart TB
    subgraph Surface["表现层 (Desktop Tauri v2 + React 19 / CLI)"]
        PV["PluginsView (统一安装 / 权限审批 / 动态配置表单)"]
        L1["L1 声明式 UI 插槽 (components/ui 原生渲染)"]
        L2["L2 隔离微前端面板 (iframe + zf-plugin:// 协议)"]
        CLI["zf plugin CLI (add / remove / update / dev / mode)"]
    end

    subgraph ExtHub["ZeroFlow 扩展调度层 (crates/zf-host / zf-workbench)"]
        MCPAgg["受控 MCP Tool 聚合器 (注入全部 Runtime)"]
        CmdRouter["Slash 命令路由 (对话补全 + CLI)"]
        NodeReg["自定义工作流节点注册表 (.zf.yaml / 工坊画布)"]
        HookPipe["生命周期 Hook 管线 (Waterfall / Decision / Parallel)"]
        HostAPI["zeroflow:host@1.0.0 逆向能力 (Vault / KV / Flow / Notify)"]
        CfgStore["插件配置引擎 (zf-store + zf-vault x-secret)"]
    end

    subgraph ZPFv2["ZPF v2 底座 (ZeroPluginFW)"]
        EK["EmbeddedKernel (EffectScope + SecurityPolicy)"]
        Inst["zpf-installer (npm / cargo / github / zpk / dir)"]
        Loaders["多运行时加载器: native / wasm / js / proc / exec"]
    end

    subgraph Ecosystem["多语言插件生态"]
        Core3["3 个静态核心插件: hook.builtin / vcs.git / checker.builtin"]
        Infra7["7 组适配器插件: runtime / channel / notifier / market 等"]
        Comm["社区扩展包: @zeroflow/plugin-sdk / Cargo crate / GitHub"]
    end

    Surface --> ExtHub
    PV --> Inst
    CLI --> Inst
    ExtHub --> EK
    Inst --> EK
    EK --> Loaders
    Loaders --> Core3
    Loaders --> Infra7
    Loaders --> Comm
    HostAPI -.->|"ACL + origin 链"| Loaders
    L2 -.->|"postMessage 白名单 RPC"| ExtHub
```

---

## 3. `zf-host` 宿主重构设计

### 3.1 迁移至 ZPF v2 `EmbeddedKernel`

`zf-host` 使用以下启动方式。

1. **获取宿主上下文**。`EmbeddedKernel` 静态注册 `zf.host.driver`，经 `CAPTURED_CTX` 取得 `HostContext`。目前仍保留该驱动，启动不再生成临时契约清单和应用配置。
2. **注册真实契约**。`DirContractRegistry` 优先读取现有 `zeroflow.wit`。找不到契约目录时，宿主会把内置 WIT 写到运行目录供注册表加载。
3. **解除 `native` 硬限制**：移除 `parse_dynamic_plugin_dir` 与 `install_discovered_into_kernel` 中对 `LoaderKind::Native` 的硬拦截，统一交由 `PluginFactoryBuilder::from_manifest` 按 `manifest.runtime.loader` 分发到 `native`、`js`、`wasm`、`proc` 或 `exec`。
4. **保留 3 个核心静态必须插件**：`zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin` 继续通过 `static_core_plugin(...)` 静态嵌入，处于 `TrustLevel::Core`，内核与前端均硬性禁止卸载、禁用或覆盖。
5. **兼容 `zeroflow` 清单键别名**：向 ZPF v2 清单解析器注册 `"zeroflow"` 作为 `package.json` 中 `"zpf"` 字段的等价别名，社区作者既可写 `"zpf": { ... }` 也可写 `"zeroflow": { ... }`。

WASI 仅预打开当前插件的私有读写目录，目录键由安装路径和插件名派生。重启时重新判定的发布者信任等级不会改变目录键。热卸载保留数据，彻底卸载前检查目录是否为真实目录。历史版本按发布者创建的目录无法可靠归属，不自动迁移或删除。

### 3.2 安全模式集成

- **默认模式**：ZeroFlow 桌面端默认以 `SecurityMode::Permissive` 启动，开箱支持 `npm:`、`cargo:`、`github:`、`.zpk` 与本地目录安装。
- **企业合规锁定**：启动时按 ZPF v2 **Policy Ceiling** 读取系统只读策略文件（macOS/Linux `/etc/zeroflow/policy.toml`、Windows `%ProgramData%\ZeroFlow\policy.toml`）与环境变量 `ZPF_SECURITY_MODE` / `ZEROFLOW_SECURITY_MODE`，再与用户配置求交集。
- **状态透出**：`zf-workbench` 与 Tauri 命令暴露 `get_security_policy_status()`，返回当前生效 `mode`、是否被系统策略锁定（`locked_by_policy: bool`）、来源白名单与各项硬约束状态，插件页和 `zf plugin mode` 只读展示生效策略与锁定原因。

严格模式要求来源白名单与可信签名，缺省的空白名单不会放行社区插件。安全模式是宿主策略，`zf plugin dev` 只是开发命令。启动进程的策略文件路径和环境变量应由部署方控制。宿主不把可编辑锁记录中的 `Verified` 当作验签证据。重启时若无法重新建立信任，`strict` 拒绝该记录，`permissive` 按本地社区身份重新评估，原生加载可能因此被拒绝。

需要限定 JS 引擎时，在受保护的系统策略中设置非空 `approved_js_engines`，例如 `["/usr/local/bin/deno"]`。请使用与引擎名匹配的绝对路径，Windows 上显式包含 `.exe`。宿主将合并后的列表交给加载器。若非空列表中没有可用的匹配项，JS 插件加载失败。即使选择 `strict`，空列表仍允许从 `PATH` 探测本地引擎。Bun 缺少同等的引擎级权限沙箱，共享进程也未提供与独立进程相同的路径隔离。合规部署应限制可用引擎和插件共享组。

`npm:` 和 `github:` 使用默认公共服务。带别名的私有 npm 注册表和 GitHub 令牌目前只能由嵌入方在 ZPF 安装器配置中指定，ZeroFlow 的桌面端和 CLI 没有该配置入口。私有 Cargo 的端点配置见第 6.3 节。GitHub 源码归档需自带可运行的入口和所需依赖。

---

## 4. ZeroFlow 全栈扩展点与契约规范

### 4.1 现有 7 组基础设施契约全面开放多语言

`contracts/zeroflow.wit` 中既有的 7 组契约**必须（MUST）**保持向后兼容，且解除只能由 Rust `native` 实现的限制：

- `zeroflow:runtime@2.0.0`（Agent 运行时适配器）
- `zeroflow:hook@1.0.0`（同步实时工具拦截器）
- `zeroflow:checker@1.0.0`（自定义交付件核查器）
- `zeroflow:vcs@1.0.0`（版本控制与 Worktree 租约）
- `zeroflow:market@1.0.0`（工作流市场源）
- `zeroflow:notifier@1.0.0`（通知投递器）
- `zeroflow:channel@1.0.0`（全双工 IM 通道适配器）

升级后，社区开发者可以直接用 TypeScript（免构建）编写钉钉/企业微信/Slack/Telegram 通道插件，或用 Wasm/Python 编写交付件检查器，通过 npm / Cargo / GitHub 分发。

### 4.2 新增 `zeroflow:host@1.0.0`（宿主逆向能力契约）

为使插件能安全复用 ZeroFlow 宿主基础设施，在 `contracts/zeroflow.wit` 中增量定义 `zeroflow:host@1.0.0`。**所有逆向调用均经过 ZPF 内核 ACL、`grants` 权限检查与 `Metadata.origin` 调用链防混淆校验**：

```wit
package zeroflow:host@1.0.0;

interface host-api {
  record kv-entry {
    key: string,
    value-json: string,
  }

  record notify-request {
    title: string,
    summary: string,
    flow-id: option<string>,
    level: string,
  }

  record llm-request {
    runtime-id: option<string>,
    model: option<string>,
    system-prompt: option<string>,
    prompt: string,
  }

  /// 插件隔离 KV 存储（自动按 (origin, name) 命名空间隔离，落盘 zf-store）。
  storage-get: func(key: string) -> result<option<string>, string>;
  storage-set: func(key: string, value-json: string) -> result<_, string>;
  storage-delete: func(key: string) -> result<_, string>;
  storage-list: func(prefix: string) -> result<list<kv-entry>, string>;

  /// 凭证读写（自动按插件命名空间映射到 zf-vault，硬性禁止跨插件读取）。
  secret-get: func(name: string) -> result<option<string>, string>;
  secret-set: func(name: string, value: string) -> result<_, string>;

  /// 工作区受限只读查询（受 fs.read grants 约束）。
  workspace-read-file: func(workspace-id: string, rel-path: string) -> result<string, string>;
  workspace-diff: func(workspace-id: string, flow-id: option<string>) -> result<string, string>;

  /// 工作流只读状态查询（受 host:flow:read 约束）。
  flow-get: func(flow-id: string) -> result<string, string>;
  flow-list: func(workspace-id: option<string>) -> result<string, string>;

  /// 触发宿主通知（受 host:notify 约束）。
  notify: func(req: notify-request) -> result<_, string>;

  /// 可选复用宿主已配置的模型能力（受 host:llm 约束，仅返回文本结果）。
  llm-complete: func(req: llm-request) -> result<string, string>;
}
```

### 4.3 五类动态扩展

ZeroFlow 通过宿主契约接收扩展声明，由 `ExtensionHub` 建立索引，卸载时按插件名注销。内核 `EffectScope` 按实例清理内核注册项。JS SDK 的本地监听器和定时器由 SDK 单独释放，进程崩溃后无法保证执行插件自己的清理回调。

#### （1）`tool` 自定义工具与受控 MCP

- 插件注册工具描述（`name`、`description`、`input_schema` JSON Schema）与执行器 `execute(args_json, call_ctx)`。
- 宿主通过 ZeroFlow 受控 MCP Server 提供已启用的插件工具。运行时需要接入该服务并获得相应调用权限。
- **命名冲突防冒充**：工具对外暴露名默认采用 `<plugin_slug>__<tool_name>`（或无冲突短名别名）；受控核心工具（如 `zeroflow-ui` 的 `zf_ask` / `zf_review_request` / `zf_permission_request`）具有最高优先级，禁止插件覆盖。

#### （2）`command`：斜杠命令

- 插件注册 `/cmd`、描述、参数提示与处理器；
- 宿主自动将其注入桌面端会话输入 `/` 补全列表（与 Runtime 原生 slash 命令分组呈现）及 `zf` CLI 命名空间。

#### （3）`hook`：全生命周期中间件与事件

| Hook 名称 | 模式 | 用途说明 |
| --- | --- | --- |
| `prompt:transform` | `Waterfall` | 在派发给 Runtime 前按优先级改写/追加系统提示词或上下文 |
| `tool:before` | `Decision` | **同步实时拦截**（沿用 `zf hook pre-tool` 同步 IPC 链路），返回封闭 `HookDecision`（`allow` / `deny` / `rewrite` / `require-approval`），核心安全规则永远排在链首 |
| `tool:after` | `Parallel` | 工具执行完成后异步观测与审计 |
| `node:before` | `Waterfall` | 工作流节点启动前注入环境变量、参数或执行前置校验 |
| `node:after` | `Parallel` | 节点完成后采集指标、同步外部系统 |
| `approval:before` | `Waterfall` | 审批单生成前附加外部上下文摘要（不可静默自动批准敏感权限） |
| `flow:completed` | `Parallel` | 工作流成功收敛事件（如同步 Jira / 发送报告） |
| `flow:failed` | `Parallel` | 工作流异常失败事件（如告警推送） |

#### （4）`workflow_node`：自定义 `.zf.yaml` 编排节点

- 插件声明 `node_type`（如 `plugin:jira-sync`）、展示名、输入/输出 JSON Schema 以及 `execute_node(input_json, ctx)` 执行器；
- 编排引擎在执行 `.zf.yaml` 时路由至对应插件；编排工坊画布自动将该节点类型渲染到节点面板，并基于其 Schema 生成属性表单。

#### （5）`settings`：声明式配置 Schema

- JS/TS 插件使用 `ctx.settingsSchema(schema)` 注册对象，序列化后最多 128 KiB。只有顶层 `properties` 的直接字段可标记 `"x-secret": true`。根、数组、组合规则或嵌套子字段的敏感标记会被拒绝，标记必须为布尔值。
- 宿主核验运行中插件的声明后才允许读写。声明同步失败时会返回错误。普通值和保险箱引用进入配置库，密钥明文只交给 Vault，界面显示掩码。
- 配置变化可由 `ctx.onConfigChange` 接收。JS 扩展重启时恢复保存的配置，密钥仍为引用。

---

## 5. 桌面端 UI 扩展插槽体系（`zeroflow:ui@1.0.0`）

为兼顾 DSH 式的界面可扩展性与 ZeroFlow `AGENTS.md` 规定的 **Modern UI 设计规范、主题一致性与安全性**，UI 扩展采用 **L1 + L2 双层架构**。

### 5.1 L1 声明式 UI

插件无需编写 HTML/JS，仅需向 `ui_slot` 扩展点提交结构化 JSON Descriptor：

- 桌面当前挂载 `sidebar`、`statusbar-item`、`drawer-tab` 和 `node-inspector`。SDK 另定义了 `message-card`、`node-summary`，配置页由设置 Schema 驱动。指标块使用 `metrics.items`，按钮块使用 `actions.items` 和 `action_id`。
- **渲染保障**：由 ZeroFlow 前端原生映射为 `apps/desktop/src/components/ui/` 公共组件（`Card`、`Badge`、`ListItem`、`Field`、`Input`、`Select`、`Button`），天然遵循 `--zf-*` 三层设计令牌、亮/暗双模式、`4px` 栅格、`>=11px` 字号底线与无 Emoji/无霓虹规范。
- **交互回传**：卡片按钮点击产生受控动作事件（`action_id` + `payload`），经 Tauri IPC 路由至所属插件后端方法执行。

### 5.2 L2 隔离微前端面板（自定义交互视图）

当插件确实需要自定义看板、可视化图表或富交互工作台时，可随包携带 `ui/dist/` 静态构建产物，声明挂载到指定插槽：

- **支持插槽**：
  - `sidebar`：主侧边栏扩展页签；
  - `drawer-tab`：项目会话页右侧内容浏览器抽屉 Tab；
  - `node-inspector`：编排工坊选中节点时的自定义检视器 Tab。
- **受控自定义协议 `zf-plugin://`**：
  - Tauri 侧注册 `zf-plugin://<plugin-slug>/<rel-path>` 协议处理器；
  - 严格执行规范化路径检查，杜绝 `..` 路径穿越与符号链接逃逸；仅服务于对应已启用插件的 `ui/` 声明根目录；
  - 下发严格 CSP（禁止内联未授权脚本访问宿主源、默认限制外联域至插件已获授权的 `net` 白名单）。
- **`iframe` 安全沙箱**：
  - 挂载时使用 `<iframe sandbox="allow-scripts" />`（默认**不授予** `allow-same-origin`，严禁直达宿主 DOM、`localStorage` 或 Tauri `__TAURI_INTERNALS__`）。
- **文档会话**。宿主为窗口、插件 slug 和入口路径登记短时一次性凭证。受控文档通过 `MessageChannel` 建立连接，宿主只经原文档的 `MessagePort` 下发初始化信息、主题令牌与响应。导航、再次加载、`pagehide` 或宿主关闭会撤销会话。
- **上行消息**。使用 `zeroflow-plugin-ui` 频道，校验发送窗口、频道与会话 nonce。允许 `zf:ready`、`zf:action`、`zf:get-config`、`zf:open-external` 和 `zf:toast`。没有通用方法调用或任意配置写入入口。
- **晚注册兼容**。端口已绑定、首个文档加载完成且尚无认证请求时，省略 nonce 的 `zf:ready` 最多触发一次补发。初始化信息仍只交给原端口。

---

## 6. 开发者体验：SDK、Bundle 组合包、CLI 与 AI 插件工坊

### 6.1 `@zeroflow/plugin-sdk`（Cordis 风格开发体验）

基于 `@zpf/plugin-sdk` v2 向上封装极简 TypeScript SDK，屏蔽底层 CBOR / ZPP / Handle 细节，所有注册项自动挂载至插件 `EffectScope`：

```ts
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  ctx.tool<{ text: string }>("count_chars", {
    description: "统计文本的 Unicode 码点数",
    inputSchema: {
      type: "object",
      properties: { text: { type: "string" } },
      required: ["text"],
    },
  }, ({ text }) => ({ count: Array.from(text).length }));

  ctx.command("/count-chars", { description: "统计码点数" }, (args) => {
    return `共 ${Array.from(args).length} 个码点`;
  });
});
```

清单需提供 `zeroflow.extension/extension@1.0.0`。包含 UI、设置与宿主能力的示例见[插件开发手册](../../builtins/skills/zf-plugin-creator/references/sdk-and-ui-patterns.md)。

### 6.2 `zf.bundle` 组合包与 `.zfw` 工作流资产包的关系

- **`.zfw` 工作流资产包**（既有，不变）：专注于纯领域业务资产（`.zf.yaml` 工作流、领域 Agent、Skill、Markdown 模板），继续在「资产中心 → 资产包」管理。
- **`zf.bundle` 组合包**（新增，基于 ZPF v2 `bundle`）：作为更高层的“一键研发环境配方”，可同时引用多个多语言插件（npm / Cargo / GitHub / `.zpk`）+ 默认配置叠加层 + 关联 `.zfw` 工作流资产包，支持 Profile 一键切换与导出分享。

应用组合包时逐项返回结果。`.zfw` 只记录引用，缺失的资产需要在资产集市单独导入。成员真实名称和来源在暂存完成、替换目录与锁文件之前核验。已批准的 Cargo 构建可能已在暂存期间运行。部分成功时其他成员不会自动回滚。

旧记录缺少已核验成员表时，读取会隐藏未核验的配置覆盖，包括普通值。只读操作不会改写原文件，历史明文可能仍在磁盘。非空旧组合包需要用原始配方重新应用后才能切换 Profile。若历史文件曾包含真实密钥，建议轮换该密钥并按本地数据保留要求处理旧副本。

### 6.3 `zf plugin` CLI 命令族

| 命令 | 用途 |
| --- | --- |
| `zf plugin add <spec>` | 接受 `npm:`、`cargo:`、`cargo+<reg>:`、`github:`、`zpk:` 和本地目录。按提示审查后才使用 `--approve-permissions` 或 `--confirm-cargo-build` |
| `zf plugin install <dir>` | 安装本地插件目录 |
| `zf plugin load <name>`、`zf plugin unload <name>` | 启用或停用并保留磁盘数据 |
| `zf plugin remove <name>`、`zf plugin uninstall <name>` | 彻底卸载普通插件 |
| `zf plugin list`、`zf plugin verify-lock` | 查看状态或校验磁盘完整性 |
| `zf plugin ext`、`zf plugin cmd /count-chars abc` | 查看动态扩展或调用已注册命令 |
| `zf plugin init demo --lang ts --with-ui` | 生成带两层 UI 示例的脚手架，也支持 `js` 和 `rust` |
| `zf plugin dev ./demo --once` | 执行一次开发自测。去掉 `--once` 可监听变更 |
| `zf plugin bundle` | 通过 `list`、`export`、`apply`、`switch` 管理组合包和 Profile |
| `zf plugin mode` | 只读查询生效策略与锁定状态 |

当前没有独立的 `update`、`permissions` 或 `mode set` 子命令。切换模式应调整第 3.2 节的策略并重启宿主。使用 `cargo+corp:demo@1` 前，需在宿主启动环境成对配置 `ZPF_CARGO_REGISTRIES_CORP_INDEX_BASE` 和 `ZPF_CARGO_REGISTRIES_CORP_DL_BASE`。两个值均为不含凭据、查询或片段的 HTTPS 基础地址。

### 6.4 桌面端 `PluginsView.tsx` 升级规划

现有页面提供统一安装、权限审批、Cargo 构建确认、插件配置、热加载与卸载、组合包管理。以下为产品设计目标，来源预览、实时收紧权限和检查更新仍属规划。

改造 `apps/desktop/src/views/PluginsView.tsx` 时**必须（MUST）**严格遵守 `AGENTS.md` Modern UI 规范（仅使用 `--zf-*` 令牌、无硬编码色值、字号 `>=11px`、复用 `components/ui/`、禁用原生 `<select>`、纯图标按钮含 `title` 与 `aria-label`、暗/亮双模式高对比度）：

1. **顶部安全态势横幅**：清晰展示当前 `SecurityMode`（宽松/严格/开发），若由系统策略锁定则显示锁定徽标与原因说明；保留核心必须插件不可卸载提示与「资产包」跳转入口。
2. **统一安装入口 Modal**：单一智能输入框支持粘贴 `npm:` / `@scope/pkg`、`cargo:`、`github:owner/repo`、`https://...zpk` 或选择本地目录；自动识别来源并拉取预览信息。
3. **权限审批弹窗（Permission Approval Modal）**：宽松模式下安装或升级请求新增权限时，结构化列明网络域名、文件系统路径、Vault 密钥名、宿主 API 权限、以及 Cargo `build.rs` 编译期风险提示，经用户确认后方可落盘激活。
4. **插件详情抽屉**：
   - 展示来源（`origin`）、信任等级徽标（`核心` / `已签名` / `社区沙箱` / `开发`）、运行时类型（`native` / `wasm` / `js` / `proc` / `exec`）；
   - 自动渲染基于 `settings.schema.json` 生成的配置表单（`x-secret` 自动对接 Vault）；
   - 展示插件贡献的 Tool / Command / Hook / UI 插槽清单与隔离运行日志；
   - 支持热启停、权限实时收紧、卸载与检查更新。

### 6.5 内置插件工坊

内置技能 `zf-plugin-creator` 指导智能体先用 `zf plugin mode` 核对策略，再在独立的开发目录生成脚手架。`strict` 下未签名的本地目录无法直接加载，应走签名打包和受信分发流程。开发命令不会放宽宿主策略。

下面的例子使用第 6.1 节的代码，要求当前目录中不存在 `count-chars`，并且宿主策略允许加载本地插件。

```sh
zf plugin init count-chars --lang ts --dir ./count-chars
# 用第 6.1 节的代码替换 count-chars/index.ts 后执行以下命令
zf plugin dev ./count-chars --once --format json
zf plugin add dir:./count-chars
zf plugin cmd /count-chars abc
```

自测报告应包含 `count_chars` 工具和 `/count-chars` 命令。安装后的命令返回「共 3 个码点」。需要界面时可在生成 JS 或 TS 模板时加 `--with-ui`。自测能检查插槽声明和资源解析，实际渲染、导航与主题仍需在桌面端验收。

---

## 7. 安全红线与工程约束

1. **核心底线不可动摇**：`zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin` 禁止卸载或被外部同名插件覆盖；`tool:before` 同步实时拦截链中，内置规则永远最先执行。
2. **严禁未签名原生代码进宿主进程**：`Community` 来源插件在 `permissive` 默认策略下禁止以 `native`（`dlopen`）加载；仅允许 `js` / `wasm` / `proc` / `exec` 隔离运行。
3. **供应链脚本与编译期防护**：npm 安装全模式强制 `--ignore-scripts`；Cargo 预编译优先，本地源码编译遇 `build.rs` / proc-macro 在宽松模式必须二次确认、在严格模式硬性拒绝。
4. **Windows 子进程无黑窗红线**：涉及调用 `bun`、`deno`、`node`、`npm`、`cargo`、`git` 或任意 `exec` 插件的同步/异步子进程拉起点，在 `#[cfg(windows)]` 下**必须（MUST）**统一设置 `CREATE_NO_WINDOW`（`zf_vault::proc::hidden_command` 或 `zf_runtime_kit::proc::configure_isolated_command`）。
5. **Vault 与存储隔离**：`zeroflow:host` 的 `storage-*` 与 `secret-*` 按 `(origin, name)` 强制前缀隔离，严禁任何插件读取其他插件或宿主全局凭证。
6. **L2 微前端严格隔离**：`zf-plugin://` 协议防路径穿越，默认 `iframe sandbox="allow-scripts"` 不授 `allow-same-origin`，禁止暴露任何 Tauri 特权命令。

---

## 8. 分阶段工程实施路线图（与 ZeroPluginFW 协同）

| 阶段 | 前置依赖 | 涉及模块 / 文件 | 核心交付 | 验收标准 |
| --- | --- | --- | --- | --- |
| **Phase 1：打通 ZPF v2 多语言底座** | ZPF v2 M1 | `Cargo.toml`、`crates/zf-host/src/zpf_host.rs`、`crates/zf-host/Cargo.toml` | 迁移至 `EmbeddedKernel`，移除启动期假清单，保留静态宿主驱动，接入 `js`/`wasm`/`proc`/`exec` 与 Policy Ceiling，保留 3 核心静态插件 | 30 行无构建 `.ts` 插件实现 `notifier` 或 `checker`，在 ZeroFlow 中完成热加载、执行、热卸载且零残留 |
| **Phase 2：npm / Cargo / GitHub 直装与双安全模式 UI** | ZPF v2 M2 | `crates/zf-host`、`crates/zf-cli`、`crates/zf-workbench`、`apps/desktop/src/views/PluginsView.tsx` | 接入 `zpf-installer`（含 `plugins.lock.json`）、实现 `zf plugin` CLI 命令族、升级 `PluginsView` 安装 Modal/权限审批弹窗/严格模式锁定态 | 可一键安装 `npm:`、`cargo:`（含预编译优先）、`github:` 插件；开启 `strict` 后内核硬拦截未签名插件并拒绝降级 |
| **Phase 3：全栈扩展点 & `@zeroflow/plugin-sdk`** | Phase 1~2 | `contracts/zeroflow.wit`、`crates/zf-contracts`、`crates/zf-host`、`crates/zf-orchestrator`、新增 `packages/zeroflow-plugin-sdk` | 落地 `zeroflow:host@1.0.0`、5 大动态扩展点（Tool → 受控 MCP 注入全 Runtime、Slash 命令、Lifecycle Hooks、自定义节点、`settings` Schema + Vault）与 Cordis 风格 TS SDK | 单个纯 TS 社区插件同时贡献 Tool（被 Claude/Codex 等实际调用）、斜杠命令、设置表单（含 `x-secret`）与 `flow:completed` Hook |
| **Phase 4：UI 扩展插槽 + Bundle + AI 插件工坊** | Phase 3 | `apps/desktop/src-tauri`、`apps/desktop/src/components/`、`builtins/skills/zf-plugin-creator/` | 注册 `zf-plugin://` 协议、实现 L1 声明式 UI 与 L2 隔离 `iframe`（含 `--zf-*` 主题桥与白名单 RPC）、支持 `zf.bundle` 组合包、内置 `zf-plugin-creator` Skill | 用户可通过对话让 AI 现场生成一个带自定义侧边栏/抽屉面板的插件并热加载运行，暗/亮双模式视觉协调、控制台零错误 |
