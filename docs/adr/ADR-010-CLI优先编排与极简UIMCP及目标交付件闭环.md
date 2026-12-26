# ADR-010 CLI 优先编排、极简 UI MCP 与目标交付件闭环

- 状态：已决定
- 日期：2026-12-26
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：v5.0

## 背景

ZeroFlow v3/v4 阶段引入了包含 14 个正交工具的内置 `zeroflow-core` MCP（`zf mcp`）、引擎自动拉起的 `review_gate`、以及节点结束时由宿主自动包装的 `auto_completion` 通知。在真实大规模工程化协作场景下，暴露出以下系统性痛点：

1. **内置 MCP 过重且错配**：状态查询、节点调度、交付件读写、动态裂化与工作流定义等确定性操作被全部塞入 MCP Schema，带来常驻上下文开销、跨角色裁剪复杂度以及离线编排设计期无法复用的问题；
2. **CLI 缺少编排设计期能力**：工作流编排是 ZeroFlow 最核心的能力，但旧版 `zf` CLI 偏重运行期 IPC 转发，缺乏面向 AI 辅助构建、校验与预演 `.zf.yaml` 的一等编排命令（`zf wf *`）；
3. **目标与交付件闭环不严谨**：工作流与节点缺少一等的 `goal` / `acceptance_criteria` 契约；节点完成时依赖宿主 `auto_completion` 包装，容易将“静默退出”误判为已完成；工作流节点缺乏向子节点递归核查并生成标准「节点完成交付件」的机制；
4. **人工审核控制权错位**：旧版在 `node complete` 时由引擎自动拦截拉起 `review_gate`，导致节点 Agent 无法自主选择审核时机，也缺乏绑定被审交付件版本与 BLAKE3 的不可变「人工审核交付件」；
5. **自定义 Agent 约束装配不清晰**：用户选择自定义 Agent 时，ZeroFlow 节点契约缺少统一、明确的末尾追加协议；
6. **提问工具繁琐且 Gerrit 评审台缺乏渲染态高亮与原文内联批注**：旧版 `zf_ask` 存在 `title` / `prompt` / `fields` 三重冗余；评审台缺少全站代码语法高亮及 Markdown 渲染态/源码态/Diff 态直接行内批注能力。

## 选项

### 选项 A：继续保留 14 工具全量内置 `zeroflow-core` MCP
- **优点**：历史路径变动小，无需调整既有 Prompt。
- **缺点**：常驻 Schema 臃肿且需按角色裁剪；确定性工程与离线编排能力无法被 CLI 统一复用；不利于 AI 脚本化组合与确定性退出码检查。

### 选项 B：100% 纯 CLI，彻底移除所有内置 MCP
- **优点**：零内置 MCP 进程启动开销，所有 Runtime（Claude Code / Codex / OpenCode / Cursor）100% 单通道一致，维护面最小。
- **缺点**：
  - 类 Claude Code 的结构化多题提问（含 `preview` 对比片段）经 Shell 拼装 JSON/heredoc 易受引号转义与编码影响；
  - 长时 Gerrit 人工评审（3~10 分钟）受 Shell 工具硬超时（通常 ~120s）限制，难以在单回合内保活热等，被迫频繁挂起与 `--resume`；
  - 聊天时间线需正则反解析终端命令以渲染交互卡片。

### 选项 C（方案 A，当前决策）：编排与交付 100% CLI 优先 + 仅保留 3 工具极简 `zeroflow-ui` MCP
- **通道边界**：
  - **彻底移除**旧版 14 工具内置 `zeroflow-core` MCP（`zf mcp`）；
  - **保留第三方外部 MCP**：用户、工作区与插件挂载的第三方 MCP Server（GitHub、数据库、浏览器等）继续由 `mcp.json` 正常托管；
  - **编排设计、运行调度、交付件管理与节点收口 100% 走 `zf` CLI**（含离线 `zf wf *` 与运行期命令，支持统一 `--format json|text` 与确定性退出码 `0/1/2/3/4/5`）；
  - **仅针对强 UI 人机阻塞交互保留极简 `zeroflow-ui` MCP（入口 `zf ui-mcp`）**：只暴露 3 个全员通用、无角色差异的工具（`zf_ask`、`zf_review_request`、`zf_permission_request`，总 Schema ~450 tokens，无需角色裁剪，~200 行薄层直连同一套 IPC），支持 `notifications/progress` 15s 保活心跳与 `notifications/cancelled` 取消回收；同时保留 1:1 同源 CLI（`zf ask` / `zf review request` / `zf permission request`）作为不支持 MCP 的 Cursor CLI 兜底与终端调试入口。
- **`allow_shell: false` 细粒度 `zf-only` 放行**：
  - 编排 Agent（`zf.core/orchestrator`）与只读类自定义 Agent 维持 `allow_shell: false`，通过 Runtime `permissions.allow: ["Bash(zf *)"]` 与 `zf hook pre-tool` 严格词法白名单（仅允许唯一可执行程序为 `zf`/`$ZF_BIN` 及单引号定界安全 heredoc，拦截 `; | || & ` $() > >>`）双重保障既能调用 `zf` CLI，又阻断任意其他 Shell 命令。
- **目标交付件闭环与自主人工审核**：
  - 取消引擎在 `node accept` 时自动拉起 `review_gate`；由节点 Agent 主动调用 `zf_review_request`（或 `zf review request`），人类提交裁决后自动固化绑定 `version` + `blake3` 的不可变「人工审核交付件」（更新产物版本则旧审核件自动失效 `stale`）；
  - 取消静默退出自动冒充完成；由节点 Agent / 子工作流编排 Agent 主动调用 `zf node finish`，CLI/引擎执行客观检查（出口合法性、必填交付件与 BLAKE3、工作流节点递归核验全部非 `skipped` 子节点、人工审核交付件），**只检查不代做业务决策**；不通过返回退出码 `3` 打回当前 Agent，通过则生成标准「节点完成交付件」（`.zf-completion.md` + `.json`）投递并唤醒上级编排 Agent，由上级自主决策 `zf node accept` 或 `zf node rework` / `zf dispatch resume`。
- **与既有 ADR 的演进关系**：
  - **延续并扩展 [ADR-006](ADR-006-长时审批挂起与会话恢复机制.md)**：保活热等待（15s `notifications/progress` 心跳）聚焦由 `zeroflow-ui` MCP 承担；CLI 兜底路径遇超窗直接返回退出码 `5`（`suspended_waiting_human`）触发优雅挂起与自动唤醒。
  - **延续 [ADR-007](ADR-007-禁用Runtime原生Subagent与Ask策略.md)**：原生 Ask 硬禁并统一收口至 `zf_ask` / `zf ask`；节点内默认放开原生 Subagent；`zf hook pre-tool` 增加 `zf-only` 词法白名单规则。
  - **演进修订 [ADR-009](ADR-009-极简内置核心与工作流插件资产边界.md)**：ZeroFlow Core 内置资产由「14 工具 `zeroflow-core` MCP + 2 Agent + 2 Skill」演进为「`zf` 全链路 CLI + 极简 3 工具 `zeroflow-ui` MCP + 3 Agent（`orchestrator`/`worker`/`studio-copilot`）+ 3 Skill（`zf-core`/`zf-orchestrator`/`zf-workflow-studio`）+ 4 原生 Hook」，业务领域工作流插件化边界保持不变。

## 判定标准

1. 确定性工作流编排、调度、校验与交付件操作是否具备统一的 CLI 接口、机器友好 JSON 输出与确定性退出码；
2. 强 UI 阻塞交互（提问、Gerrit 评审、权限审批）是否具备高填参准确率、单回合保活热等待与零转义痛点；
3. 是否从机制上根除“静默退出误判完成”、“交付件缺失/篡改放行”、“更新版本绕过人工审核”三类工程漏洞；
4. 任意自定义 Agent 绑定节点后，是否无需手工修改提示词即可自动获得完整的 ZeroFlow 节点契约。

## 决策

选择 **选项 C（方案 A）**：彻底移除 `zeroflow-core`（14 工具）并保留第三方外部 MCP；编排设计、运行调度、交付件与节点完成闭环 100% 走 `zf` CLI；仅针对强 UI 人机阻塞交互保留极简 3 工具 `zeroflow-ui` MCP（`zf ui-mcp`）及同源 CLI 兜底；配套实施目标导向 DSL、Agent 自主人工审核与不可变审核交付件、`zf node finish` 递归核验与标准完成交付件、`allow_shell=false` 时的 `zf-only` 词法白名单、自定义 Agent 末尾自动追加 `<zeroflow_node_contract>`、类 Claude Code 极简提问模型及增强型 Gerrit 产物评审台。

## 理由

1. **各归其位**：把确定性工程与离线编排交给最擅长的 CLI，把强结构化长时人机阻塞交互交给最擅长的极简 3 工具 MCP，兼顾工程化组合能力、低上下文成本与流畅 UI 交互体验；
2. **权责清晰**：工具只负责客观检查、固化证据与生成标准交付件，不替代 Agent 做任何语义或路由决策；
3. **安全闭环**：通过版本/BLAKE3 绑定的人工审核交付件、`zf node finish` 递归检查、`zf hook stop` 阻断与 `zf-only` 双重防线，让大规模工作流可预测、可审计、可回溯。

## 影响

- 受影响设计文档：
  - [05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)（升级至 v5.0）
  - [06-审批中心与Gerrit风格产物评审](../design/06-审批中心与Gerrit风格产物评审.md)（升级至 v5.0）
  - [11-v5-CLI优先编排与目标交付件闭环总设计](../design/11-v5-CLI优先编排与目标交付件闭环总设计.md)（新增总设计）
  - [design/README.md](../design/README.md)（同步原则、分层架构图、索引与术语表）
- 后续代码影响面（分 Phase 1~4 落地）：`builtins/`、`crates/zf-cli`、`crates/zf-contracts`、`crates/zf-store`、`crates/zf-vault`、`crates/zf-engine`、`crates/zf-orchestrator`、`crates/zf-workbench`、`plugins/zf-runtime-*`、`official-plugins/` 及 `apps/desktop/src/`。
