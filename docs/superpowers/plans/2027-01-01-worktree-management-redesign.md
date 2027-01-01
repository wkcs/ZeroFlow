# ZeroFlow 工作树（Worktree）使用方式与管理体系重设计（第二阶段）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 ZeroFlow 落地完整的会话级与全局 Worktree 体系：新建会话原生支持「主目录 / 新建 Worktree / 复用已有」、默认 `$ZEROFLOW_HOME/worktrees/<project>/<name>` 集中托管、支持 `shared_directories`（APFS 克隆优先 + 软链回落）与 `.worktreeinclude` 拷贝及异步 Setup 流、统一「删除前体检与保留分支保护」弹窗、项目/全局 Worktree 配置以及升级版跨项目 Worktree 总池管理台。

**Architecture:** 后端在 `zf-contracts` 与 `zf-store` 扩展向后兼容的会话 Worktree 绑定字段与项目/全局配置，在 `crates/zf-workbench/src/worktree.rs` 构建高内聚 Worktree 生命周期服务并统一通过 `resolve_flow_effective_workdir` 驱动普通对话、工作流编排、文件树与内置终端；前端抽离 `RemoveWorktreeDialog`、`WorktreeLaunchPicker`、`WorktreeSessionBadge`、`WorktreeSettingsPane` 与 `WorktreePoolPane` 五大模块接入全站。

**Tech Stack:** Rust (`rusqlite`, `tokio`, `serde_json`, `chrono`, `zf_vault::proc::hidden_command`), Tauri v2, React 18, TypeScript, Vite, CSS Custom Properties (Design System v2), `lucide-react`.

## Global Constraints

- 参考规格：`docs/superpowers/specs/2027-01-01-worktree-management-redesign.md`
- 默认 Worktree 根目录：`$ZEROFLOW_HOME/worktrees/<project-slug>/<wt-name>`（全局可自定义，兼容扫描历史 `.zeroflow/worktrees` 与任意外部 git worktree）。
- Windows 子进程红线：所有外部命令（`git`、`cp`、Setup 脚本、文件管理器）必须走 `zf_vault::proc::hidden_command` 或在 `#[cfg(windows)]` 设 `CREATE_NO_WINDOW`，严禁裸 `Command::new`。
- Rust 编译目标目录：命令统一指定 `CARGO_TARGET_DIR=/Volumes/nick-disk/tmp/zeroflow-target`，避免占用内置系统盘空间。
- 前端红线：零硬编码色值、零 `transition: all`、零原生 `<select>`、最小字号 `11px`、数字加 `.zf-tabular`、纯图标按钮含 `title` 与 `aria-label`、中文代码注释、严禁在提前 return 后调用 React Hooks。
- 严禁在文档、代码或注释中出现外部参考项目名称；严禁 `git push`。

---

### Task 1: 领域模型扩展与 `zf-store` SQLite 幂等迁移（TDD）

**Files:**
- Modify: `crates/zf-contracts/src/model.rs`
- Modify: `crates/zf-store/src/schema.rs`
- Modify: `crates/zf-store/src/store.rs`

**Interfaces:**
- Produces:
  - `WorkspaceWorktreeConfig`, `WorktreeGlobalSettings`, `WorktreeBranchInfo`, `WorkspaceBranchSnapshot`, `WorktreeCreateSpec`, `WorktreeCreateResult`, `WorktreeSetupState`, `WorktreeBoundSession`, `WorktreeInspection`, `WorktreeBranchAction`, `WorktreeRemoveResult`, `BatchWorktreeRemoveItem`, `BatchWorktreeRemoveResult`, `SessionWorktreeLaunchOption`, 扩展版 `WorktreeInfo`
  - `FlowRecord` 新增 4 个向后兼容字段：`worktree_path`, `worktree_branch`, `worktree_base`, `worktree_state`
  - `WorkspaceRecord` 新增 `worktree_config: WorkspaceWorktreeConfig`（存储于 `worktree_config_json`）
  - `Store::update_flow_worktree`, `Store::list_flows_by_worktree_path`, `Store::update_workspace_worktree_config`, `Store::get_app_setting`, `Store::set_app_setting`

- [ ] **Step 1: 在 `zf-contracts/src/model.rs` 定义全量 Worktree 契约结构体并扩展 `WorktreeInfo`**
- [ ] **Step 2: 在 `zf-store/src/schema.rs` 与 `store.rs` 增加 `flows` / `workspaces` 幂等列迁移与 `app_settings` KV 表，并编写单元测试验证读写与旧库平滑升级**
- [ ] **Step 3: 运行 `CARGO_TARGET_DIR=/Volumes/nick-disk/tmp/zeroflow-target cargo test -p zf-contracts -p zf-store --lib`**

---

### Task 2: 独立 Worktree 生命周期服务 `crates/zf-workbench/src/worktree.rs`（TDD）

**Files:**
- Create: `crates/zf-workbench/src/worktree.rs`
- Modify: `crates/zf-workbench/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 的所有契约结构体与 `zf_vault::proc::hidden_command`
- Produces:
  - `WorktreeSetupHub`（管理后台异步 Setup 状态、日志尾部 64 KiB 缓冲与事件广播）
  - `list_workspace_branches(repo_root) -> Result<WorkspaceBranchSnapshot, String>`
  - `switch_workspace_branch(repo_root, branch, create_new) -> Result<String, String>`
  - `fill_branch_template(template, slug_source, branch_type, issue) -> String`
  - `create_worktree_on_disk(...) -> Result<CreatedWorktreePaths, String>`（含默认集中路径、防重名、`shared_directories` APFS clone/软链、`.worktreeinclude` + `copy_paths` 安全拷贝）
  - `spawn_worktree_setup(...)`（异步超时执行 Setup 并流式广播）
  - `inspect_worktree_on_disk(...) -> Result<WorktreeInspection, String>`
  - `remove_worktree_on_disk(...) -> Result<WorktreeRemoveResult, String>`（含强删未合并分支前写入 `refs/zeroflow/saved/<ts>-<slug>` 恢复保护 ref）
  - `list_repo_worktrees(...) -> Result<Vec<WorktreeInfo>, String>`（兼容集中托管目录、历史 `.zeroflow/worktrees` 与外部任意目录）

- [ ] **Step 1: 实现路径安全校验、分支模板填充、`.worktreeinclude` 解析与 `shared_directories`（APFS `cp -cR` 优先 + 软链回落）**
- [ ] **Step 2: 实现分支探测、Worktree 创建、后台 Setup 执行器、体检 `inspect` 与保护性安全删除**
- [ ] **Step 3: 编写覆盖真实 Git 临时仓库的单元测试（创建、重名防撞、路径逃逸拦截、忽略文件拷贝、共享目录、体检、合并/未合并分支删除与恢复 ref 生成）**
- [ ] **Step 4: 运行 `CARGO_TARGET_DIR=/Volumes/nick-disk/tmp/zeroflow-target cargo test -p zf-workbench worktree --lib`**

---

### Task 3: 全链路工作目录隔离与 `zf-workbench` / `zf-orchestrator` / Tauri RPC 接线

**Files:**
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`
- Modify: `crates/zf-workbench/src/state.rs`
- Modify: `crates/zf-workbench/src/service.rs`
- Modify: `crates/zf-workbench/src/protocol.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 `Store` 与 Task 2 `crate::worktree`
- Produces:
  - 统一工作目录解析 `resolve_flow_effective_workdir`（驱动普通对话、工作流编排与节点 `worktree: isolated` 基线/合回分支）
  - 全部 15 个本地 & 远程通用 RPC / Tauri Commands + 扩展 `start_flow` / `start_plain_chat` 接收可选 `worktree` 启动参数 + 自动关闭被删 Worktree 目录的内置终端

- [ ] **Step 1: 在 `zf-orchestrator` 中接入会话级 `flow.worktree_path` / `flow.worktree_branch`（普通对话、编排中枢、节点默认目录及节点级 `worktree: isolated` 基于会话分支切出与合回）**
- [ ] **Step 2: 在 `WorkbenchBackend` 挂载 `WorktreeSetupHub`，扩展 `svc_start_flow` / `svc_start_plain_chat`，并实现全部 15 个 Worktree 服务方法与 `protocol.rs` 分发**
- [ ] **Step 3: 在 `apps/desktop/src-tauri/src/commands.rs` 与 `lib.rs` 注册全部对应 Tauri commands（含远端透明转发）**
- [ ] **Step 4: 补充 `zf-workbench` 端到端服务单测并验证 `cargo test -p zf-store -p zf-workbench --lib` 与 `cargo check -p zf-orchestrator -p zf-workbench -p zeroflow-desktop`**

---

### Task 4: 前端类型契约、API 封装与高仿真 Mock 预览后端

**Files:**
- Modify: `apps/desktop/src/types.ts`
- Modify: `apps/desktop/src/api.ts`
- Modify: `apps/desktop/src/preview/mockBackend.ts`

**Interfaces:**
- Consumes: Task 1 & Task 3 锁定的全部 JSON 字段名与 Tauri command 签名
- Produces:
  - TypeScript 类型：`WorkspaceWorktreeConfig`, `WorktreeGlobalSettings`, `WorkspaceBranchSnapshot`, `WorktreeCreateSpec`, `WorktreeCreateResult`, `WorktreeSetupState`, `WorktreeInspection`, `WorktreeRemoveResult`, `BatchWorktreeRemoveResult`, `SessionWorktreeLaunchOption`, 扩展 `FlowRecord` / `WorkspaceRecord` / `WorktreeInfo`
  - `api.listAllWorktrees`, `api.listWorkspaceBranches`, `api.switchWorkspaceBranch`, `api.createWorktree`, `api.inspectWorktree`, `api.removeWorktreeSafe`, `api.batchRemoveWorktrees`, `api.recreateSessionWorktree`, `api.retryWorktreeSetup`, `api.getWorktreeSetupLog`, `api.getWorkspaceWorktreeConfig`, `api.saveWorkspaceWorktreeConfig`, `api.getWorktreeGlobalSettings`, `api.saveWorktreeGlobalSettings`, `api.openPathInFileManager`；扩展 `api.startFlow` / `api.startPlainChat` 接收可选 `worktree`
  - `mockBackend.ts` 完整可交互模拟（含多个项目、主/托管/外部/已合并/未合并/脏文件 Worktree、实时体检、删除保护与 Setup 日志演示）

- [ ] **Step 1: 完整定义 `types.ts` 与 `api.ts` 方法**
- [ ] **Step 2: 在 `mockBackend.ts` 实现全套有状态可交互 Worktree 模拟，确保纯浏览器预览每条链路都能真实体验**

---

### Task 5: 前端共享核心 Worktree 组件（安全删除体检 + 新建选择器 + 会话头芯片 + 总池管理台）

**Files:**
- Create: `apps/desktop/src/components/worktree/RemoveWorktreeDialog.tsx`
- Create: `apps/desktop/src/components/worktree/WorktreeLaunchPicker.tsx`
- Create: `apps/desktop/src/components/worktree/WorktreeSessionBadge.tsx`
- Create: `apps/desktop/src/components/ops/WorktreePoolPane.tsx`

**Interfaces:**
- Consumes: Task 4 的 `api` 与全部 Worktree 类型、现有 `components/ui` 公共组件库
- Produces:
  - `RemoveWorktreeDialog`（完整展示体检结果、风险提示、共用会话提示、分支处理选项与恢复命令 Toast）
  - `WorktreeLaunchPicker`（三态 `主目录 | 新建 Worktree | 复用已有`，按项目记忆上次偏好，含主目录快捷切分支与模板预览）
  - `WorktreeSessionBadge`（会话头安静芯片 + Popover 操作面板 + 顶部 `preparing / setup_failed / missing` 状态横条）
  - `WorktreePoolPane`（跨项目总池、多维筛选、新建 Worktree 弹窗、批量清理已合并项弹窗、卡片完整生命周期操作）

- [ ] **Step 1: 实现 `RemoveWorktreeDialog.tsx`（含加载态、冲突与未合并风险告警、恢复命令一键复制 Toast）**
- [ ] **Step 2: 实现 `WorktreeLaunchPicker.tsx`（三态选择器、基准分支筛选、模板预览与项目配置摘要）**
- [ ] **Step 3: 实现 `WorktreeSessionBadge.tsx`（头部分支芯片、Popover 详情操作、Setup 进度与外部丢失重建条）**
- [ ] **Step 4: 实现 `WorktreePoolPane.tsx`（跨项目筛选、新建弹窗、批量清理已合并与保留分支汇总、卡片操作）**

---

### Task 6: 项目配置、全局设置与运维总池接入

**Files:**
- Create: `apps/desktop/src/components/config/WorktreeSettingsPane.tsx`
- Modify: `apps/desktop/src/components/WorkspaceConfigModal.tsx`
- Modify: `apps/desktop/src/views/SettingsView.tsx`
- Modify: `apps/desktop/src/components/SettingsModal.tsx`
- Modify: `apps/desktop/src/views/OpsConsoleView.tsx`
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts`
- Modify: `apps/desktop/src/i18n/messages/en.ts`
- Modify: `apps/desktop/src/components/CommandPalette.tsx`

**Interfaces:**
- Consumes: Task 4 & Task 5 组件
- Produces:
  - `SettingsSection` 新增 `"worktree"`（设置弹窗「常规 → Worktree」）
  - `WorkspaceConfigModal` 升级为双分段「常规与环境 | Worktree」
  - `OpsConsoleView` 的 `worktrees` 分页接入 `<WorktreePoolPane />`（支持透传「在此工作树新建会话」回调）

- [ ] **Step 1: 实现 `WorktreeSettingsPane.tsx` 并接入 `SettingsModal.tsx` / `SettingsView.tsx` / `CommandPalette.tsx` / i18n**
- [ ] **Step 2: 在 `WorkspaceConfigModal.tsx` 新增 `Worktree` 分页（基准分支、模板与 `{slug}/{type}/{issue}` 快捷插入、实时示例、共享目录、额外拷贝路径、Setup 命令与超时）**
- [ ] **Step 3: 在 `OpsConsoleView.tsx` 用 `<WorktreePoolPane />` 替换原有旧 Worktree 列表并清理废弃 state**

---

### Task 7: 侧栏、新建会话、会话页全链路隔离与样式精修

**Files:**
- Modify: `apps/desktop/src/App.tsx`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`
- Modify: `apps/desktop/src/views/PlainChatView.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: Task 5 & Task 6 全部组件
- Produces:
  - 新建工作流与普通对话弹窗全接入 `WorktreeLaunchPicker`（支持从总池一键预选复用某 Worktree）
  - 侧栏会话行展示轻巧 Worktree 分支微标与状态点
  - `FlowDetailView` 与 `PlainChatView` 统一计算 `effectiveRootPath` 驱动文件树/文件查看器/内置终端自动隔离，并挂载 `<WorktreeSessionBadge />` 与顶部状态条
  - 删除/归档绑定独立 Worktree 的会话自动拉起 `<RemoveWorktreeDialog />` 安全体检
  - `layout.css` 追加全令牌化 `.zf-wt-*` 样式

- [ ] **Step 1: 在 `App.tsx` 接入新建会话选择器、侧栏分支微标、归档/删除联动安全体检与全局 `<RemoveWorktreeDialog />`**
- [ ] **Step 2: 在 `FlowDetailView.tsx` 与 `PlainChatView.tsx` 接入 `effectiveRootPath` 自动隔离与 `<WorktreeSessionBadge />`**
- [ ] **Step 3: 在 `layout.css` 追加全令牌化 `.zf-wt-*` 样式并执行 `cd apps/desktop && npx tsc --noEmit && npm run build`**

---

### Task 8: 全量测试、静态规范巡检与亮/暗双模式浏览器实景验收

- [ ] **Step 1: 运行全量 Rust 测试与检查（`CARGO_TARGET_DIR=/Volumes/nick-disk/tmp/zeroflow-target cargo test -p zf-contracts -p zf-store -p zf-usage -p zf-workbench --lib` 与 `cargo check -p zf-orchestrator -p zf-bot -p zf-workbench -p zeroflow-desktop`）**
- [ ] **Step 2: 运行前端类型检查、生产构建与静态红线巡检（无裸 `Command::new`、无硬编码色值、无 `transition: all`、无原生 `<select>`、无 `<11px`、无外部竞品名称）**
- [ ] **Step 3: 拉起 `http://localhost:1420` 委派 `browser` 子代理执行亮/暗双模式全流程实景验收（新建会话三态选择、侧栏微标、会话头芯片与 Popover、归档/删除联动体检弹窗、项目 Worktree 配置、设置 Worktree 全局配置、运维与度量 Worktree 总池筛选/新建/合并/安全删除/批量清理），修复所有发现问题后分模块提交本地 commit**
