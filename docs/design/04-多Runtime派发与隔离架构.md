# 04 多 Runtime 派发与隔离架构

## 1. 设计目标与诚实能力原则

参考 [`multica-ai/multica`](https://github.com/multica-ai/multica) 与 `ZeroWork` 的实战经验，ZeroFlow Runtime 层坚持四项务实原则：
1. **多运行时混编，复用本机登录态**：不同节点可自由混用 Claude Code、Codex、OpenCode、Cursor 等本机已认证 CLI，ZeroFlow 不接管账号密码；
2. **原生 Ask 硬收口，节点内默认放开原生 Subagent**：所有人类提问与审批必须走 ZeroFlow 审批中心；节点内部默认允许按需使用原生子代理做只读探索与独立审查，仅在 `security_floor.disallow_native_subagent: true` 时按需封禁（[ADR-007](../adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）；
3. **诚实能力分级，严禁虚报**：各 Runtime 适配器的 `probe()` **必须如实上报** `supports_hooks`、`supports_tool_blacklist`、`supports_mcp`、`supports_resume` 与 `supports_reasoning_effort`；底层 CLI 不支持原生 Hook 的，如实标 `false`，绝不靠空代码或事后日志制造虚假安全感；
4. **插件化与句柄防泄漏**：所有 Runtime 通过 `zeroflow:runtime@1.0.0` WIT 契约接入，会话句柄为 ZPF `own<agent-session>`，丢弃或取消即 `$release` 回收底层子进程树。

---

## 2. Runtime 统一抽象模型（映射 `zeroflow:runtime@1.0.0`）

### 2.1 运行期探测（`probe` / `probe-with-config`）
- 扫描目标 CLI 二进制、真实版本号、本机登录态与可用模型列表；
- 返回精准的 `runtime-capability` 位（供桌面端在运行时配置页透明标注支持级别）。

### 2.2 执行请求（`exec-request`）与事件流
- 请求携带：`cwd`（工作区根目录或专属隔离 Worktree 目录）、`model`、`reasoning_effort`、`binary_path`、`extra_args`、`system_prompt`、`prompt`、`env`、`mcp_config_path`、`hooks_config_path`、`skills_dirs`、`disallowed_tools`、`resume_session_id`、`timeout_ms`、`semantic_inactivity_ms`。
- 会话期间流式上报 `stream<agent-event>`：`SessionBound(id)`、`ThinkingDelta`、`TextDelta`、`ToolStarted`、`ToolFinished`、`Usage`、`Warning`、`Completed`、`Failed(err)`。

---

## 3. 官方 Runtime 适配分级矩阵（诚实版）

### Tier 1：完整生产支持（首选推荐）

| 插件 ID | 底层执行协议 | 会话恢复 | 原生 MCP | 原生工具黑名单 | 原生 Hook（`zf hook`） | 关键实现约束 |
| --- | --- | --- | --- | --- | --- | --- |
| `zf.runtime.claude` | `claude -p --output-format stream-json --verbose --include-partial-messages` | `--resume <id>` | **支持**（`--mcp-config`） | **支持**（`--disallowedTools` + `--allowedTools`） | **支持**（`--settings hooks.json` 挂载 `PreToolUse` / `SessionStart` / `PreCompact` / `PostToolUse`） | 通过 stdin 传入 prompt 后立即关闭避免 Windows 32KB 命令行限制与交互阻塞 |
| `zf.runtime.codex` | `codex app-server` JSON-RPC 2.0 over stdio | `thread/resume` + `turn/start` | **支持**（`-c mcp_servers.*`） | **视 CLI 真实能力**（未实现则如实报 `false`） | **视 CLI 真实能力**（未支持原生 PreToolUse 则如实报 `false`） | 截获原生 `requestApproval` RPC 时，**真实桥接至 `ApprovalHub`** 由人类裁决后再回传 `accept/decline`（而非机械拒绝）；`thread/resume` 同步携带最新上下文指令 |

### Tier 2：基础适配支持（透明标注能力边界）

| 插件 ID | 底层执行协议 | 会话恢复 | 原生 MCP | 必须修复与诚实标注的边界 |
| --- | --- | --- | --- | --- |
| `zf.runtime.opencode` | `opencode run --format json` + 隔离 `$XDG_CONFIG_HOME` | `--session <id>` | **支持**（按 OpenCode 规范完整写入 `zeroflow-core` 与全部扩展 MCP） | 隔离目录必须使用 **UUID（`zf-opencode-<uuid>`）** 而非宿主 PID，杜绝并行节点互相覆写删除配置；补齐 `system_prompt` 透传；如实上报 `supports_hooks: false`、`supports_tool_blacklist: false`（`permission.question: "deny"` 屏蔽原生提问） |
| `zf.runtime.cursor` | `cursor-agent -p --output-format stream-json` | `--resume <id>` | **按真实 CLI 能力透传**（若无法隔离注入则如实报 `supports_mcp: false`，回退至 `zf` CLI） | 必须透传 `system_prompt`；如实上报不支持的能力位，在 UI 提示防篡改由宿主真相金库兜底 |

### 测试桩 Runtime（仅测试代码注入，非生产插件）
- 生产环境仅加载 `claude-code`、`codex`、`opencode`、`cursor` 四个真实 CLI Runtime；离线集成测试通过测试专用静态插件注入 `stub` 运行时，**生产构建与编排热路径（`orchestrator.rs`）严禁掺杂 `[SIM:...]` 或测试运行时特殊分支**。

---

## 4. `execenv` 执行环境装配（v3 精简安全版）

每次派发前，`execenv` 在系统临时目录创建带 UUID 的独立装配目录 `zf-execenv-<uuid>/`（会话结束 `Drop` 自动清理，绝不污染项目根目录或用户全局 `~/.claude`）：

1. **专属 `mcp.json`**：
   - 强制注入 `zeroflow-core`（命令指向解析出的绝对路径 `<zf_bin> mcp`，通过 env 注入 `ZF_SOCKET`、`ZF_RUN_TOKEN` 等作用域变量）；
   - 追加工作流插件包 / Workspace / 节点声明的扩展 MCP Servers。
2. **专属 `hooks.json`（真实原生实时 Hook，废弃无效 `zeroflow-guard.json`）**：
   - 强制写入由单文件原生 Rust 二进制 `<zf_bin>` 承接的四类核心原生钩子（不可被下层关闭；ZeroFlow 不使用 Stop Hook 约束 AI）：
     - `PreToolUse` (`matcher: "*"`) → `<zf_bin> hook pre-tool`
     - `SessionStart` (`matcher: "compact|resume|clear"`) → `<zf_bin> hook session-start`
     - `PreCompact` (`matcher: "*"`) → `<zf_bin> hook pre-compact`
     - `PostToolUse` (`matcher: "*"`) → `<zf_bin> hook post-tool`
   - 紧随其后追加插件包与 Agent 自定义的 `custom_hooks`（`AgentHookKind::Command`）；
   - 同时输出 `permissions.allow` / `permissions.deny`（强制 `AskUserQuestion`、`ask_user`，以及根据 `tools_policy.allow_shell` / `allow_file_write` 与 `security_floor.disallow_native_subagent` 计算的工具黑名单）。
3. **Skills 目录与渐进披露装配（告别 25KB 全文暴力拼接）**：
   - 将本节点生效的 Skill 目录（含 `references/` 辅助文件）复制到 `zf-execenv-<uuid>/skills/<id>/` 供 Runtime `--add-dir` / 按需只读查阅；
   - **System Prompt 严格瘦身**：
     - 注入 `agent.md` 正文 + L0 核心协议（`zf-core`，编排角色加 `zf-orchestrator`）；
     - 节点直接显式绑定的方法论 Skill（通常 1~2 个，每个 ≤500 词）精简注入；
     - 其余扩展 Skill 池**只注入 `<available_skills>` 轻量索引**（`id` + `Use when...` 触发描述 + 路径），命中时再按需读文件；
     - 彻底移除 `execenv.rs` 中与 `zf-core` 重复的硬编码 `[ZeroFlow 系统约束]` 段落。
4. **工作目录与环境变量契约**：
   - 若节点配置 `worktree: isolated`，`cwd` 与 `ZF_WORKSPACE` 指向其专属 Git Worktree 路径；否则指向 Workspace 根目录；
   - 锁定不可被用户 env 覆盖的系统环境变量：

| 变量名 | 说明 |
| --- | --- |
| `ZF_SOCKET` | 本地受权 IPC 端点（Windows SID DACL Named Pipe / Unix `0600` UDS） |
| `ZF_RUN_TOKEN` | 会话绑定作用域令牌（随 `agent_run_id` 生命周期自动有效，退出即吊销） |
| `ZF_FLOW_ID` | 当前工作流实例 ID |
| `ZF_NODE_ID` | 当前节点 Key（顶层编排为 `_orchestrator`，子流编排为 `<scope>`） |
| `ZF_AGENT_RUN_ID` | 本 Agent 会话唯一运行 ID |
| `ZF_PARENT_RUN_ID` | 直接派发本 Agent 的上级编排会话 ID（顶层编排为空） |
| `ZF_STAGE_DIR` | 临时暂存目录（位于 `.zeroflow/` 之外，供大文档与二进制产物暂存） |
| `ZF_WORKSPACE` | 当前节点绑定的执行目录（主工作区或隔离 Worktree） |

---

## 5. 作用域化语义失活看门狗（`SemanticInactivityTimeout`）

区分“正在运行编译/测试”与“底层进程卡死”：
- 仅在收到有效语义事件（`ThinkingDelta`、`TextDelta`、`ToolStarted`、`ToolFinished`、`Usage`）时重置失活计时器；
- **精准作用域暂停（v3 修复）**：仅当 **本节点自身 `(flow_id, node_key)`** 存在活跃人工审批等待时暂停看门狗计时，绝不使用跨工作流全局的 `has_active_waiters()`；
- 触发失活超时后，先发送 `interrupt()` 探测，超时不响应则释放 `own<agent-session>` 强杀进程并保留 `resume_session_id` 将节点置为 `Interrupted`（或触发节点退避重试），通知编排 Agent 处理。
