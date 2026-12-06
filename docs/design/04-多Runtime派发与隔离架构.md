# 04 多 Runtime 派发与隔离架构

## 1. 设计灵感与核心目标

参考 [`multica-ai/multica`](https://github.com/multica-ai/multica) 的 `server/pkg/agent/`（`Backend` / `ExecOptions` / `Session` / `Message` / `SemanticInactivityTimeout` / `execenv`）与 [`ZeroWork`](../../../ZeroWork/docs/ARCHITECTURE.md) 的 `zw-providers` 实战经验，ZeroFlow 的 Runtime 层实现四大目标：
1. **统一抽象，多运行时混编**：一个工作流的不同节点或 Step 可以自由混用 Claude Code、Codex、OpenCode、Cursor 或内置的 ZeroAgent（例如规划用 Claude、编码用 Codex、自查用 Claude）。
2. **复用本机登录态，零密钥接管**：Runtime 插件直接驱动本机已认证安装的 CLI 工具（或内置插件配置），ZeroFlow 不存储用户的 Claude/OpenAI 账号密码。
3. **派发权收口，禁用原生 Subagent 与原生 Ask**：由 ZeroFlow 引擎统一掌握所有并发、上下文传递与审批流，杜绝执行 Agent 在底层悄悄拉起子代理或卡在交互式 stdin。
4. **插件化热扩展**：每个 Runtime 是一个实现 `zeroflow:runtime@1.0.0` WIT 契约的 ZeroPluginFW 插件，可独立迭代与热插拔。

---

## 2. Runtime 统一抽象模型（映射 `zeroflow:runtime`）

### 2.1 运行期探测（`probe`）
桌面启动或用户点击刷新 Runtime 时，引擎广播调用所有已激活的 `zeroflow:runtime` 插件的 `probe()` 接口：
- 检查目标 CLI 二进制是否存在及版本是否满足最低要求；
- 返回支持的模型列表、本机鉴权就绪状态（Ready / NeedLogin / MissingBinary）以及能力位（`supports_resume`、`supports_tool_blacklist`、`supports_hooks`、`supports_mcp`）。

### 2.2 执行请求（`exec-request`）与能力对象会话（`own<agent-session>`）
参考 Multica 的 `ExecOptions` 与 ZPF 的 `own<T>` 能力对象（[ADR-016](../../../ZeroPluginFW/docs/adr/ADR-016-运行期授权调整.md)）：
- 引擎构造 `exec-request`，包含：`cwd`（工作区或隔离 Worktree）、`model`、`system_prompt`、`prompt`、`env`、`mcp_config_path`、`hooks_config_path`、`disallowed_tools`、`resume_session_id`、`timeout_ms`、`semantic_inactivity_ms`。
- 调用 `execute(req)` 返回 `own<agent-session>` 句柄；当该句柄被引擎丢弃或取消时，ZPF 自动触发 `$release` 回收底层进程树，彻底防止僵尸进程泄漏。
- 会话期间通过 `stream<agent-event>` 向上输出标准化遥测事件：`SessionBound(id)`、`ThinkingDelta`、`TextDelta`、`ToolCall`、`ToolResult`、`Usage`、`Warning`、`Completed`、`Failed(err)`。

---

## 3. 首批官方 Runtime 插件适配矩阵

| 插件 ID | 底层协议与执行方式 | 会话恢复 (`resume`) | 流式事件映射 |
| --- | --- | --- | --- |
| `zf.runtime.claude` | `claude -p --output-format stream-json --verbose` 非交互模式 + `--mcp-config` + `--settings` | `--resume <session_id>` | 解析 JSONL 中的 `assistant` / `tool_use` / `tool_result` / `result` |
| `zf.runtime.codex` | `codex app-server` v2 JSON-RPC 2.0 over stdio（参考 ZeroWork `codex.rs`） | `thread/resume` + `turn/start` | 映射 `item/started`、`delta`、`turn/completed`、`usage` |
| `zf.runtime.opencode` | OpenCode 非交互 CLI + 隔离 `$XDG_CONFIG_HOME/opencode/opencode.json` | `--session <id>` | 解析结构化 JSON 事件流 |
| `zf.runtime.cursor` | Cursor Agent CLI + 隔离 MCP 配置目录 | 会话标识恢复 | 解析流式文本与工具调用事件 |
| `zf.runtime.zero` | **内置纯 ZPF 插件 Agent**（复用 [examples/zero-agent](../../../ZeroPluginFW/examples/zero-agent/README.md) 架构） | 原生 `resume-session` 句柄恢复 | 直接桥接 `zero:agent/session` 流 |

> 说明：对于 `zf.runtime.zero`，整个 ReAct 循环、LLM 路由与工具沙箱均运行在 ZeroPluginFW 微内核内，不依赖任何外部 Node/CLI 二进制，天然最适合运行轻量级检查节点或纯离线/强沙箱节点。

---

## 4. Runtime 原生 Ask 强拦截与 Subagent 分层策略

为贯彻 **“人类提问与权限审批 100% 归 ZeroFlow 审批面板，`.zeroflow/` 由 CLI/Core 独占维护，同时允许节点内部使用原生 Subagent 提升工程质量”**，对所有执行 Agent 与编排 Agent 实施三层防护（[ADR-007](../adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）：

| 防护层级 | 作用时机 | 各 Runtime 具体实施细节 |
| --- | --- | --- |
| **第一层：启动期工具黑名单与非交互隔离** | 进程拉起前 | **Claude Code**：默认注入 `--disallowedTools "AskUserQuestion,ask_user"`，**默认放开原生 `Agent`/`Task` 子代理**供节点内部探索与自检（若工作流显式设 `security_floor.disallow_native_subagent: true` 再按需封禁），并封闭 stdin。<br>**Codex (`app-server`)**：对协议发出的原生 `requestApproval` 请求，适配器**不放行命令行输入**，直接拦截并转为 `ApprovalHub` 审批单。<br>**OpenCode / Cursor**：注入受控临时配置目录，屏蔽原生 `question` 提问工具并挂载 `zeroflow-core` MCP。<br>**ZeroAgent**：仅挂载声明工具与 `zf.*` IPC 通道。 |
| **第二层：PreToolUse Hook 强拦截** | 工具调用前 | 全局共享 `block-native-ask` Hook 拦截任何尝试触发终端原生交互提问的工具调用（`AskUserQuestion`/`ask_user`），返回 `deny` 并引导使用 `zf ask`；同时 `protect-zeroflow-dir` Hook 拦截所有 Agent（及其派生原生子代理）对 `.zeroflow/`（含 `README.md`）的直接写入。 |
| **第三层：封闭 Stdin + 编排监督 / `stop-deliverable-guard` 守卫** | 进程尝试退出时 | 所有子进程 stdin 在未注入新消息前保持封闭/非交互；直跑模式下 `stop-deliverable-guard` 在退出前核查交付件状态；编排监督模式下，节点 Agent 须通过 `zf node report` 向直接上级编排 Agent 回报，由编排 Agent 核查交付件齐全性，缺失则唤醒**同一节点 Agent 会话**打回补齐。 |

---

## 5. `execenv` 执行环境装配与环境变量契约

每次派发前，引擎的 `execenv` 模块在系统隔离临时目录下为本次运行生成专属装配目录（任务结束即清理，避免污染项目仓库根目录的 `.mcp.json` 或用户 `~/.claude`）：
1. **专属 `mcp.json`**：注入 `zeroflow-core` MCP Server（命令指向 `zf mcp`，通过环境变量继承作用域令牌），外加本 Step/Workflow 允许的扩展 MCP。
2. **专属 `hooks.json` / `settings.json`**：合并工作流 `shared.hooks` + 节点/Step Hooks + 强制安全 Hooks。
3. **Skills 注入目录**：将合并后的 `SKILL.md` 文件集以各 Runtime 原生识别形式（如系统提示词目录或临时 `--add-dir` / 指令前缀）挂载。
4. **系统提示词拼接**：`agent.md` 正文 + 工作流约定协议摘要 + 编排 Agent 传来的 Task Brief + 上游交付件召回指引。
5. **只读沙箱策略**：利用 ZeroPluginFW 沙箱原语挂载工作区，并将 `$WORKSPACE/.zeroflow` 锁定为只读。

### 注入执行子进程的环境变量契约

| 变量名 | 说明 |
| --- | --- |
| `ZF_SOCKET` | 本地 IPC 端点路径（UDS 路径或 Windows Named Pipe 名） |
| `ZF_RUN_TOKEN` | 本次执行实体的作用域 JWT/HMAC 令牌（绑定 role/flow/node/step） |
| `ZF_FLOW_ID` | 当前工作流实例 ID |
| `ZF_NODE_ID` / `ZF_STEP_ID` | 当前节点与 Step 路径 |
| `ZF_STAGE_DIR` | 供 AI 写入待登记文件草稿的临时暂存目录（位于 `.zeroflow` 之外） |
| `ZF_WORKSPACE` | 当前绑定的工作空间根目录（或隔离 Worktree 目录） |

---

## 6. 语义失活看门狗（`SemanticInactivityTimeout`）

直接借鉴 Multica 的实战经验，区分“正在安静地跑编译/测试”与“底层 CLI 彻底卡死”：
- 仅关注有语义的事件流（`TextDelta`、`ThinkingDelta`、`ToolCall`、`ToolResult`、`HeartBeat`），而不仅是进程存活状态。
- 当 `semantic_inactivity_ms`（如默认 `5 分钟`，可按节点调优）内未收到任何语义事件，且当前没有正在执行中的合法长耗时工具（或工具自身已超上限）时：
  1. 引擎先向会话发送一次状态探测或中断信号；
  2. 仍无响应则释放 `own<agent-session>` 句柄强制终止；
  3. 若当前 Step 已保存 `resume_session_id`，按节点 `retry_policy` 自动触发有限次数退避恢复，或在多次失活后暂停工作流并通知人类与编排 Agent。
