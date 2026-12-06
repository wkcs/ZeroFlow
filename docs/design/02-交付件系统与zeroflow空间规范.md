# 02 交付件系统与 `.zeroflow` 空间规范

## 1. 双空间架构：宿主真相金库 + 工作区 `.zeroflow/` 单向只读镜像

为从根本上杜绝任意 Runtime（含不支持原生 Hook 的外部 CLI）篡改工作流状态与历史产物（[ADR-005](../adr/ADR-005-zeroflow目录只读防护机制.md)），ZeroFlow 将“真相存储”与“工作区展示视图”物理分离：

1. **唯一真相源 — 宿主私有数据目录（`$ZF_HOME`）**：
   - `$ZF_HOME/desktop.db`（SQLite WAL：事件流、节点投影、审批记录、BLAKE3 基线）；
   - `$ZF_HOME/vaults/<workspace-id>/<flow-id>/`：不可变 `.versions/` 交付版本库、流运行快照 `flow.yaml`、审计流 `events.jsonl` 与来源工作流包快照 `package/`。
   - 所有写入操作均由 ZeroFlow Core 进程独占执行，AI 子进程不获知且不依赖此路径。
2. **单向物化镜像 — 工作区 `$WORKSPACE/.zeroflow/`**：
   - 供人类在本地 IDE / 文件管理器直接阅读、对比与归档，亦供 AI 只读查阅 `README.md` / `RESUME.md`。
   - 每次事件或交付件提交到宿主真相库后，由 Core 自动单向原子物化到 `$WORKSPACE/.zeroflow/flows/<flow-id>/`；若检测到工作区镜像被外部进程旁路篡改（BLAKE3 校验漂移），宿主发出 `TamperDetected` 告警并可一键从宿主真相库无损重建镜像，状态机与历史交付永不损坏。

### 工作区镜像目录布局（递归 `Workflow / Node` 模型）

```text
$WORKSPACE/
└── .zeroflow/
    ├── workspace.toml                      # 工作空间绑定元数据（镜像）
    ├── archives/                           # 顶层流结束打包归档 (.tar.zst + .manifest.json)
    └── flows/
        └── 20261206-001/                   # 工作流实例编号
            ├── flow.yaml                   # 实例运行态工作流快照（含动态裂化拓扑）
            ├── README.md                   # 引擎自动物化：原始需求、总进度、指标与审批记录
            ├── RESUME.md                   # 引擎自动物化：断点恢复指南与新会话上下文
            ├── events.jsonl                # 审计事件镜像
            ├── 01-clarify/                 # 节点目录：<order:02>-<node_id>
            │   └── review/
            │       └── prd.md              # 最新已登记版本的物化只读副本
            ├── 02-design/
            │   └── design/
            │       └── tech-spec.md
            ├── 03-task-split/
            │   └── plan/
            │       └── tasks.md
            ├── 04-dev-tasks/               # 动态子工作流节点目录 (kind: workflow, dynamic: true)
            │   ├── 01-auth-module/         # 动态子工作流实例：<sub_order:02>-<task_id>
            │   │   ├── 01-implement/       # 子工作流内部节点
            │   │   │   └── impl/changes.patch
            │   │   └── 02-self-verify/
            │   │       └── verify/report.md
            │   └── 02-db-schema/
            │       ├── 01-implement/
            │       │   └── impl/changes.patch
            │       └── 02-self-verify/
            │           └── verify/report.md
            └── 05-integration-test/
                ├── report/integration.md
                └── artifacts/trace-and-logs.zip
```

### 命名规则约束
1. **节点目录**：`<order:02>-<node_id>`（如 `01-clarify`、`04-dev-tasks`），字典序即逻辑序。
2. **嵌套子工作流目录**：递归嵌套在所属 `kind: workflow` 节点目录之内，子工作流节点自动继承其下全部子节点的必填交付件（零拷贝引用，无需重复登记）。
3. **交付件相对路径**：节点声明的 `path` 拼接在各自专属目录之下，严格校验禁止 `..` 与绝对路径。

---

## 2. 三类交付件模型、校验与版本管理

ZeroFlow 严格规定交付件 `type` **仅限三种**：`markdown`、`code`、`binary`。任何非 `markdown` 且非 `code` 的产物（压缩包、图片、PDF、日志包、构建制品等）统一归类为 `binary`。

| 类型 | 允许 `template` | 登记方式（推荐 MCP / 备选 CLI） | 核心校验项 | 版本与 Diff 机制 | 是否进 Gerrit Review |
| --- | --- | --- | --- | --- | --- |
| `markdown` | **是**（可选） | `zf_artifact_register(name, content=...)` 或 `from_path="$ZF_STAGE_DIR/..."` | UTF-8 编码、模板必填 Frontmatter 与章节、内嵌 `zeroflow-plan` 块语法 | 宿主真相库 `.versions/` 保存不可变全文快照，支持任意 `vA vs vB` 行级 Diff + 渲染对照 | **是** |
| `code` | **否**（禁止） | `zf_artifact_register(name, from_git=true)`（或 `from_path` 补丁文件） | 非空变更核查、`zeroflow:checker` 检查、禁止夹带 `.zeroflow/` 改动 | Git 隐藏 Checkpoint Ref + Unified Diff PatchSet（[ADR-008](../adr/ADR-008-代码交付件版本管理模型.md)） | **是** |
| `binary` | **否**（禁止） | `zf_artifact_register(name, from_path="$ZF_STAGE_DIR/...")` | 文件存在性、大小上限、BLAKE3 摘要、MIME 探测 | 宿主 `.versions/` 内容寻址归档，记录元数据变更 | **否**（仅记录元数据） |

> **易用性改进（v3）**：对 `markdown` 文档，MCP `zf_artifact_register` 支持直接传入内联 `content` 参数（免去先写 `$ZF_STAGE_DIR` 临时文件再传路径的多余步骤），同时继续兼容 `from_path` 处理大文件与二进制产物。

### 2.1 `code` 类型登记原理（结合 Worktree 隔离）
1. 若当前节点运行在隔离 Git Worktree 中（`worktree: isolated`），宿主 `zf_artifact_register(from_git=true)` 自动以**该节点的专属 Worktree 目录**为源，绝不混入主仓库或其他并行子任务的改动；
2. 通过 `zeroflow:vcs` 在临时 `GIT_INDEX_FILE` 中捕获已跟踪与未跟踪改动，不污染用户 `.git/index`；
3. 创建不可变隐藏引用 `refs/zf/checkpoints/<flow_id>/<node_key>/v<N>`，生成标准化 Unified Diff PatchSet 落盘宿主真相库并镜像到工作区；
4. 非 Git 目录自动回退为基于启动快照的目录级 Diff。

### 2.2 `markdown` 模板校验规范
模板文件位于工作流插件包内（如 `<pkg>/templates/prd.md`），顶部通过 `zf_template` Frontmatter 声明约束：

```markdown
---
zf_template:
  required_frontmatter: [title, status]
  required_sections:
    - "## 1. 背景与目标"
    - "## 2. 需求范围"
    - "## 3. 验收标准"
---
# {{title}}
## 1. 背景与目标
...
```

登记时宿主自动校验；若缺失必填 Frontmatter 或章节，直接返回结构化错误清单并拒绝递增版本号。

---

## 3. 防篡改纵深防线（务实可落地版）

```mermaid
flowchart LR
    AI["AI 子进程 (Claude / Codex / ...)"] -->|"尝试直接写 .zeroflow/"| L1["防线 1: zf hook pre-tool 实时精准拦截 (仅检查目标路径, 零误杀)"]
    AI -->|"无原生 Hook Runtime 绕过并改写工作区镜像"| L2["防线 2: 宿主真相库 ($ZF_HOME/vaults/) 完全不受影响"]
    L2 --> L3["防线 3: BLAKE3 完整性校验告警 + 一键从真相库重建物化镜像"]
    AI -->|"合法通道: zf_artifact_register + ZF_RUN_TOKEN"| IPC["本地受权 IPC (SID DACL / 0600)"]
    IPC --> Core["ZeroFlow Core Vault (唯一写者)"]
    Core -->|"1. 校验并原子落盘宿主真相库"| Truth["$ZF_HOME/vaults/ (唯一真相源)"]
    Core -->|"2. 单向物化镜像"| Mirror["$WORKSPACE/.zeroflow/ (展示镜像)"]
```

1. **防线一（原生实时阻断）**：支持原生 `PreToolUse` Hook 的 Runtime（如 Claude Code）强制挂载单文件 Rust 二进制 `zf hook pre-tool`，**仅解析文件路径参数与 Shell 写目标**（不扫文件正文内容），命中 `.zeroflow/` 毫秒级拒绝并引导使用 `zf_artifact_register`。
2. **防线二（真相物理隔离）**：无论底层 Runtime 是否支持原生 Hook，AI 均无法直接破坏 `$ZF_HOME/vaults/` 与 SQLite WAL 中的真实状态与历史版本。
3. **防线三（作用域令牌 + BLAKE3 基线审计）**：本地 IPC 强制校验当前用户权限与 `ZF_RUN_TOKEN`（绑定 `flow_id` + `node_key` + `allowed_artifacts`），A 节点无法冒名登记 B 节点交付件；每次验收与推进自动复核镜像文件 BLAKE3 摘要，发生漂移立即告警。

---

## 4. 交付件读取与渐进式披露（`zf_artifact_read`）

为防止庞大上游产物撑爆下游 Agent 上下文，将原来的 `list / inspect / recall / diff` 四个查询工具收敛为单一正交工具 **`zf_artifact_read`**（CLI 对应 `zf artifact read`）：
- `mode: "list"`：列出当前流或指定节点的最新已登记交付件清单（名称、版本、类型、大小、路径）；
- `mode: "summary"`（召回默认推荐）：返回元数据、最新版本号、未解决评审线程数及 Markdown 标题大纲；
- `mode: "section"` + `section: "## 3. 验收标准"`：按标题精准切片读取；
- `mode: "full"` + `offset` / `limit`：分页读取全文；
- `mode: "diff"` + `from_version` / `to_version`：查看跨版本文本 Diff。

---

## 5. `README.md` 与 `RESUME.md` 的自动物化规范

两个文档由确定性引擎在每次关键事件提交后自动生成并单向物化到 `.zeroflow/flows/<flow-id>/`：

### 5.1 `README.md`
- 顶部自动物化：工作流来源插件包与版本、**用户原始请求（引擎启动时自动落盘，无需编排 Agent 抄写）**、当前状态、总运行/返工/人工统计、递归节点进度表、交付件版本索引与人工审批记录；
- 底部保留受保护区块 `<!-- ZEROFLOW:ORCHESTRATOR-NOTES:START -->`，供编排 Agent 仅通过 `zf_flow_note` 追加关键决策说明。

### 5.2 `RESUME.md`
面向崩溃重启、关机恢复与新会话接管：
- 列出当前 Flow 状态、各活跃/中断节点及其 `resume_session_id`、待处理 `Pending` 审批单 ID 与已登记交付件索引；
- 给出精简的三步接管指引：调用 `zf_flow_status` 核对实时状态 → 绝不重跑已 `Completed` 节点 → 对 `Interrupted` 节点调用 `zf_dispatch(action="resume", target=...)` 续跑。
