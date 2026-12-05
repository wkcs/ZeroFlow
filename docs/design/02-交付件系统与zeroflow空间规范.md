# 02 交付件系统与 `.zeroflow` 空间规范

## 1. `.zeroflow` 目录布局规范

每个绑定到 ZeroFlow 的本地工作空间根目录（`$WORKSPACE`）下均由宿主初始化并维护一个 `.zeroflow/` 目录，用于隔离管理多个并发工作流的状态与交付件：

```text
$WORKSPACE/
└── .zeroflow/
    ├── workspace.toml                      # 工作空间绑定元数据（workspace_id、默认 runtime、并发上限）
    └── flows/
        └── 20261205-001/                   # 工作流实例编号（YYYYMMDD-NNN 或自定义唯一 ID）
            ├── flow.yaml                   # 实例运行态工作流快照（含 dynamic_dag 展开结果）
            ├── README.md                   # 引擎自动物化：总进度、运行/返工/人工次数、审批记录
            ├── RESUME.md                   # 引擎自动物化：断点恢复指南与新会话重启上下文
            ├── events.jsonl                # 不可变追加式审计事件流（与 SQLite WAL 双写对照）
            ├── .versions/                  # 不可变版本快照库（按交付件逻辑 ID 与版本号归档）
            │   ├── index.json              # 全量版本索引 + BLAKE3 哈希清单
            │   └── clarify.prd/
            │       ├── v1/
            │       │   ├── meta.json
            │       │   └── payload.md
            │       └── v2/
            │           ├── meta.json
            │           └── payload.md
            ├── 01-clarify/                 # 节点目录：<order:02>-<node_id>
            │   └── review/
            │       └── prd.md              # 指向当前最新已登记版本的物化文件
            ├── 02-design/
            │   └── design/
            │       └── tech-spec.md
            ├── 03-task-split/
            │   └── plan/
            │       └── tasks.md
            ├── 04-dev-tasks/               # dynamic_dag 容器节点目录
            │   ├── 01-auth-module/         # 动态子任务目录：<sub_order:02>-<task_id>
            │   │   ├── 01-implement/       # Step 目录：<step_order:02>-<step_id>
            │   │   │   └── impl/
            │   │   │       └── changes.patch
            │   │   └── 02-self-verify/
            │   │       └── verify/
            │   │           └── report.md
            │   └── 02-db-schema/
            │       ├── 01-implement/
            │       │   └── impl/changes.patch
            │       └── 02-self-verify/
            │           └── verify/report.md
            └── 05-integration-test/
                ├── report/
                │   └── integration.md
                └── artifacts/
                    └── trace-and-logs.zip
```

### 命名规则约束
1. **节点目录**：`<order:02>-<node_id>`（如 `01-clarify`、`04-dev-tasks`），保证字典序即执行序。
2. **Step 目录**：严格嵌套在所属 Node 目录之内，命名为 `<step_order:02>-<step_id>`（如 `01-implement`）。
3. **动态子任务目录**：嵌套在 `dynamic_dag` 容器节点目录之内，按拓扑确定性编号为 `<sub_order:02>-<task_id>`，其下再嵌套各自的 Step 目录。
4. **交付件相对路径**：Node 或 Step 声明的 `path`（如 `review/prd.md`）拼接在各自专属交付目录之下。

---

## 2. 三类交付件模型、校验与版本管理

ZeroFlow 严格规定交付件 `type` **仅支持三种**：`markdown`、`code`、`binary`。任何非 `markdown` 且非 `code` 的产物（包括压缩包、可执行文件、图片、日志归档、PDF、数据文件等）**全部归类为 `binary`**。

| 类型 | 允许 `template` | 登记方式 | 核心校验项 | 版本与 Diff 机制 | 是否进 Gerrit Review |
| --- | --- | --- | --- | --- | --- |
| `markdown` | **是**（可选） | `zf artifact register --name <n> --from <tmp_file>` | 编码 UTF-8、YAML Frontmatter 必填字段、模板指定的一/二级标题章节完整性 | `.versions/` 保存全文快照，支持任意 `vA vs vB` 行级文本 Diff + 渲染对照 | **是** |
| `code` | **否**（禁止） | `--from-git`（推荐）或 `--from <patch_or_dir>` | 非空变更核查、语法/静态插件（`zeroflow:checker`）检查、禁止夹带 `.zeroflow/` 修改 | Git 隐藏 Ref Checkpoint + 标准化 Unified Diff PatchSet（[ADR-008](../adr/ADR-008-代码交付件版本管理模型.md)） | **是** |
| `binary` | **否**（禁止） | `--from <file>` | 文件存在性、大小上限、BLAKE3 摘要计算、MIME 探测 | `.versions/` 按 BLAKE3 内容寻址去重归档，记录元数据变更 | **否**（仅记录元数据，不进逐行评审） |

### 2.1 `code` 类型登记原理（Git 隐藏 Checkpoint Ref）
执行代码任务的 Agent 直接修改的是工作空间代码库（或其隔离的 Git Worktree），而非直接去写 `.zeroflow/` 下的文件。当它调用 `zf artifact register --name code-changes --from-git` 时：
1. 宿主通过 `zeroflow:vcs` 在临时 `GIT_INDEX_FILE` 中捕获当前工作树快照（包括已跟踪与未跟踪新文件），**绝不修改用户的真实 `.git/index` 暂存区**；
2. 创建不可变隐藏引用 `refs/zf/checkpoints/<flow_id>/<node_path>/<step_id>/v<N>`；
3. 计算与基线（`v0` 初始提交，或上一轮 `v(N-1)`）的 Unified Diff，生成标准化 PatchSet 文件物化到 `.zeroflow/.../<path>`（如 `impl/changes.patch`），同时记录变更文件列表与完整文件内容快照索引，使 Gerrit 评审台既能看“本次相对基线的全部修改”，也能看“v1 到 v2 响应审阅批注的增量修复”。
4. 若工作空间不是 Git 仓库，自动回退为与节点启动前文件树快照进行 `similar` 目录级 Myers Diff 并生成同格式 PatchSet。

### 2.2 `markdown` 模板校验规范
当 `ArtifactSpec.template` 被配置时，模板文件中包含机器可读约束头（例如 `zf_template` Frontmatter）：

```markdown
---
zf_template:
  required_frontmatter: [title, status, owner]
  required_sections:
    - "## 1. 背景与目标"
    - "## 2. 需求范围"
    - "## 3. 验收标准"
---
# {{title}}
## 1. 背景与目标
...
```

Agent 在临时暂存目录 `$ZF_STAGE_DIR` 写好草稿后，执行 `zf artifact register --name prd --from "$ZF_STAGE_DIR/prd.md"`：
- 宿主解析模板校验必填字段与章节；若缺失，立即返回结构化错误（列出缺失章节），**拒绝递增版本号并拒绝节点完成**；
- 通过校验后写入 `.versions/`、更新工作目录软链接/只读副本并记录 `ArtifactRegistered` 事件。

---

## 3. `.zeroflow` 对所有 AI 严格只读的三层防线

**核心规则：任何 AI（包括编排 Agent 与执行 Agent）禁止直接创建、编辑、删除 `.zeroflow/` 目录下的任何文件；唯一写入方式是调用 `zf` CLI/MCP，由宿主 ZeroFlow Core 代写（[ADR-005](../adr/ADR-005-zeroflow目录只读防护机制.md)）。**

```mermaid
flowchart LR
    AI["AI 子进程 (Claude / Codex / ...)"] -->|"直接写 .zeroflow/"| L1["防线 1: PreToolUse Hook 拦截并拒绝"]
    AI -->|"绕过工具用 Shell 重定向写"| L2["防线 2: OS 沙箱 / DACL 只读拒绝写入"]
    L2 -.->|"即便极端环境下非沙箱进程误写"| L3["防线 3: 宿主私有库 BLAKE3 基线审计告警与阻断"]
    AI -->|"合法途径: zf artifact register + ZF_RUN_TOKEN"| IPC["本地 UDS / Named Pipe"]
    IPC --> Core["ZeroFlow Core Vault (唯一写者)"]
    Core -->|"校验 + 版本化 + 更新哈希基线"| ZF[".zeroflow/ 目录"]
```

1. **防线一：OS 级只读沙箱 / 最小权限 DACL**
   - 经由 `ZeroPluginFW` 三平台沙箱机制（Windows DACL / AppContainer、Linux Landlock、macOS SBPL）在拉起 Runtime 子进程时，将 `$WORKSPACE/.zeroflow` 设为 **Read-Only（禁止写/删/重命名）**；
   - 宿主以独立写入权限运行，通过 `$ZF_STAGE_DIR`（位于系统临时目录或 `.zeroflow` 外的受控暂存区）供 AI 暂存待登记草稿，再由 Core 原子搬运入库。
2. **防线二：Runtime PreToolUse Hook 实时拦截**
   - 内置 `protect-zeroflow-dir` Hook 检查所有工具调用参数（文件路径、Shell 命令行中的重定向/移动目标），一旦命中 `.zeroflow` 写入意图立即返回 `deny` 并提示正确命令：`请将文件写入暂存路径后执行 zf artifact register`。
3. **防线三：作用域令牌代理写入 + 宿主私有 BLAKE3 完整性基线**
   - 每次写入必须经过本地 IPC，携带宿主签发的 `ZF_RUN_TOKEN`（绑定 `flow_id` + `node_id` + `step_id` + 允许登记的 `artifact_names`）；A 节点的 Agent 无法越权登记 B 节点的产物。
   - 宿主在私有应用数据目录 `$ZF_HOME/state.db`（AI 进程完全无权访问）记录 `.zeroflow/` 下全部受管文件的 BLAKE3 摘要；每次 `verify` 或状态推进前自动复核，若发现未走 CLI 的外部篡改，立即挂起工作流并上报安全告警。

---

## 4. 交付件的检查、召回与渐进式披露

- **检查（`zf artifact verify`）**：
  - 完整性校验：确认节点/Step 所有 `required: true` 的交付件均已登记且 BLAKE3 与私有库一致；
  - 结构校验：Markdown 模板校验、Plan YAML Schema 校验（如 `zeroflow-plan/v1`）；
  - 插件校验：调用配置在节点上的 `zeroflow:checker` 插件（如代码编译/Lint/OpenAPI 合法性）。
- **召回（`zf artifact recall`）**：
  为避免下游 Agent 上下文窗口被庞大上游产物撑爆，支持**三级渐进式召回**：
  - `--level summary`：仅返回元数据、版本号、摘要及 Markdown 目录大纲（默认推荐）；
  - `--level section --section "## 3. 验收标准"`：按标题/行号范围精准切片；
  - `--level full`：返回完整内容（大文件自动提示分页参数 `--offset`/`--limit`）。

---

## 5. `README.md` 与 `RESUME.md` 的自动物化规范

两个文件均位于 `.zeroflow/flows/<flow-id>/` 下，采用 **“确定性事件物化区块 + 编排 Agent 受保护备注区块”** 混合渲染模型：每次工作流事件提交到 SQLite WAL 后，引擎在毫秒级内原子重写这两个文件。

### 5.1 `README.md` 标准模板

```markdown
<!-- ZEROFLOW:AUTO-GENERATED:HEADER -->
# 工作流运行报告：标准特性研发交付流 (`20261205-001`)

- **模板**：`feature-delivery@1.0.0`
- **当前状态**：`Running`（当前活跃：`04-dev-tasks / 01-auth-module / 01-implement`）
- **创建时间**：`2026-12-05T14:00:00+08:00` | **最近更新**：`2026-12-05T14:32:18+08:00`
- **累计指标**：总运行节点次 `6` | 返工次数 `1` | 人工审批/提问次数 `3`

## 1. 节点与 Step 执行总览

| 序号 | 节点 / Step | 状态 | Agent / Runtime | 起止时间 | 运行次数 | 返工次数 | 人工次数 | 交付件 (最新版本) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 01 | clarify (需求澄清) | Completed | analyst / claude | 14:00 ~ 14:06 | 1 | 0 | 1 | `review/prd.md` (v2) |
| 02 | design (方案设计) | Completed | architect / claude | 14:06 ~ 14:15 | 1 | 0 | 1 | `design/tech-spec.md` (v1) |
| 03 | task-split (开发任务拆分) | Completed | planner / claude | 14:15 ~ 14:21 | 1 | 0 | 1 | `plan/tasks.md` (v1) |
| 04 | dev-tasks (动态容器: 3 子任务) | Running | - | 14:21 ~ - | 1 | 0 | 0 | - |
| 04.01.01 | ↳ auth-module / implement | Running | developer / codex | 14:22 ~ - | 1 | 0 | 0 | 待登记 |

## 2. 人工参与与审批记录

| 时间 | 节点 / Step | 类型 | 摘要 | 裁决结果 |
| --- | --- | --- | --- | --- |
| 14:03:12 | 01-clarify | Question (`req-001`) | 确认是否支持第三方 OAuth 登录 | 用户选择：仅本地 JWT |
| 14:05:40 | 01-clarify | Review (`prd@v1`) | 评审 PRD 第 3 章缺少异常分支 | Request Changes -> v2 Approved |
| 14:21:05 | 04-dev-tasks | PlanGate | 确认 3 个动态子任务及依赖边 | Approved |
<!-- /ZEROFLOW:AUTO-GENERATED:HEADER -->

<!-- ZEROFLOW:ORCHESTRATOR-NOTES:START -->
## 3. 编排决策备注（由编排 Agent 维护）
- 2026-12-05 14:06：根据人类澄清结论，已通知设计节点收敛鉴权方案为无状态 JWT。
<!-- ZEROFLOW:ORCHESTRATOR-NOTES:END -->
```

### 5.2 `RESUME.md` 标准模板

`RESUME.md` 专为“桌面端崩溃重启、主机重启、或用户开启一个全新编排会话接管当前工作流”而设计：

```markdown
# ZeroFlow 会话恢复指南 (`20261205-001`)

> 新会话接管本工作流时，请优先读取本文件与 `README.md`，并通过 `zf flow status` 核对实时状态。

## 1. 当前执行快照
- **Flow 状态**：`WaitingForApproval`
- **恢复指针**：Node `04-dev-tasks` -> 子任务 `01-auth-module` -> Step `01-implement`
- **待处理阻塞项**：
  - 审批单 `apr-20261205-009`（类型：`Permission` / 请求在 Worktree 中执行数据库迁移脚本），当前挂起中。
- **可复用外部会话句柄**：
  - 编排 Agent 会话：`claude:sess_9f8a21c0...`
  - 当前 Step 执行会话：`codex:thr_0192b4...`

## 2. 已完成交付件召回索引
- `clarify.prd@v2` -> `01-clarify/review/prd.md`
- `design.tech-spec@v1` -> `02-design/design/tech-spec.md`
- `task-split.task-plan@v1` -> `03-task-split/plan/tasks.md`

## 3. 新会话恢复引导指令（供编排 Agent 注入）
1. 执行 `zf flow status --flow 20261205-001 --json` 确认事件序列最新游标；
2. 切勿重跑已处于 `Completed` 状态的节点 `01-clarify`、`02-design`、`03-task-split`；
3. 检查审批单 `apr-20261205-009` 是否已裁决；若已批准，调用 `zf dispatch resume --step 04-dev-tasks.auth-module.implement` 唤醒既有执行会话。
```
