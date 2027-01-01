# ZeroFlow 工作树（Worktree）使用方式与管理体系重设计规格（第二阶段）

**日期**：2027-01-01  
**范围**：会话级 Worktree 使用体验、项目与全局 Worktree 配置、跨平台共享大目录与 `.worktreeinclude` 拷贝流水线、删除前体检与安全删除（含保留分支保护）、以及「运维与度量 → Worktree」跨项目治理台升级。

---

## 一、背景与目标

当前 ZeroFlow 的工作树能力存在四类明显短板：

1. **入口隐形**：Worktree 仅在工作流 DSL 声明 `worktree: isolated` 时由编排器在后台创建临时租约，普通对话与新建工作流会话均无法主动选择独立 Worktree，多会话并发改代码容易互相污染。
2. **目录嵌套风险**：历史工作流隔离目录嵌套在主仓库 `.zeroflow/worktrees/` 内，易干扰 IDE 索引、搜索与文件监视器。
3. **缺少大仓初始化能力**：新建 Worktree 是裸检出，缺失 `.env` 等被 `.gitignore` 忽略的本地配置文件，也无法复用主目录的 `node_modules` / `.cache` 等大依赖目录或自动执行 Setup 脚本。
4. **治理粗糙且不安全**：原「运维与度量 → Worktree」仅支持单项目浏览和粗暴的「合入 / 释放 / 强制清理」，缺少删除前体检（未提交文件、未推送提交、是否已合并、是否被其他会话或终端占用）以及未合并分支保护。

本阶段目标：
- **保持「项目 → 会话」清晰侧栏心智模型**，同时让任意会话（工作流会话 & 普通对话）原生支持 **`主目录 | 新建 Worktree | 复用已有 Worktree`**；
- **默认集中托管路径** `$ZEROFLOW_HOME/worktrees/<project-slug>/<wt-name>`（支持全局自定义根目录，同时兼容扫描历史 `.zeroflow/worktrees` 与外部手动创建的 Worktree）；
- **大仓秒级准备流水线**：`shared_directories`（macOS APFS 写时复制克隆优先，跨平台软链回落）+ `.worktreeinclude` 叠加项目 `copy_paths` 安全拷贝 + 异步 Setup 初始化脚本流式日志；
- **安全删除与全生命周期治理**：会话归档/删除与池内删除统一经过「删除前体检弹窗」，绝不静默丢弃未提交改动或未合并分支，强删未合并分支前写入恢复保护 ref。

---

## 二、Unslop 视觉与工程约束

- **沉静克制**：侧栏会话行仅以极简 `12px` 分支图标 + 低饱和次级分支短名标注独立 Worktree，不堆砌彩色边框药丸；会话头部以安静可点击芯片展示当前 Worktree；
- **零硬编码色值**：所有新增样式严格引用 `apps/desktop/src/styles/tokens.css` 语义令牌，亮/暗双模式与 5 套主题全适配；
- **排版与交互红线**：最小字号 `11px`、数字加 `.zf-tabular`、禁用 `transition: all`、禁用原生 `<select>`、纯图标按钮必配 `title` 与 `aria-label`、自定义控件配 `:focus-visible`；
- **Windows 子进程红线**：所有 Git 与 Setup 外部命令调用统一经 `zf_vault::proc::hidden_command` 或 `CREATE_NO_WINDOW` 构造，严禁裸 `Command::new`。

---

## 三、模块一：数据模型与后端生命周期引擎

### 3.1 SQLite 幂等扩展（`crates/zf-store`）

1. **`flows` 表新增 4 列（全部 `NULL` 兼容历史会话）**：
   - `worktree_path TEXT`：绑定的工作树规范路径；`NULL` 表示在项目主目录运行
   - `worktree_branch TEXT`：绑定分支名
   - `worktree_base TEXT`：创建时的基准分支/ref（用于合并状态与领先提交计算）
   - `worktree_state TEXT`：`ready | preparing | setup_failed | missing | removed`
2. **`workspaces` 表新增 1 列**：
   - `worktree_config_json TEXT NOT NULL DEFAULT '{}'`：序列化 `WorkspaceWorktreeConfig`
     ```json
     {
       "default_base_branch": null,
       "branch_template": "zf/{slug}",
       "shared_directories": [],
       "copy_paths": [],
       "setup_command": null,
       "setup_timeout_secs": 300
     }
     ```
3. **全局设置存储（`app_settings` / `kv_settings` 幂等建表）**：
   - `worktree_global_settings`：
     ```json
     {
       "root_dir": null,
       "show_external_worktrees": true
     }
     ```
   - `root_dir` 为空时默认解析为 `$ZEROFLOW_HOME/worktrees`。

### 3.2 Worktree 生命周期服务（`crates/zf-workbench/src/worktree.rs`）

1. **分支与基线探测（`list_workspace_branches`）**：
   - 列出当前检出分支（`current_branch`、`head_oid`、`is_detached`）、本地分支列表（标注是否已被其他 Worktree 检出）、远端分支列表与推荐默认基线；
   - 支持 `switch_workspace_branch(workspace_id, branch, create_new)` 在主目录快速切换或新建本地分支（返回冲突错误或切换结果）。
2. **创建与准备流水线（`create_worktree`）**：
   - **分支名解析**：用户显式填写分支名优先；留空则按项目 `branch_template`（支持 `{slug}`、`{type}`、`{issue}` 占位符，默认 `zf/{slug}`）基于提示文本或短 ID 规范化生成，若本地分支或目录已存在自动追加 `-2`、`-3` 防碰撞。
   - **磁盘路径**：`<effective_root>/<sanitized_project_slug>/<sanitized_dir_name>`（`effective_root` 取全局自定义 `root_dir` 或 `$ZEROFLOW_HOME/worktrees`）。
   - **Git 创建**：`git -C <repo> worktree add -b <branch> <target_dir> <base_ref>`（若选择检出已有本地/远端分支则走对应无 `-b` 或 `--track` 路径），严格走 `hidden_command("git")`。
   - **共享大目录（`shared_directories`）**：
     - 逐条校验相对路径安全（禁绝对路径、`..`、`.git`、NUL）、存在于主仓库目录、且经 `git check-ignore` 确认属于 gitignored；
     - macOS 优先通过 `hidden_command("cp").args(["-cR", src, dst])` 执行 APFS 零额外空间克隆；非 macOS 或非 APFS 失败自动回落符号链接（Unix `symlink`，Windows 目录联接/symlink）；跳过目标已存在路径，单条失败记入警告不阻断整体创建。
   - **独立拷贝私密配置（`.worktreeinclude` + 项目 `copy_paths`）**：
     - 自动读取主仓库根目录 `.worktreeinclude`（跳过空行与 `#` 注释，支持字面路径与基础通配模式），叠加项目 `copy_paths` 去重；
     - 严格安全检查：禁绝对路径、`..`、`.git`、通配逃逸，且对源路径 `canonicalize` 后验证仍在主仓库根内；通过 `git ls-files` 跳过已被 Git 跟踪的文件，仅拷贝未跟踪/忽略文件，且不覆盖目标已存在文件。
   - **异步 Setup 初始化脚本**：
     - 若 `setup_command` 非空，先将绑定会话置为 `worktree_state = "preparing"` 并立即返回；后台 `tokio::spawn` 使用 `CREATE_NO_WINDOW` 隔离方式在 `<worktree_dir>` 中执行脚本（带 `setup_timeout_secs` 超时，保留尾部 64 KiB 输出日志），实时向前端广播 `zeroflow://worktree-setup-updated`；
     - 执行成功更新为 `ready`，失败或超时更新为 `setup_failed` 并记录尾部错误日志供界面展示「重试 Setup」或「跳过继续」。
3. **删除前状态体检（`inspect_worktree`）**：
   - 返回 `WorktreeInspection`：
     - `workspace_id`、`path`、`branch`、`base_branch`、`head_oid`、`exists`、`branch_exists`、`is_main`、`is_zeroflow`
     - `uncommitted_count`、`uncommitted_preview`（前 12 行 `git status --porcelain`，忽略 `.zeroflow`）
     - `ahead_commits`（相对 `base_branch` 未合并提交数）
     - `unpushed_commits`（相对上游 tracking 分支未推送提交数；无 upstream 时按 `ahead_commits` 计算）
     - `merged_into_base`（`git merge-base --is-ancestor <branch> <base_branch>`）
     - `has_conflict`
     - `bound_sessions`：`Array<{ flow_id, title, status, is_running }>`
     - `open_terminals_count`（当前指向该目录的活跃内置终端数）
     - `at_stake`（布尔：`uncommitted_count > 0 || (ahead_commits > 0 && !merged_into_base) || has_conflict`）
4. **安全删除与保留分支保护（`remove_worktree_safe` & `batch_remove_worktrees`）**：
   - 参数：`workspace_id`、`worktree_path`、`branch_action: "keep" | "delete_if_merged" | "force_delete"`、`force_remove_dir: bool`；
   - 第一步：自动关闭指向该 `worktree_path`（或其子目录）的全部内置终端句柄，解除文件占用（解决 Windows/macOS 目录锁问题）；
   - 第二步：若 `branch_action == "force_delete"` 且该分支尚未合并进基线，先执行 `git update-ref refs/zeroflow/saved/<ts>-<slug> <head_oid>` 写入 30 天内可找回的保护 ref，并在返回体携带 `saved_ref` 与一键恢复命令 `git -C <repo> branch recovered <head_oid>`；
   - 第三步：执行 `git worktree remove [--force] <path>` 与 `git worktree prune`；
   - 第四步：按 `branch_action` 处理本地分支（`keep` 保留；`delete_if_merged` 仅在安全 `git branch -d` 成功时删除，未合并自动保留并在结果注明 `branch_preserved: true`；`force_delete` 执行 `git branch -D`）；
   - 第五步：将所有绑定该路径的会话更新为 `worktree_state = "removed"`（保留聊天与流历史），广播 `zeroflow://worktree-updated` 与 `zeroflow://flow-updated`。
5. **外部误删重建恢复（`recreate_session_worktree`）**：
   - 当会话绑定的 `worktree_path` 在磁盘上已消失时，自动标记 `missing`；
   - 支持 `mode: "recreate"`（基于项目最新默认基线新建 Worktree、执行共享与拷贝并重新绑定该会话）或 `mode: "fallback_main"`（解除绑定，回落主目录继续工作）。
6. **全链路目录自动隔离**：
   - 新增统一解析函数 `resolve_flow_effective_workdir(workspace_id, flow_id)`：若会话绑定了处于 `ready | preparing | setup_failed` 的存在目录，则返回该 `worktree_path`，否则回落 `workspace.root_path`；
   - 普通对话、工作流编排器、右侧文件树、文件内容查看器、内置终端全部基于有效工作目录运行；
   - 工作流节点若声明 `worktree: isolated` 且所属会话本身已绑定会话级 Worktree，节点子工作树默认以会话 Worktree 分支为基线并在节点完成时合回会话分支（不再硬合回 `main`）。

---

## 四、模块二：会话级交互与页面集成

### 4.1 新建会话弹窗升级（`WorktreeLaunchPicker.tsx`）

集成至 [App.tsx](file:///Users/nick/.gemini/antigravity/worktrees/ZeroFlow/refactor_navigation_and_metrics/apps/desktop/src/App.tsx) 的新建会话弹窗（工作流会话与普通对话共用），并按 `workspace_id` 在 `localStorage` 记忆上次选择：
- 三态分段：`主目录 | 新建 Worktree | 复用已有`；
- **主目录**：显示当前主目录分支名与快捷「切换分支」下拉（支持搜索本地分支或新建分支，若主目录有运行中会话给出温和提示）；
- **新建 Worktree**：
  - 基准分支选择（搜索本地分支 / 远端分支，默认预选项目默认基线或当前分支）；
  - 分支名输入框（留空时右侧实时展示按项目模板自动生成的预览名，如 `zf/task-0101`）；
  - 若项目配置了共享目录 / 拷贝路径 / Setup 命令，以单行安静提示呈现（附直达「项目 Worktree 配置」链接）；
- **复用已有**：列出当前项目下除主工作区外的有效 Worktree（分支名、未提交数、已关联会话数），一键复用。

### 4.2 侧栏微标与会话头部组件（`WorktreeSessionBadge.tsx`）

- **侧栏会话行（`App.tsx`）**：绑定了独立 Worktree（非 `removed`）的会话在标题下方或右侧元信息中展示简洁的 `GitBranch` 图标 + 短分支名（`--zf-text-2xs`、`--zf-text-muted`），若状态为 `missing` / `setup_failed` 展示温和状态点；悬停 `title` 显示完整分支与路径。
- **会话头部芯片（`FlowDetailView.tsx` & `PlainChatView.tsx`）**：
  - 标题旁显示可点击安静芯片（如 `⎇ zf/auth-flow`）；
  - 点击打开轻量 `<Popover>`：展示分支、基线对比（`+ahead`、未提交数）、规范路径、一键操作（复制路径、在系统文件管理器打开、合并到基准分支、安全移除工作树）；
- **会话顶部状态条（条件渲染）**：
  - `preparing`：轻量进度条 + 「正在准备 Worktree 与初始化环境…」+ 展开/收起实时 Setup 日志；
  - `setup_failed`：温和警告条 + 错误尾行 + 「重试 Setup」「忽略继续」按钮；
  - `missing`：目录已被外部移除提示 + 「基于最新基线重建」「切回主目录」按钮。

### 4.3 归档 / 删除会话联动安全体检（`RemoveWorktreeDialog.tsx`）

- 删除或归档绑定了活跃独立 Worktree 的会话时：
  - 若有其他会话共用同一 Worktree，仅正常归档/删除本会话并提示「该 Worktree 仍被 N 个其他会话使用，已自动保留」；
  - 若无其他会话共用，先完成体检并弹出共享 `<RemoveWorktreeDialog />`：清晰列出分支、路径、未提交改动数与预览、未推送/未合并提交数、活跃终端数；
  - 提供明确按钮：安全情形下主推「移除目录并删除分支」（已合并）或「仅移除目录（保留分支）」，风险情形下醒目标注受影响改动/提交并默认安全按钮「保留工作树」，支持显式选择「强制移除目录」或「强制移除并删除分支（保留恢复快照）」。

---

## 五、模块三：项目级与全局 Worktree 配置

### 5.1 项目配置弹窗升级（`WorkspaceConfigModal.tsx`）

将项目配置弹窗拆为顶部两项分段导航：**`常规与环境 | Worktree`**（保持弹窗紧凑）：
- `常规与环境`：保留原有项目名称、并发上限、挂载 MCP、环境变量与项目检查命令；
- `Worktree`：
  - 默认基准分支（可选具体分支或「自动使用当前分支」）；
  - 分支命名模板输入框（默认 `zf/{slug}`）+ 一键插入占位符标签 `{slug}` `{type}` `{issue}` + 实时示例预览；
  - 共享大目录 `shared_directories`（多行文本，每行一个相对路径如 `node_modules`、`.cache`，说明优先 APFS 克隆、失败回落软链）；
  - 额外拷贝文件 `copy_paths`（多行文本，每行一个相对路径如 `.env.local`，提示自动叠加仓库根 `.worktreeinclude`）；
  - Setup 初始化命令（多行脚本，如 `pnpm install`）+ 超时分钟选择（1 / 3 / 5 / 10 / 15 / 30 分钟）。

### 5.2 设置弹窗新增「Worktree」全局配置（`WorktreeSettingsPane.tsx`）

在 [SettingsModal.tsx](file:///Users/nick/.gemini/antigravity/worktrees/ZeroFlow/refactor_navigation_and_metrics/apps/desktop/src/components/SettingsModal.tsx) 左侧「常规」分组下新增 **`Worktree`**（位于 `用量统计` 之后，关键词 `worktree git branch root external 工作树 分支 根目录 外部`）：
- 全局 Worktree 存放根目录（留空则使用默认 `$ZEROFLOW_HOME/worktrees`，展示当前实际生效路径，支持「浏览选择」与「恢复默认」）；
- 开关「在 Worktree 总池中默认显示外部手动创建的工作树」。

---

## 六、模块四：全面升级「运维与度量 → Worktree」管理台（`WorktreePoolPane.tsx`）

抽离自 [OpsConsoleView.tsx](file:///Users/nick/.gemini/antigravity/worktrees/ZeroFlow/refactor_navigation_and_metrics/apps/desktop/src/views/OpsConsoleView.tsx) 为独立高内聚组件 `apps/desktop/src/components/ops/WorktreePoolPane.tsx`：
- **顶部工具栏**：
  - 项目筛选（`全部项目` / 单个项目）；
  - 来源分段（`全部 | ZeroFlow 托管 | 外部`）；
  - 状态筛选（`全部 | 有未提交 | 已合并可清理`）；
  - 右侧操作：`批量清理已合并`、`新建 Worktree`、手动刷新按钮。
- **Worktree 卡片列表（发丝卡片，按项目分组或扁平带项目徽标）**：
  - 信息行：项目名、托管类型标签（主工作区 / ZeroFlow 托管 / 外部）、分支与基准（`branch` / `base`、`head_oid`）、状态徽标（`+ahead`、未推送、已合并、未提交数、冲突）、已关联会话跳转按钮；
  - 路径行：等宽完整路径 + 复制按钮 + 在系统文件管理器打开按钮；
  - 操作区：「在此工作树新建会话」（打开新建会话弹窗并自动预选复用该 Worktree）、「合入目标分支」（支持选择目标分支与冲突安全回滚提示）、「安全删除」（统一弹出 `<RemoveWorktreeDialog />`）。
- **新建 Worktree 弹窗 & 批量清理已合并弹窗**：
  - 批量清理默认勾选「无未提交改动且已合并」的托管 Worktree，允许复选调整，完成后汇总释放数量与被自动保护保留的未合并分支清单。

---

## 七、后端 RPC 契约总表（本地 & SSH 远端透明互通）

| RPC / Tauri Command | 入参 | 返回 |
| :--- | :--- | :--- |
| `list_all_worktrees` | `{ workspace_id?: string \| null, include_external?: bool }` | `WorktreeInfo[]`（扩展含 `workspace_name`, `base_branch`, `merged_into_base`, `unpushed_commits`, `bound_sessions`, `setup_state`） |
| `list_workspace_branches` | `{ workspace_id: string }` | `WorkspaceBranchSnapshot` |
| `switch_workspace_branch` | `{ workspace_id: string, branch: string, create_new?: bool }` | `{ branch: string }` |
| `create_worktree` | `{ workspace_id: string, spec: WorktreeCreateSpec }` | `WorktreeCreateResult` |
| `inspect_worktree` | `{ workspace_id: string, worktree_path: string }` | `WorktreeInspection` |
| `remove_worktree_safe` | `{ workspace_id: string, worktree_path: string, branch_action: "keep" \| "delete_if_merged" \| "force_delete", force_remove_dir?: bool }` | `WorktreeRemoveResult` |
| `batch_remove_worktrees` | `{ items: Array<{ workspace_id, worktree_path, branch_action, force_remove_dir }> }` | `BatchWorktreeRemoveResult` |
| `recreate_session_worktree` | `{ workspace_id: string, flow_id: string, mode: "recreate" \| "fallback_main" }` | `FlowRecord` |
| `retry_worktree_setup` | `{ workspace_id: string, worktree_path: string }` | `WorktreeSetupState` |
| `get_worktree_setup_log` | `{ worktree_path: string }` | `WorktreeSetupState` |
| `get_workspace_worktree_config` | `{ workspace_id: string }` | `WorkspaceWorktreeConfig` |
| `save_workspace_worktree_config` | `{ workspace_id: string, config: WorkspaceWorktreeConfig }` | `WorkspaceWorktreeConfig` |
| `get_worktree_global_settings` | `{}` | `WorktreeGlobalSettings` |
| `save_worktree_global_settings` | `{ settings: WorktreeGlobalSettings }` | `WorktreeGlobalSettings` |
| `open_path_in_file_manager` | `{ path: string }` | `void`（仅本地模式，使用系统文件管理器打开；Windows 走 `hidden_command`） |
| `start_flow` / `start_plain_chat` | 新增可选参数 `worktree?: SessionWorktreeLaunchOption \| null` | `FlowRecord`（含 `worktree_path/branch/base/state`） |

实时事件：
- `zeroflow://worktree-updated`：创建、合并、删除或状态变化时广播
- `zeroflow://worktree-setup-updated`：后台 Setup 启动、增量输出、完成或失败时广播

---

## 八、测试与验收计划

1. **Rust 后端单元测试与集成测试**：
   - `zf-store`：幂等迁移、会话 Worktree 读写、按路径反查绑定会话、项目配置与全局配置读写；
   - `zf-workbench::worktree`：基于 `tempfile::TempDir` 真实 Git 仓库测试分支模板与重名防撞、集中根目录路径生成、`.worktreeinclude` + `copy_paths` 安全边界（拒 `..`/绝对路径/软链逃逸/不覆写跟踪文件）、`shared_directories` 共享、Setup 成功/失败/超时、`inspect_worktree` 各项指标、`remove_worktree_safe`（保留分支 / 删已合并分支 / 强删未合并分支生成恢复 ref）、外部误删后重建恢复。
2. **静态与跨平台红线检查**：
   - 全量 `cargo test -p zf-store -p zf-workbench --lib` 与 `cargo check -p zf-orchestrator -p zf-workbench -p zeroflow-desktop`（使用外接盘 `CARGO_TARGET_DIR` 防占满内置系统盘）；
   - 核查零裸 `Command::new`；
   - 前端 `npx tsc --noEmit && npm run build` 0 errors，零硬编码色值、零 `transition: all`、零原生 `<select>`、零 `<11px` 字号。
3. **浏览器亮/暗双模式实景验收（`http://localhost:1420`）**：
   - 新建会话弹窗三态选择（主目录切分支 / 新建 Worktree 模板预览 / 复用已有 Worktree）并验证创建后侧栏分支微标与会话头部芯片；
   - 会话头 Popover、Setup 状态条、外部丢失提示条及删除/归档联动 `<RemoveWorktreeDialog />` 安全体检弹窗；
   - 项目配置弹窗 `Worktree` 分段（占位符插入、实时示例、共享/拷贝/Setup 保存）；
   - 设置弹窗「常规 → Worktree」全局路径与开关；
   - 「运维与度量 → Worktree」跨项目总池、筛选、新建 Worktree、合并、安全删除与批量清理已合并项全流程（亮色 + 暗色双模式，控制台零错误）。
