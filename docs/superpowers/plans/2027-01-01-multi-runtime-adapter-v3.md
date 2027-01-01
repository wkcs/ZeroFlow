# ZeroFlow 多运行时适配架构 v3 与一期核心能力实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将 ZeroFlow 升级至 `zeroflow:runtime@3.0.0` 与 `zeroflow:hook@2.0.0` 会话态长驻契约，一次性迁移仓内全部 9 个 Runtime 插件，落地热会话进程池、运行时原生权限模式直出、三路合一实时审批网关与一等公民 Subagent 体系（含根治 `zf-hook-builtin` 误封 Bug），并完成本地/远端/桌面端/Mock 预览全栈多面一致性对齐。

**Architecture:** 底座采用 ZPF v2 WIT 会话级资源 `open-session() -> own<agent-session>` 取代单回合 `execute()`，将热会话池（`WarmSessionPool`）、三路合一权限网关（`PermissionGateway`）与嵌套子代理追踪器（`SubagentTracker`）收口于 Rust 单例常驻内核 `zf-orchestrator` 内；所有 Runtime 专属方言、原生权限映射与子代理协议解析完全封死在各自 `plugins/zf-runtime-*` 内，桌面端（Tauri v2 + React 19）100% 能力驱动渲染。

**Tech Stack:** Rust Workspace（ZPF v2 WIT + `zpf-bindgen` + Tokio + Rusqlite WAL）、Tauri v2、React 19、TypeScript、Vite、Bun Test、Node 静态护栏。

## Global Constraints

- 全中文规范：对话交流、文档、新增/修改代码注释统一使用中文；UI 文案零感叹号、零 Emoji、零多余解释。
- 严格遵循设计规格 `docs/superpowers/specs/2027-01-01-multi-runtime-adapter-v3-design.md`，内部 API 一次性迁完删旧，不留长期双轨垫片。
- 原生权限直出：UI 与持久层展示并保存各 Runtime 原厂权限模式 ID 与名称，绝不捏造统一假名；仅内部使用 `rank: 1..4` 做跨运行时/子代理“只窄不宽”安全比较。
- 零污染原则：用户选“本会话总是允许”仅记入 ZeroFlow `session_permission_grants` 表，回传外部 CLI 永远使用 `allow_once`（Claude 强制 `destination: "session"`），绝不写脏 `~/.claude` / `~/.codex` 等用户目录。
- 跨平台无黑框：同步子进程统一 `zf_vault::proc::hidden_command`，异步子进程统一 `zf_runtime_kit::proc::configure_isolated_command`（Windows `CREATE_NO_WINDOW`）与 `kill_process_tree`。
- SQLite 向前兼容：所有新增列/表必须写入幂等增量迁移入口，绝不破坏存量用户库。
- 单文件 2,500 行棘轮：所有新子系统独立拆模块文件，严禁继续膨胀已近上限的 `protocol.rs`、`store.rs`、`orchestrator.rs`、`ChatComposer.tsx`。
- 禁止原生 `<select>`、CSS `transition: all`、硬编码 `#hex`、`e.metaKey` 硬编码；所有输入提交接 `useImeCompositionGuard`；快捷键统一进 `apps/desktop/src/platform/shortcuts.ts`。
- 禁止测试中使用固定 `sleep` 等待异步、禁止依赖外网或用户真实 `$ZF_HOME`；禁止自动 `git push`。

---

## 文件分解地图（File Structure）

| 模块领域 | 新建文件 | 关键改动文件 |
| :--- | :--- | :--- |
| 领域安全与契约 | `crates/zf-contracts/src/command_safety.rs` | `contracts/zeroflow.wit`、`crates/zf-contracts/src/{lib,hook_rules}.rs` |
| SQLite 持久化 | `crates/zf-store/src/runtime_v3_store.rs` | `crates/zf-store/src/{lib,schema,store}.rs` |
| 宿主与契约测试 | `crates/zf-host/src/runtime_v3_validation.rs`、`crates/zf-runtime-kit/src/contract_test.rs` | `crates/zf-host/src/zpf_host.rs`、`crates/zf-runtime-kit/src/{lib,acp}.rs` |
| 内置 Hook 与 9 插件 | `plugins/zf-runtime-codex/src/shared_server.rs` | `plugins/zf-hook-builtin/src/lib.rs`、`plugins/zf-runtime-{claude,codebuddy,codex,pi,opencode,agy,qoder,dsh,grok-build}/src/*.rs` |
| 编排核心 | `crates/zf-orchestrator/src/{session_pool,permission_gateway,subagent_tracker}.rs` | `crates/zf-orchestrator/src/{lib,ipc_handler,orchestrator,session_binding}.rs`、`crates/zf-orchestrator/src/execenv/exec_spec_builder.rs`、`crates/zf-cli/src/hook.rs` |
| 工作台与远端 RPC | `crates/zf-workbench/src/{protocol_runtime_v3,service_runtime_v3}.rs` | `crates/zf-workbench/src/{protocol,service,server}.rs`、`apps/desktop/src-tauri/src/commands.rs`、`crates/zf-remote/src/*.rs` |
| 桌面端前端与预览 | `apps/desktop/src/components/chat/{PermissionModePicker,SubagentRunGroup,SubagentDetailDrawer}.tsx` | `apps/desktop/src/{types,api}.ts`、`apps/desktop/src/platform/shortcuts.ts`、`apps/desktop/src/i18n/messages/{zh-Hans,en}.ts`、`apps/desktop/src/components/chat/{chatTypes,liveTurnDelta,flowSessionStore,ChatComposer,InlineApprovalDock,MessagesTimeline}.tsx`、`apps/desktop/src/views/{PlainChatView,FlowDetailView}.tsx`、`apps/desktop/src/preview/mockBackend.ts` |

---

### Task 1: 高危命令红线、符号链接路径校验与 `NATIVE_SUBAGENT_TOOLS` 单一真相源

**Files:**
- Create: `crates/zf-contracts/src/command_safety.rs`
- Modify: `crates/zf-contracts/src/lib.rs:1-20`
- Modify: `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs:475-495`
- Test: `crates/zf-contracts/src/command_safety.rs`（内置 `#[cfg(test)]` 模块）

**Interfaces:**
- Consumes: `zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS`
- Produces:
  - `pub fn is_destructive_command(command: &str) -> Option<&'static str>`
  - `pub fn is_safe_for_session_grant(command: &str) -> bool`
  - `pub fn resolve_canonical_target_path(workspace_root: &Path, raw_path: &str) -> Result<PathBuf, String>`
  - `pub fn is_path_within_workspace(workspace_root: &Path, raw_path: &str) -> bool`
  - `pub fn touches_dot_git(workspace_root: &Path, raw_path: &str) -> bool`

- [ ] **Step 1: 编写失败的单元测试（高危命令解包、通配符过滤、符号链接越界与 `.git` 防护）**

在 `crates/zf-contracts/src/command_safety.rs` 先写入占位桩函数与完整失败测试，并在 `crates/zf-contracts/src/lib.rs` 导出 `pub mod command_safety;`：

```rust
//! 确定性命令高危红线与路径符号链接安全校验（供 `PermissionGateway` 与 Runtime Hook 共享）。

use std::path::{Path, PathBuf};

pub fn is_destructive_command(_command: &str) -> Option<&'static str> {
    None
}

pub fn is_safe_for_session_grant(_command: &str) -> bool {
    true
}

pub fn resolve_canonical_target_path(_workspace_root: &Path, raw_path: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(raw_path))
}

pub fn is_path_within_workspace(_workspace_root: &Path, _raw_path: &str) -> bool {
    true
}

pub fn touches_dot_git(_workspace_root: &Path, _raw_path: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_destructive_commands_including_shell_wrappers() {
        assert!(is_destructive_command("rm -rf ./dist").is_some());
        assert!(is_destructive_command("git push --force origin main").is_some());
        assert!(is_destructive_command("git reset --hard HEAD~1").is_some());
        assert!(is_destructive_command("/bin/zsh -lc 'echo ok && sudo rm -f /etc/hosts'").is_some());
        assert!(is_destructive_command("find . -name '*.tmp' -delete").is_some());
        assert!(is_destructive_command("dd if=/dev/zero of=/dev/disk2").is_some());
        assert!(is_destructive_command("cargo test -p zf-contracts").is_none());
        assert!(is_destructive_command("git status --short").is_none());
    }

    #[test]
    fn rejects_wildcard_and_destructive_commands_from_session_grant() {
        assert!(!is_safe_for_session_grant("rm -rf build"));
        assert!(!is_safe_for_session_grant("chmod -R 777 *"));
        assert!(!is_safe_for_session_grant("bash -c 'cargo *'"));
        assert!(is_safe_for_session_grant("cargo test -p zf-contracts"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape_and_dot_git_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("escape_link")).unwrap();

        assert!(is_path_within_workspace(&ws, "src/new_dir/file.rs"));
        assert!(!is_path_within_workspace(&ws, "escape_link/pwned.txt"));
        assert!(!is_path_within_workspace(&ws, "../outside/pwned.txt"));
        assert!(touches_dot_git(&ws, ".git/config"));
        assert!(touches_dot_git(&ws, "./.git/hooks/pre-commit"));
        assert!(!touches_dot_git(&ws, "src/git_helper.rs"));
    }
}
```

- [ ] **Step 2: 运行定向测试确认红灯失败**

Run: `cargo test -p zf-contracts command_safety::tests`
Expected: FAIL（`detects_destructive_commands_including_shell_wrappers` 等全部断言失败）

- [ ] **Step 3: 实现完整的高危命令词法识别、Shell 包裹解包与符号链接规范化校验，并统一 `exec_spec_builder.rs` 复用 `NATIVE_SUBAGENT_TOOLS`**

在 `crates/zf-contracts/src/command_safety.rs` 补全实现：

```rust
//! 确定性命令高危红线与路径符号链接安全校验（供 `PermissionGateway` 与 Runtime Hook 共享）。

use std::path::{Component, Path, PathBuf};

/// 拆解 `sh -c '...'` / `bash -lc "..."` / `zsh -lc '...'` / `powershell -Command "..."` 外壳以暴露真实内层命令。
fn unwrap_shell_segments(command: &str) -> Vec<String> {
    let mut out = vec![command.trim().to_string()];
    let lower = command.to_ascii_lowercase();
    for flag in ["-lc ", "-c ", "-command "] {
        if let Some(idx) = lower.find(flag) {
            let rest = command[idx + flag.len()..].trim();
            let unquoted = rest
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                .unwrap_or(rest);
            if !unquoted.is_empty() {
                out.push(unquoted.to_string());
            }
        }
    }
    out
}

/// 按 `&&` / `||` / `;` / `|` 切分命令片段，逐段检查确定性高危模式。
pub fn is_destructive_command(command: &str) -> Option<&'static str> {
    for raw in unwrap_shell_segments(command) {
        for part in raw.split(|c| c == ';' || c == '|' || c == '\n') {
            for seg in part.split("&&") {
                let s = seg.trim();
                if s.is_empty() {
                    continue;
                }
                let raw_tokens: Vec<&str> = s
                    .split_whitespace()
                    .map(|t| t.trim_matches(|c| c == '\'' || c == '"'))
                    .collect();
                if raw_tokens.is_empty() {
                    continue;
                }
                if let Some(reason) = check_destructive_tokens(&raw_tokens) {
                    return Some(reason);
                }
            }
        }
    }
    None
}

fn check_destructive_tokens(raw_tokens: &[&str]) -> Option<&'static str> {
    let tokens: Vec<String> = raw_tokens.iter().map(|t| t.to_ascii_lowercase()).collect();
    let cmd = Path::new(&tokens[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(tokens[0].as_str());
    let args = &tokens[1..];
    let raw_args = &raw_tokens[1..];

    if matches!(cmd, "sudo" | "su" | "doas") {
        return Some("提权命令禁止自动放行");
    }
    if matches!(cmd, "mkfs" | "shred" | "rimraf" | "fdisk" | "diskutil")
        || cmd.starts_with("mkfs.")
    {
        return Some("磁盘或破坏性清理命令禁止自动放行");
    }
    if cmd == "dd" && args.iter().any(|a| a.starts_with("of=")) {
        return Some("dd 写入设备/文件操作禁止自动放行");
    }
    if cmd == "rm" {
        let has_force_or_rec = args.iter().any(|a| {
            a == "--force"
                || a == "--recursive"
                || (a.starts_with('-')
                    && !a.starts_with("--")
                    && (a.contains('r') || a.contains('f')))
        });
        if has_force_or_rec {
            return Some("强制或递归删除命令禁止自动放行");
        }
    }
    if cmd == "find" && args.iter().any(|a| a == "-delete") {
        return Some("find -delete 批量删除命令禁止自动放行");
    }
    if cmd == "chmod"
        && args.iter().any(|a| a == "-r" || a == "--recursive")
        && args.iter().any(|a| a.contains("777"))
    {
        return Some("递归放开 777 权限禁止自动放行");
    }
    if cmd == "git" && !args.is_empty() {
        let sub = args[0].as_str();
        let rest = &args[1..];
        let raw_rest = &raw_args[1..];
        if sub == "reset" && rest.iter().any(|a| a == "--hard") {
            return Some("git reset --hard 会丢弃未提交改动");
        }
        if sub == "clean"
            && rest
                .iter()
                .any(|a| a == "--force" || (a.starts_with('-') && a.contains('f')))
        {
            return Some("git clean -f 会永久删除未追踪文件");
        }
        if sub == "push"
            && rest
                .iter()
                .any(|a| a == "--force" || a == "-f" || a == "--force-with-lease")
        {
            return Some("git push 强推会改写远端历史");
        }
        if sub == "branch" && raw_rest.iter().any(|a| *a == "-D") {
            return Some("git branch -D 会强制删除未合并分支");
        }
    }
    None
}

/// 过滤“本会话总是允许”的危险建议：拒绝高危命令以及包含通配符 `*` 的宽泛命令。
pub fn is_safe_for_session_grant(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.contains('*') {
        return false;
    }
    is_destructive_command(trimmed).is_none()
}

/// 解析可能尚未创建的末段路径：对最深已存在祖先执行 `canonicalize()` 并拼接剩余逻辑段，防符号链接逃逸。
pub fn resolve_canonical_target_path(
    workspace_root: &Path,
    raw_path: &str,
) -> Result<PathBuf, String> {
    let ws_canon = std::fs::canonicalize(workspace_root)
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let candidate = {
        let p = Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            ws_canon.join(p)
        }
    };
    let mut existing = candidate.as_path();
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        missing_tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut resolved = std::fs::canonicalize(existing)
        .map_err(|e| format!("无法规范化目标路径 {}: {e}", existing.display()))?;
    for seg in missing_tail.into_iter().rev() {
        if seg == ".." {
            resolved.pop();
        } else if seg != "." {
            resolved.push(seg);
        }
    }
    Ok(resolved)
}

pub fn is_path_within_workspace(workspace_root: &Path, raw_path: &str) -> bool {
    let Ok(ws_canon) = std::fs::canonicalize(workspace_root) else {
        return false;
    };
    let Ok(target) = resolve_canonical_target_path(&ws_canon, raw_path) else {
        return false;
    };
    target.starts_with(&ws_canon)
}

pub fn touches_dot_git(workspace_root: &Path, raw_path: &str) -> bool {
    let candidate = {
        let p = Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace_root.join(p)
        }
    };
    let check = |p: &Path| {
        p.components().any(|c| match c {
            Component::Normal(name) => name.eq_ignore_ascii_case(".git"),
            _ => false,
        })
    };
    if check(&candidate) {
        return true;
    }
    resolve_canonical_target_path(workspace_root, raw_path)
        .map(|resolved| check(&resolved))
        .unwrap_or(false)
}
```

并在 `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs:480-486` 将硬编码 `["Agent", "Task", "spawn_agent"]` 改为直接遍历 `zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS`：

```rust
if disallow_native_subagent {
    for tool in zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS {
        if !disallowed_tools.iter().any(|t| t.eq_ignore_ascii_case(tool)) {
            disallowed_tools.push((*tool).to_string());
        }
    }
}
```

- [ ] **Step 4: 运行测试验证全部通过**

Run: `cargo test -p zf-contracts command_safety::tests && cargo check -p zf-orchestrator`
Expected: PASS（`command_safety::tests` 全部 3 个用例通过，`zf-orchestrator` 0 errors）

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-contracts/src/command_safety.rs crates/zf-contracts/src/lib.rs crates/zf-orchestrator/src/execenv/exec_spec_builder.rs
git commit -m "feat(contracts): 新增确定性高危命令红线、符号链接校验并统一原生子代理工具清单"
```

---

### Task 2: SQLite 存储层升级（`subagent_runs`、`session_permission_grants`、`flows` 幂等增量迁移与 CAS 审批裁决）

**Files:**
- Create: `crates/zf-store/src/runtime_v3_store.rs`
- Modify: `crates/zf-store/src/lib.rs`
- Modify: `crates/zf-store/src/schema.rs`（追加 `subagent_runs` 与 `session_permission_grants` 建表 DDL）
- Modify: `crates/zf-store/src/store.rs`（`FlowRecord` 新增 `permission_mode`、`interaction_mode`、`reasoning_effort`，并在 `ensure_flow_columns` 补幂等 `ALTER TABLE`）
- Test: `crates/zf-store/src/runtime_v3_store.rs`（含模拟旧版本 SQLite 表结构升级测试、CAS 并发防双发测试与子代理 CRUD 测试）

**Interfaces:**
- Consumes: `Store` (`crates/zf-store/src/store.rs`)
- Produces:
  - `SubagentRunRecord`、`SessionPermissionGrantRecord`
  - `Store::update_flow_runtime_options(&self, flow_id: &str, permission_mode: Option<&str>, interaction_mode: Option<&str>, reasoning_effort: Option<&str>) -> Result<(), StoreError>`
  - `Store::upsert_subagent_run(&self, rec: &SubagentRunRecord) -> Result<(), StoreError>`
  - `Store::merge_provisional_subagent(&self, flow_id: &str, provisional_id: &str, canonical: &SubagentRunRecord) -> Result<(), StoreError>`
  - `Store::list_subagent_runs(&self, flow_id: &str) -> Result<Vec<SubagentRunRecord>, StoreError>`
  - `Store::finalize_orphaned_subagents(&self, flow_id: &str, turn_id: Option<&str>, status: &str, error: Option<&str>) -> Result<usize, StoreError>`
  - `Store::insert_session_permission_grant(&self, flow_id: &str, grant_key: &str, tool_name: &str, scope: &str) -> Result<(), StoreError>`
  - `Store::has_session_permission_grant(&self, flow_id: &str, grant_key: &str) -> Result<bool, StoreError>`
  - `Store::try_resolve_approval_cas(&self, approval_id: &str, status: &str, verdict_json: &str) -> Result<bool, StoreError>`

- [ ] **Step 1: 在 `crates/zf-store/src/runtime_v3_store.rs` 编写失败测试（旧库迁移 + CAS 防双发 + 子代理乱序合并 + 孤儿收口）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_flows_table_and_enforces_cas_approval() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (id TEXT PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE, default_runtime TEXT NOT NULL DEFAULT 'claude-code', max_concurrency INTEGER NOT NULL DEFAULT 3, created_at TEXT NOT NULL);
                 CREATE TABLE flows (flow_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, workflow_id TEXT NOT NULL, workflow_name TEXT NOT NULL, workflow_version TEXT NOT NULL, status TEXT NOT NULL, workflow_yaml TEXT NOT NULL, inputs_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
                 INSERT INTO workspaces VALUES ('ws1','w','/tmp/w','claude-code',3,'2027-01-01T00:00:00Z');
                 INSERT INTO flows VALUES ('f1','ws1','zeroflow:plain-chat','chat','1','running','','{}','2027-01-01T00:00:00Z','2027-01-01T00:00:00Z');",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        store
            .update_flow_runtime_options("f1", Some("acceptEdits"), Some("plan"), Some("high"))
            .unwrap();
        let flow = store.get_flow("f1").unwrap().unwrap();
        assert_eq!(flow.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(flow.interaction_mode, "plan");
        assert_eq!(flow.reasoning_effort.as_deref(), Some("high"));

        // 零污染会话授权记忆
        assert!(!store.has_session_permission_grant("f1", "tool:Edit").unwrap());
        store
            .insert_session_permission_grant("f1", "tool:Edit", "Edit", "session")
            .unwrap();
        assert!(store.has_session_permission_grant("f1", "tool:Edit").unwrap());

        // CAS 并发审批仅首次生效
        store.insert_pending_approval_for_test("ap1", "f1").unwrap();
        assert!(store.try_resolve_approval_cas("ap1", "approved", r#"{"decision":"allow_once"}"#).unwrap());
        assert!(!store.try_resolve_approval_cas("ap1", "rejected", r#"{"decision":"deny"}"#).unwrap());
    }

    #[test]
    fn merges_provisional_subagent_and_finalizes_orphans_without_touching_parked() {
        let store = Store::open_in_memory().unwrap();
        store.seed_flow_for_test("ws1", "f1");
        let prov = SubagentRunRecord::new_running("prov-1", "f1", "turn-1", "claude-code", "探索代码");
        store.upsert_subagent_run(&prov).unwrap();
        let canonical = SubagentRunRecord::new_running("sub-real-1", "f1", "turn-1", "claude-code", "探索代码");
        store.merge_provisional_subagent("f1", "prov-1", &canonical).unwrap();

        let mut parked = SubagentRunRecord::new_running("sub-parked", "f1", "turn-1", "agy", "常驻 Worker");
        parked.status = "parked".into();
        store.upsert_subagent_run(&parked).unwrap();

        let closed = store
            .finalize_orphaned_subagents("f1", Some("turn-1"), "stopped", Some("父轮次已中止"))
            .unwrap();
        assert_eq!(closed, 1);

        let runs = store.list_subagent_runs("f1").unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs.iter().find(|r| r.subagent_id == "sub-real-1").unwrap().status, "stopped");
        assert_eq!(runs.iter().find(|r| r.subagent_id == "sub-parked").unwrap().status, "parked");
    }
}
```

- [ ] **Step 2: 运行测试确认编译/断言失败**

Run: `cargo test -p zf-store runtime_v3_store::tests`
Expected: FAIL（方法与字段未定义）

- [ ] **Step 3: 补齐 DDL、幂等列迁移与 `runtime_v3_store.rs` 完整实现**

1. 在 `crates/zf-store/src/schema.rs` 的 `INIT_SQL` 末尾追加设计规格第 4.3 节中的 `subagent_runs`、`session_permission_grants` 建表与索引语句；在 `flows` 建表定义增加 `permission_mode TEXT`、`interaction_mode TEXT NOT NULL DEFAULT 'default'`、`reasoning_effort TEXT`。
2. 在 `crates/zf-store/src/store.rs` 的 `ensure_flow_columns(&conn)` 中追加幂等 `ALTER TABLE` 迁移，并在 `FlowRecord` 结构体与 `get_flow` / `list_flows` / `insert_flow` SQL 同步读写这 3 列（带 `#[serde(default)]`）：

```rust
for (col, ddl) in [
    ("permission_mode", "ALTER TABLE flows ADD COLUMN permission_mode TEXT"),
    ("interaction_mode", "ALTER TABLE flows ADD COLUMN interaction_mode TEXT NOT NULL DEFAULT 'default'"),
    ("reasoning_effort", "ALTER TABLE flows ADD COLUMN reasoning_effort TEXT"),
] {
    if !existing.contains(col) {
        conn.execute(ddl, [])?;
    }
}
```

3. 在 `crates/zf-store/src/runtime_v3_store.rs` 实现上述全部 `Store` 方法（其中 `merge_provisional_subagent` 在单事务内同时将 `transcript_items` 中 `channel = 'subagent:<provisional_id>'` 原子改名为 `channel = 'subagent:<canonical_id>'` 并删除旧临时行；`finalize_orphaned_subagents` 仅更新 `status IN ('running', 'waiting')`，绝不误伤 `parked` / 终态记录；`try_resolve_approval_cas` 使用 `UPDATE approvals SET status = ?2, verdict_json = ?3, resolved_at = ?4 WHERE approval_id = ?1 AND status = 'pending'` 并返回 `affected == 1`）。

- [ ] **Step 4: 运行 `zf-store` 全量测试确认通过**

Run: `cargo test -p zf-store`
Expected: PASS（含旧库升级、CAS 防双发、乱序合并与原有全部存储单测）

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-store/src/
git commit -m "feat(store): 新增原生子代理表、会话权限授权表、CAS审批与flows运行选项迁移"
```

---

### Task 3: 升级 `zeroflow:hook@2.0.0` 并根治 `zf-hook-builtin` 硬编码误封原生 Subagent Bug

**Files:**
- Modify: `contracts/zeroflow.wit`（将 `package zeroflow:hook@1.0.0` 升级至 `@2.0.0`，`HookContext` 增 `session-kind`、`allow-native-subagent`、`readonly-zeroflow`、`protect-secrets`、`allow-shell`、`forbidden-write-paths`）
- Modify: `plugins/zf-hook-builtin/src/lib.rs:1-126`
- Modify: `crates/zf-orchestrator/src/ipc_handler.rs:140-210`
- Test: `plugins/zf-hook-builtin/src/lib.rs`（新增双模式分治回归测试）

**Interfaces:**
- Consumes: `zf_contracts::zeroflow_hook::types::{HookContext, SessionKind}`、`zf_contracts::hook_rules::evaluate_pre_tool`
- Produces: `BuiltinHookImpl::before_tool` 严格依据 `HookContext` 评估，零硬编码 `true`

- [ ] **Step 1: 在 `plugins/zf-hook-builtin/src/lib.rs` 编写失败的双模式回归测试**

```rust
#[tokio::test]
async fn plain_chat_allows_native_subagent_while_workflow_respects_policy() {
    let opts_plain = pre_tool_options_from_context(&HookContext {
        flow_id: "f-plain".into(),
        node_id: "_orchestrator".into(),
        step_id: None,
        agent_id: "orchestrator".into(),
        runtime_id: "claude-code".into(),
        workspace_root: "/tmp/ws".into(),
        session_kind: SessionKind::PlainChat,
        allow_native_subagent: true,
        readonly_zeroflow: false,
        protect_secrets: false,
        allow_shell: true,
        forbidden_write_paths: Vec::new(),
    });
    assert_eq!(
        evaluate_pre_tool("Agent", r#"{"prompt":"search codebase"}"#, &opts_plain),
        PreToolVerdict::Allow
    );
    // 原生 Ask 依然收口拦截
    assert!(matches!(
        evaluate_pre_tool("AskUserQuestion", r#"{"questions":[]}"#, &opts_plain),
        PreToolVerdict::Deny(_)
    ));

    // Workflow 默认关闭原生 Subagent 且锁死 .zeroflow/
    let opts_wf_strict = pre_tool_options_from_context(&HookContext {
        flow_id: "f-wf".into(),
        node_id: "dev".into(),
        step_id: None,
        agent_id: "dev".into(),
        runtime_id: "claude-code".into(),
        workspace_root: "/tmp/ws".into(),
        session_kind: SessionKind::WorkflowNode,
        allow_native_subagent: false,
        readonly_zeroflow: true,
        protect_secrets: true,
        allow_shell: true,
        forbidden_write_paths: vec!["docs/frozen".into()],
    });
    assert!(matches!(
        evaluate_pre_tool("Agent", r#"{"prompt":"sub"}"#, &opts_wf_strict),
        PreToolVerdict::Deny(_)
    ));
    assert!(matches!(
        evaluate_pre_tool("Write", r#"{"path":".zeroflow/state.json","content":"x"}"#, &opts_wf_strict),
        PreToolVerdict::Deny(_)
    ));

    // Workflow 显式放开原生 Subagent 后放行 Agent，但 .zeroflow/ 与禁写目录物理锁依然有效
    let mut opts_wf_open = opts_wf_strict.clone();
    opts_wf_open.disallow_native_subagent = false;
    assert_eq!(
        evaluate_pre_tool("Agent", r#"{"prompt":"sub"}"#, &opts_wf_open),
        PreToolVerdict::Allow
    );
    assert!(matches!(
        evaluate_pre_tool("Write", r#"{"path":".zeroflow/state.json","content":"x"}"#, &opts_wf_open),
        PreToolVerdict::Deny(_)
    ));
}
```

- [ ] **Step 2: 更新 `contracts/zeroflow.wit` 中 `zeroflow:hook@2.0.0` 并运行测试确认红灯**

Run: `cargo test -p zf-hook-builtin plain_chat_allows_native_subagent`
Expected: FAIL（`pre_tool_options_from_context` 尚未实现）

- [ ] **Step 3: 实现 `pre_tool_options_from_context` 并在 `ipc_handler.rs` 注入真实双模式 `HookContext`**

1. 在 `plugins/zf-hook-builtin/src/lib.rs` 中添加纯函数 `pub(crate) fn pre_tool_options_from_context(hctx: &HookContext) -> PreToolRuleOptions`，将 `disallow_native_subagent: !hctx.allow_native_subagent`、`readonly_zeroflow: hctx.readonly_zeroflow`、`protect_secrets: hctx.protect_secrets`、`allow_shell: hctx.allow_shell`、`forbidden_write_paths: hctx.forbidden_write_paths.clone()` 完整映射，并在 `before_tool` 中调用之。
2. 在 `crates/zf-orchestrator/src/ipc_handler.rs` 的 `run_core_pre_tool_gates` 中查询当前 flow 是否为 `PLAIN_CHAT_WORKFLOW_ID` 及有效 `security_floor` / `ResolvedCapabilityProfile`，精确填充 `HookContext` 的全部字段（并同步更新 `plugins/zf-hook-builtin/zpf.toml` 中的契约版本声明至 `zeroflow:hook@2.0.0` 及 `crates/zf-host/src/zpf_host.rs` 中的 `hook_client` 接口引用）。

- [ ] **Step 4: 运行全量 Hook 与编排器检查确认绿灯**

Run: `cargo test -p zf-hook-builtin && cargo check -p zf-host -p zf-orchestrator`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add contracts/zeroflow.wit plugins/zf-hook-builtin/ crates/zf-host/src/zpf_host.rs crates/zf-orchestrator/src/ipc_handler.rs
git commit -m "fix(hook): 升级zeroflow:hook@2.0并根治zf-hook-builtin误封普通对话原生Subagent缺陷"
```

---

### Task 4: 升级 `zeroflow:runtime@3.0.0` 契约、注册期能力强校验与共享 Adapter 契约测试套

**Files:**
- Modify: `contracts/zeroflow.wit`（将 `package zeroflow:runtime@2.0.0` 一次性升级为 `@3.0.0`，完整采用设计规格第 2.1 节定义）
- Create: `crates/zf-host/src/runtime_v3_validation.rs`
- Modify: `crates/zf-host/src/lib.rs` & `crates/zf-host/src/zpf_host.rs`（注册/探测期调用能力强校验）
- Create: `crates/zf-runtime-kit/src/contract_test.rs`
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Test: `crates/zf-host/src/runtime_v3_validation.rs`、`crates/zf-runtime-kit/src/contract_test.rs`

**Interfaces:**
- Consumes: `zf_contracts::zeroflow_runtime::types::*`、`zf_contracts::zeroflow_runtime::adapter::*`
- Produces:
  - `zf_host::runtime_v3_validation::validate_runtime_info(info: &RuntimeInfo) -> Result<(), Vec<String>>`
  - `zf_host::runtime_v3_validation::select_narrowest_permission_mode(target_modes: &[PermissionModeDescriptor], source_rank: u8, source_is_plan: bool, preferred_id: Option<&str>) -> Option<String>`
  - `zf_runtime_kit::contract_test::run_adapter_contract_suite<A: Adapter>(adapter: &A, fixture: ContractFixture) -> anyhow::Result<()>`

- [ ] **Step 1: 写入 `contracts/zeroflow.wit` 的 `zeroflow:runtime@3.0.0` 定义，并在 `runtime_v3_validation.rs` 编写失败测试（虚标能力拦截 + 权限秩只窄不宽选择）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_permission_rank_and_duplicate_mode_ids() {
        let mut info = sample_runtime_info();
        info.permission_modes.push(PermissionModeDescriptor {
            id: "default".into(),
            label: "Dup".into(),
            description: None,
            rank: 5, // 非法秩（仅允许 1..=4）
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        });
        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("rank")));
        assert!(errs.iter().any(|e| e.contains("重复")));
    }

    #[test]
    fn narrows_permission_mode_without_ever_widening() {
        let target = vec![
            mode("read-only", 1, false),
            mode("workspace-write", 2, false),
            mode("full-access", 4, false),
        ];
        // rank 3 (Claude auto) 切到无 rank 3 的目标，只能向下收敛到 rank 2，绝不放大到 rank 4
        assert_eq!(
            select_narrowest_permission_mode(&target, 3, false, Some("auto")).as_deref(),
            Some("workspace-write")
        );
        // 源为 Plan 模式，若目标无 Plan 模式则 fail-closed 收敛到 rank 1
        assert_eq!(
            select_narrowest_permission_mode(&target, 1, true, Some("plan")).as_deref(),
            Some("read-only")
        );
    }
}
```

- [ ] **Step 2: 运行定向编译验证 `zf-contracts` 生成与测试红灯**

Run: `cargo test -p zf-contracts && cargo test -p zf-host runtime_v3_validation::tests`
Expected: `zf-contracts` PASS，`runtime_v3_validation::tests` FAIL（未实现校验函数）

- [ ] **Step 3: 实现 `runtime_v3_validation.rs` 与 `zf-runtime-kit/src/contract_test.rs`**

1. 实现 `validate_runtime_info`（校验：`permission_modes` 无重复 ID、`rank` 必须在 `1..=4`、`default_permission_mode` 若非空必须存在于 `permission_modes`、若 `supports_stop_subagent == true` 则 `supports_native_subagents` 必为 `true`、若 `supports_compact_instructions == true` 则 `supports_compact` 必为 `true`）。
2. 实现 `select_narrowest_permission_mode`（优先精确匹配 `preferred_id` 且 `rank <= source_rank`；若 `source_is_plan` 优先匹配目标 `is_plan == true` 否则收敛到 `rank == 1`；否则取目标中 `rank <= source_rank` 的最大秩项，回退到最小秩项）。
3. 在 `crates/zf-runtime-kit/src/contract_test.rs` 实现 5 项标准契约断言函数（`assert_warm_session_reuses_process`、`assert_permission_mode_and_option_update`、`assert_live_permission_roundtrip`、`assert_nested_subagent_lifecycle_and_provisional_merge`、`assert_two_stage_interrupt_and_clean_close`），供 Task 5–7 的全部 9 个插件测试直接调用。

- [ ] **Step 4: 运行契约与验证模块测试确认通过**

Run: `cargo test -p zf-contracts && cargo test -p zf-runtime-kit contract_test`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add contracts/zeroflow.wit crates/zf-host/src/runtime_v3_validation.rs crates/zf-host/src/lib.rs crates/zf-runtime-kit/src/contract_test.rs crates/zf-runtime-kit/src/lib.rs
git commit -m "feat(contracts): 升级zeroflow:runtime@3.0契约、能力强校验与共享Adapter契约测试套"
```

---

### Task 5: 升级共享 ACP v3 底座（`zf-runtime-kit/src/acp.rs`）并迁移 5 个 ACP 插件（`opencode`、`agy`、`qoder`、`dsh`、`grok-build`）

**Files:**
- Modify: `crates/zf-runtime-kit/src/acp.rs`（长驻热会话池化生命周期、原生 `modes`/`configOptions` 透传、双向挂起 `session/request_permission`、`session/update` 解析 `subagent_update` 与 `available_commands_update`、`health_check` 子进程活跃探测）
- Modify: `plugins/zf-runtime-opencode/src/{lib,materialize}.rs` & `zpf.toml`（迁至 v3、删除每次 `execute()` 重复 `--version`/`acp --help` 冷启探针、改为二进制指纹缓存）
- Modify: `plugins/zf-runtime-agy/src/lib.rs` & `zpf.toml`（迁至 v3、**删除默认裸传 `--dangerously-skip-permissions`**、仅在用户显式选中 r4 原生模式时传递并标 `requires_restart: true`）
- Modify: `plugins/zf-runtime-qoder/src/lib.rs` & `zpf.toml`（迁至 v3、**删除硬编码 `--yolo`**）
- Modify: `plugins/zf-runtime-dsh/src/lib.rs` & `zpf.toml`（迁至 v3）
- Modify: `plugins/zf-runtime-grok-build/src/lib.rs` & `zpf.toml`（迁至 v3、**删除硬编码 `--always-approve`**）
- Test: `crates/zf-runtime-kit/src/acp.rs` + 5 个插件集成契约测试（通过 Fake ACP stdio 脚本）

**Interfaces:**
- Consumes: `zeroflow:runtime@3.0.0`、`zf_runtime_kit::contract_test`
- Produces: 5 个 ACP 插件全部满足 `zeroflow:runtime@3.0.0` 契约并通过 5 项标准契约测试

- [ ] **Step 1: 为 ACP 热会话复用、双向实时审批（绝不外溢 `allow_always`）与 `subagent_update` 编写失败测试**

在 `crates/zf-runtime-kit/src/acp.rs` 测试模块新增测试：验证 Fake ACP 服务连续两轮 `start_turn` 复用同一 PID；收到 `session/request_permission` 发射 `AgentEvent::PermissionRequested`，收到 `respond_permission(AllowSession)` 后向 ACP 回发 `allow_once` 类别 optionId（绝不回发 `allow_always`）；收到 `subagent_update` 正确发射 `SubagentStarted`/`SubagentUpdated`/`SubagentFinished`。

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-runtime-kit acp::tests::acp_v3_`
Expected: FAIL

- [ ] **Step 3: 实现 ACP v3 长驻会话内核并迁移全部 5 个 ACP 插件**

1. 在 `crates/zf-runtime-kit/src/acp.rs` 实现 `AcpWarmSession`：
   - `start_turn` 向存活 ACP 进程发送 `session/prompt`，回合结束仅发 `AgentEvent::TurnCompleted` 保持进程存活；
   - `session/request_permission` 挂起 `oneshot::Receiver<PermissionReply>` 并发射 `AgentEvent::PermissionRequested`；收到 `respond_permission` 后严格按**零污染原则**映射回传（`AllowOnce`/`AllowSession` 优先选 `kind == "allow_once"`，禁止选会写脏全局配置的 `allow_always`；`Deny` 携带反馈；`Cancel`/中断统一回 `cancelled`）；
   - `session/new` / `session/load` 原样提取 `modes.availableModes` 与 `configOptions[category="mode"]` 映射为 `PermissionModeDescriptor[]`（仅在缺失原生列表时声明网关可真实强制的 `ask` / `accept-edits` / `full-access`）；
   - `handle_session_update` 同步解析 `subagent_update`（含 `parked` 态）与 `available_commands_update`（发射 `CommandsUpdated`）；
   - `interrupt_turn(force=false)` 发送 `session/cancel`；`interrupt_turn(force=true)` 直接 `kill_process_tree`。
2. 迁移 `opencode` / `agy` / `qoder` / `dsh` / `grok-build` 5 个插件实现 `open_session` 与 v3 `AgentSession`，彻底清除全部 `--yolo`/`--dangerously-skip-permissions`/`--always-approve` 默认硬编码及 `opencode` 热路径重复探针。

- [ ] **Step 4: 运行 `zf-runtime-kit` 及 5 个 ACP 插件全量测试验证通过**

Run: `cargo test -p zf-runtime-kit -p zf-runtime-opencode -p zf-runtime-agy -p zf-runtime-qoder -p zf-runtime-dsh -p zf-runtime-grok-build`
Expected: PASS（含 5 项标准契约断言全绿）

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-runtime-kit/src/acp.rs plugins/zf-runtime-{opencode,agy,qoder,dsh,grok-build}/
git commit -m "feat(runtime): 升级共享ACP热会话底座并迁移5个ACP插件至runtime@3.0"
```

---

### Task 6: 迁移 `zf-runtime-claude` 与 `zf-runtime-codebuddy` 至 v3（长驻流式输入、原生权限与双向审批、嵌套 Subagent 乱序纠偏）

**Files:**
- Modify: `plugins/zf-runtime-claude/src/lib.rs` & `zpf.toml`
- Modify: `plugins/zf-runtime-codebuddy/src/lib.rs` & `zpf.toml`
- Test: `plugins/zf-runtime-claude/src/lib.rs`、`plugins/zf-runtime-codebuddy/src/lib.rs`（调用 `contract_test` 套件）

**Interfaces:**
- Consumes: `zeroflow:runtime@3.0.0`、`zf_runtime_kit::contract_test`
- Produces: Claude Code（原生 5 档模式直出 + 阶梯热切 + 双向 `control_request` + `parent_tool_use_id` 嵌套与乱序帧纠偏）与 CodeBuddy（移除硬编码 `bypassPermissions` 盲放 + 双向审批 + PlainChat 放开 Plan）

- [ ] **Step 1: 为 Claude & CodeBuddy 编写失败的契约与专项单测**

新增测试覆盖：
1. Claude CLI 参数不再含 `--permission-prompts none`，原生透传 `default`/`acceptEdits`/`plan`/`auto`/`bypassPermissions`（uid=0 且无 `IS_SANDBOX=1` 时过滤 `bypassPermissions`）；
2. 连续 2 轮 `start_turn` 复用同一长驻 `stream-json` stdin 队列，第 1 轮结束后进程保持存活；
3. `control_request`（工具权限 / Plan 退出）挂起并回传 `PermissionResult`（`AllowSession` 强改 `destination: "session"`；`Deny(feedback)` 拼入拒绝消息）；
4. 乱序帧纠偏：带 `parent_tool_use_id` 的子工具帧先于 `task_started` 到达时先发临时 ID，后发 `replaces_provisional_id`；
5. CodeBuddy 不再盲放 `control_request`、不再默认硬传 `bypassPermissions`、PlainChat 下不再硬禁 `EnterPlanMode`/`ExitPlanMode`。

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-runtime-claude -p zf-runtime-codebuddy`
Expected: FAIL

- [ ] **Step 3: 实现 Claude & CodeBuddy 的 v3 长驻会话、原生权限直出、双向审批与 Subagent 归因**

1. `plugins/zf-runtime-claude`：
   - 保持 `child` 与 `stdin` 跨轮存活（收到 `result` 发 `TurnCompleted` 后回到等待下一轮，不退出循环、不关 stdin）；
   - `probe_with_config` 通过 `control_request initialize` 真实探测可用原生权限模式并保留原厂名称，同时禁用探测期用户 MCP/Hooks（遵守被动探测纪律）；
   - `update_options` 对权限模式执行阶梯热切（支持 `apply_flag_settings`），对模型/思考等级按 CLI 版本决定 `AppliedLive` 或 `RequiresRestart`；
   - `parse_claude_message_events` 完整提取 `parent_tool_use_id` 并维护 8 层防环父子表与 provisional 映射表，支持 `stop_subagent`。
2. `plugins/zf-runtime-codebuddy`：
   - 彻底删除 `bypassPermissions` 默认硬编码与 `control_request` 无条件回 `"behavior": "allow"` 的危险逻辑；
   - 复用相同双向 `control_request` 挂起审批通道，按选中原生模式传参，PlainChat 放开 Plan 工具。

- [ ] **Step 4: 运行测试验证全部通过**

Run: `cargo test -p zf-runtime-claude -p zf-runtime-codebuddy`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add plugins/zf-runtime-claude/ plugins/zf-runtime-codebuddy/
git commit -m "feat(runtime): 迁移Claude与CodeBuddy至runtime@3.0热会话、双向审批与嵌套Subagent"
```

---

### Task 7: 迁移 `zf-runtime-codex` 与 `zf-runtime-pi` 至 v3（Codex 共享复用池 + 细粒度 Full Access + 真实审批 + 子代理；Pi 物理锁守护 + 子代理）

**Files:**
- Create: `plugins/zf-runtime-codex/src/shared_server.rs`（`SharedAppServer` 按 `(binary_path, overlay_hash)` 共享复用与 `thread_id` 路由）
- Modify: `plugins/zf-runtime-codex/src/{lib,materialize}.rs` & `zpf.toml`
- Modify: `plugins/zf-runtime-pi/src/{lib,materialize}.rs` & `zpf.toml`
- Test: `plugins/zf-runtime-codex/src/lib.rs`、`plugins/zf-runtime-pi/src/lib.rs`（调用 `contract_test` 套件）

**Interfaces:**
- Consumes: `zeroflow:runtime@3.0.0`、`zf_contracts::command_safety`、`zf_runtime_kit::contract_test`
- Produces: Codex 共享复用热会话（细粒度 `full-access` 保 `mcp_elicitations: true`、正交 `Plan` 开关、真实 `requestApproval` 桥接、`collabAgentToolCall` 子代理、修复重复 `inject_req_id` 代码）与 Pi 热会话（`zf-hook-ext.mjs` 符号链接安全守护、`pi-subagents` 解析）

- [ ] **Step 1: 为 Codex & Pi 编写失败测试**

新增测试覆盖：
1. Codex `full-access` 模式生成细粒度 `approvalPolicy` 对象（`mcp_elicitations: true`，绝非 `"never"`），正交 `interaction_mode = Plan` 在 `turn/start` 下发 `collaborationMode.mode = "plan"`；
2. Codex 收到 `requestApproval`（command / fileChange / permissions）不再返回硬编码 `"decline"`，而是发射 `PermissionRequested` 并在收到 `respond_permission` 后回传真实 decision；
3. Codex 多会话复用同一 `SharedAppServer` 进程并按 `thread_id` 隔离事件，非主 `thread_id` / `collabAgentToolCall` 正确映射为嵌套 Subagent；
4. Pi 连续两轮复用同一 `pi --mode rpc` 进程，`update_options` 调 `set_thinking_level`/`set_model` 热生效，Pi 扩展对越界符号链接/`.git` 写操作拦截并能解析 `pi-subagents` 事件。

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-runtime-codex -p zf-runtime-pi`
Expected: FAIL

- [ ] **Step 3: 实现 Codex `SharedAppServer` + v3 迁移（顺手删除 `lib.rs:647-696` 重复代码）与 Pi v3 迁移**

1. `plugins/zf-runtime-codex/src/shared_server.rs`：按 `(binary_path, overlay_hash)` 维护 `Arc<SharedAppServer>` 与按 `thread_id` 的事件/审批路由表，租约归零且空闲超时后优雅关闭；修复原 `lib.rs:647-696` 误粘贴的 `inject_req_id` 分支。
2. `plugins/zf-runtime-codex/src/lib.rs`：实现 `read-only` / `workspace-write` / `auto-review` / `full-access` 原生模式与正交 `supports_orthogonal_plan = true`；真实桥接 `requestApproval`、`requestUserInput` 与 `collabAgentToolCall`。
3. `plugins/zf-runtime-pi/src/lib.rs` & `materialize.rs`：实现长驻 `pi --mode rpc` 热会话；保持 Pi 原生无权限模式或按需启用 ZeroFlow 托管守护（`hook-enforced`）；解析 `pi-subagents` 结构化事件发射标准 `Subagent*` 事件。

- [ ] **Step 4: 运行测试验证全部通过**

Run: `cargo test -p zf-runtime-codex -p zf-runtime-pi`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add plugins/zf-runtime-codex/ plugins/zf-runtime-pi/
git commit -m "feat(runtime): 迁移Codex共享池与Pi热会话至runtime@3.0并打通真实审批与子代理"
```

---

### Task 8: `WarmSessionPool` 热会话进程池与宿主 v3 绑定接线

**Files:**
- Create: `crates/zf-orchestrator/src/session_pool.rs`
- Modify: `crates/zf-host/src/zpf_host.rs`（绑定 `zeroflow:runtime@3.0.0` `AdapterClient`，探测返回前执行 `validate_runtime_info`）
- Modify: `crates/zf-orchestrator/src/lib.rs`
- Test: `crates/zf-orchestrator/src/session_pool.rs`（内置单测：复用命中、指纹变更平滑重建、`update_options` 返回 `RequiresRestart` 延迟重启、10m TTL / 6 LRU 淘汰 + `has_active_background_work == true` 防误杀、崩溃自摘除）

**Interfaces:**
- Consumes: `zf_contracts::zeroflow_runtime::adapter::AgentSessionClient`
- Produces:
  - `WarmSessionPool::acquire_or_open(&self, key: SessionPoolKey, fingerprint: String, opener: impl Future) -> Result<PooledSessionHandle>`
  - `WarmSessionPool::apply_options(&self, key: &SessionPoolKey, patch: OptionPatch) -> Result<OptionUpdateOutcome>`
  - `WarmSessionPool::reap_idle_once(&self, now: Instant) -> usize`
  - `WarmSessionPool::evict_dead(&self, key: &SessionPoolKey)`
  - `WarmSessionPool::close_flow_sessions(&self, flow_id: &str)`

- [ ] **Step 1: 在 `crates/zf-orchestrator/src/session_pool.rs` 编写失败测试（复用、防误杀、LRU 与延迟重启）**

```rust
#[tokio::test]
async fn warm_pool_reuses_same_fingerprint_and_protects_background_work_from_reaping() {
    let pool = WarmSessionPool::new(Duration::from_secs(600), 2);
    let key1 = SessionPoolKey::new("f1", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));

    let h1 = pool.acquire_or_open_mock(&key1, "fp-a", &opens, false).await;
    pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900)).await;
    // 同指纹第二次获取应零冷启复用
    let h2 = pool.acquire_or_open_mock(&key1, "fp-a", &opens, false).await;
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(h1.generation, h2.generation);

    // 活跃后台服务绝不被 Idle Reaper 误杀
    pool.set_mock_background_work(&key1, true).await;
    pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900)).await;
    assert_eq!(pool.reap_idle_once(Instant::now()).await, 0);

    // 后台服务结束后正常回收
    pool.set_mock_background_work(&key1, false).await;
    assert_eq!(pool.reap_idle_once(Instant::now()).await, 1);
}
```

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-orchestrator session_pool::tests`
Expected: FAIL

- [ ] **Step 3: 实现 `WarmSessionPool` 与 `zf-host` v3 契约接线**

实现 `WarmSessionPool`（默认 `idle_ttl = 600s`、`max_idle = 6`，含后台定时巡检 task、`health_check()` 防误杀检查、`pending_restart` 在本轮 `TurnCompleted` 后自动重建）；同步更新 `crates/zf-host/src/zpf_host.rs` 中全部 `zeroflow_runtime` 接口到 `@3.0.0` 并在 `probe` / `probe_with_config` 后执行 `validate_runtime_info`。

- [ ] **Step 4: 运行测试验证全部通过**

Run: `cargo test -p zf-host -p zf-orchestrator session_pool`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-host/src/zpf_host.rs crates/zf-orchestrator/src/session_pool.rs crates/zf-orchestrator/src/lib.rs
git commit -m "feat(orchestrator): 实现WarmSessionPool热会话进程池与宿主runtime@3.0接线"
```

---

### Task 9: 三路合一 `PermissionGateway`（原生回调 + Hook 阻塞挂起 + MCP + 四条安全铁律）

**Files:**
- Create: `crates/zf-orchestrator/src/permission_gateway.rs`
- Modify: `crates/zf-orchestrator/src/ipc_handler.rs:1200-1280`（将 `RequireApproval` 从降级 `deny` 改为直接挂起 `PermissionGateway` 等待人工裁决）
- Modify: `crates/zf-cli/src/hook.rs:300-340`（`HookPreTool` 移除客户端短超时硬截断，支持长时审批等待与断线感知）
- Modify: `crates/zf-orchestrator/src/lib.rs`
- Test: `crates/zf-orchestrator/src/permission_gateway.rs`

**Interfaces:**
- Consumes: `zf_contracts::command_safety`、`zf_store::Store`（`session_permission_grants`、`try_resolve_approval_cas`）、`ApprovalHub`
- Produces:
  - `PermissionGateway::evaluate_and_wait(&self, req: GatewayPermissionRequest) -> PermissionGatewayOutcome`
  - `PermissionGateway::resolve_human_verdict(&self, flow_id: &str, approval_id: &str, decision: PermissionReplyDecision, feedback: Option<String>) -> Result<ResolvedBatch>`
  - `PermissionGateway::withdraw_for_session(&self, flow_id: &str, session_generation: u64)`（进程崩溃时清理全部幽灵审批卡）

- [ ] **Step 1: 在 `permission_gateway.rs` 编写失败测试（四条铁律 + 并发批放行 + 崩溃撤回）**

```rust
#[tokio::test]
async fn enforces_four_security_invariants_and_sibling_batch_approve() {
    let gw = PermissionGateway::for_test();
    // 1. Workflow 物理锁高于 rank=4 全放行
    let out = gw.evaluate_sync_for_test(GatewayReq::workflow_write(".zeroflow/state.json", 4)).await;
    assert!(matches!(out, GatewayOutcome::Deny(_)));

    // 2. 高危命令在 rank=3 和 session_grant(:all) 下仍强制弹窗，且不允许生成 session 泛化授权
    gw.record_session_grant("f1", "tool:Bash", "Bash").unwrap();
    let out = gw.evaluate_sync_for_test(GatewayReq::plain_bash("f1", "rm -rf ./src", 3)).await;
    assert!(matches!(out, GatewayOutcome::NeedsHuman { allow_session_grant: false, .. }));

    // 3. 并发两个同类 Edit 审批卡：对第 1 张点 AllowSession，第 2 张兄弟卡自动批放行，且回传底层均降为 AllowOnce（零污染）
    let (rx1, id1) = gw.enqueue_pending("f1", "Edit", "src/a.rs").await;
    let (rx2, _id2) = gw.enqueue_pending("f1", "Edit", "src/b.rs").await;
    gw.resolve_human_verdict("f1", &id1, PermissionReplyDecision::AllowSession, None).await.unwrap();
    assert_eq!(rx1.await.unwrap().outbound_decision, PermissionReplyDecision::AllowOnce);
    assert_eq!(rx2.await.unwrap().outbound_decision, PermissionReplyDecision::AllowOnce);

    // 4. 拒绝带反馈准确回传给模型
    let (rx3, id3) = gw.enqueue_pending("f1", "Bash", "npm install foo").await;
    gw.resolve_human_verdict("f1", &id3, PermissionReplyDecision::Deny, Some("请改用 yarn".into())).await.unwrap();
    let reply = rx3.await.unwrap();
    assert_eq!(reply.outbound_decision, PermissionReplyDecision::Deny);
    assert_eq!(reply.feedback.as_deref(), Some("请改用 yarn"));
}
```

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-orchestrator permission_gateway::tests`
Expected: FAIL

- [ ] **Step 3: 实现 `PermissionGateway` 并打通 `ipc_handler.rs` 的 `RequireApproval` 真实挂起与 `zf-cli/src/hook.rs` 长等待**

1. 在 `crates/zf-orchestrator/src/permission_gateway.rs` 完整实现 5 步管线（物理锁优先 → `command_safety` 高危与越界检查 → `session_permission_grants` 查表 → 挂起 `ApprovalHub` + CAS 原子裁决 + 兄弟卡批放行 → 零污染回传 `AllowOnce`）。
2. 在 `crates/zf-orchestrator/src/ipc_handler.rs` 的 `IpcCommand::HookPreTool` 中，当核心闸门或扩展 `tool:before` Hook 返回 `RequireApproval { reason }` 时，调用 `permission_gateway.evaluate_and_wait(...)` 挂起等待：放行返回 `{"decision": "allow"}`，拒绝返回 `{"decision": "deny", "reason": feedback_or_reason}`。
3. 在 `crates/zf-cli/src/hook.rs` 中将 `HookPreTool` IPC 读超时调整为无上限长等待（受会话中断与 EOF 感知唤醒）。

- [ ] **Step 4: 运行定向测试确认通过**

Run: `cargo test -p zf-orchestrator permission_gateway && cargo check -p zf-cli`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-orchestrator/src/permission_gateway.rs crates/zf-orchestrator/src/ipc_handler.rs crates/zf-orchestrator/src/lib.rs crates/zf-cli/src/hook.rs
git commit -m "feat(orchestrator): 实现三路合一PermissionGateway与Hook阻塞实时审批网关"
```

---

### Task 10: 一等 `SubagentTracker` 与 `OrchestratorService` 全链路接通（热池 + 审批 + 子代理 + 双段式中断）

**Files:**
- Create: `crates/zf-orchestrator/src/subagent_tracker.rs`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`（接入 `WarmSessionPool`、`PermissionGateway`、`SubagentTracker`、双段式 `interrupt_orchestrator(force)`、Steer 前台 Subagent 转后台保护）
- Modify: `crates/zf-orchestrator/src/session_binding.rs`（跨运行时切换时通过 `select_narrowest_permission_mode` 对齐原生权限模式、持久化回写 `flows.permission_mode`）
- Modify: `crates/zf-orchestrator/src/lib.rs`
- Test: `crates/zf-orchestrator/src/subagent_tracker.rs`、`crates/zf-orchestrator/src/session_binding.rs`

**Interfaces:**
- Consumes: `WarmSessionPool`、`PermissionGateway`、`Store`（`subagent_runs`、`transcript_items`）
- Produces:
  - `SubagentTracker::handle_event(&self, flow_id: &str, event: &AgentEvent)`
  - `OrchestratorService::update_flow_runtime_options(...)`
  - `OrchestratorService::respond_runtime_permission(...)`
  - `OrchestratorService::stop_subagent(...)`
  - `OrchestratorService::interrupt_flow(&self, flow_id: &str, force: bool)`

- [ ] **Step 1: 编写 `SubagentTracker` 与跨运行时权限收敛的失败测试**

在 `crates/zf-orchestrator/src/subagent_tracker.rs` 测试模块验证：
- 收到 `SubagentStarted` → `ToolStarted(subagent_id=Some(id))` → `ThinkingDelta(subagent_id=Some(id))` → `SubagentFinished` 后，`subagent_runs` 聚合计数准确，且子流全部落盘到 `transcript_items(channel="subagent:<id>")`，**不污染主 `channel="orchestrator"`**；
- 收到 `replaces_provisional_id` 原地合并临时子代理记录与子流；
- 收到 `SessionEnded(Some("crash"))` 同步撤回该会话所有挂起审批卡并收口所有非 `parked` 子代理为 `failed`。

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-orchestrator subagent_tracker::tests`
Expected: FAIL

- [ ] **Step 3: 实现 `SubagentTracker` 并将 `orchestrator.rs` / `session_binding.rs` 完整迁移至 v3 长驻会话流**

1. 在 `subagent_tracker.rs` 实现子代理状态机投影、独立通道落盘、乱序合并与增量事件广播（`AgentStreamDelta` 新增 `subagent_id: Option<String>` 字段）。
2. 在 `orchestrator.rs` 中将 `chat_with_plain_runtime_with_strategy`、`chat_with_orchestrator_with_strategy`、`execute_node_with_options_streaming` 统一切换至 `WarmSessionPool::acquire_or_open` + `start_turn`；事件消费循环接入 `PermissionGateway`（收到 `PermissionRequested` 异步拉起审批并回写 `respond_permission`，收到 `PermissionWithdrawn` 撤回卡片）与 `SubagentTracker`；`interrupt_flow(force)` 支持 10s 优雅中断与强制强杀；`send_orchestrator_followup` 在 Steer 时保留前台活跃 Subagent 转入后台。
3. 在 `session_binding.rs` 中跨运行时切换时调用 `select_narrowest_permission_mode` 映射新 Runtime 的原生权限模式并落库。

- [ ] **Step 4: 运行全量编排器测试确认编译与断言全通过**

Run: `cargo test -p zf-orchestrator`
Expected: PASS

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-orchestrator/src/
git commit -m "feat(orchestrator): 接通热会话池、三路审批、一等Subagent追踪与双段式中断"
```

---

### Task 11: 全栈后端多面一致性（`zf-workbench` + 远端 SSH/WSL RPC + Tauri Commands + 端到端测试）

**Files:**
- Create: `crates/zf-workbench/src/service_runtime_v3.rs`
- Create: `crates/zf-workbench/src/protocol_runtime_v3.rs`
- Modify: `crates/zf-workbench/src/{lib,service,protocol,server}.rs`（注意 `protocol.rs` 已 2,483 行，仅在入口加 3 行委托 `protocol_runtime_v3::dispatch_runtime_v3_rpc`，严守 2,500 行棘轮！）
- Modify: `apps/desktop/src-tauri/src/commands.rs` & `lib.rs`（注册新 Tauri Commands）
- Modify: `crates/zf-remote/src/manager.rs`（如有事件白名单过滤则同步放行新事件类型）
- Test: `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs`（追加热会话权限切换、实时审批反馈与 Subagent 列表/子流查询端到端用例）

**Interfaces:**
- Consumes: `OrchestratorService` v3 方法、`Store` `list_subagent_runs` / `list_transcript(channel="subagent:<id>")`
- Produces（本机 Tauri IPC 与远端 `host_rpc` 完全同名同参）:
  - `update_flow_runtime_options`
  - `respond_runtime_permission`
  - `list_subagent_runs`
  - `get_subagent_transcript`
  - `stop_subagent`
  - `interrupt_orchestrator`（新增可选 `force: bool`）

- [ ] **Step 1: 在 `crates/zf-workbench/src/protocol_runtime_v3.rs` 编写失败的 RPC 路由与序列化单测**

测试 `dispatch_runtime_v3_rpc` 能正确识别并解析上述 5 个新方法 + `RuntimeInfoDto` 正确序列化 `permission_modes`、`default_permission_mode`、`options`。

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-workbench protocol_runtime_v3::tests`
Expected: FAIL

- [ ] **Step 3: 实现 `service_runtime_v3.rs`、`protocol_runtime_v3.rs`、Tauri Commands 注册与远端透传**

1. `service_runtime_v3.rs` 封装 `WorkbenchBackend` 的 5 个服务方法与 `SubagentRunDto` / `PermissionModeDto` / `OptionDescriptorDto` DTO 转换。
2. `protocol_runtime_v3.rs` 处理同名 JSON-RPC 分发，在 `protocol.rs` 的 `dispatch_rpc` 顶部加入 `if protocol_runtime_v3::is_runtime_v3_rpc(method) { return protocol_runtime_v3::dispatch_runtime_v3_rpc(backend, method, params).await; }`（保持 `protocol.rs` < 2,500 行）。
3. `apps/desktop/src-tauri/src/commands.rs` 与 `lib.rs` 注册全部对应 Tauri 命令，自动经 `host_id` 路由本机或远端 `host_rpc`。
4. 在 `desktop_backend_e2e` 追加集成测试覆盖权限选项持久化、审批回传与子代理查询。

- [ ] **Step 4: 运行全量后端编译、测试与静态护栏验证**

Run: `cargo check -p zf-workbench -p zeroflow-desktop && cargo test -p zf-workbench && cargo test -p zeroflow-desktop --test desktop_backend_e2e && node scripts/guardrails.mjs --changed`
Expected: PASS（0 errors，护栏 7/7 通过）

- [ ] **Step 5: 提交本任务**

```bash
git add crates/zf-workbench/src/ crates/zf-remote/src/ apps/desktop/src-tauri/
git commit -m "feat(workbench): 打通本地与远端多运行时v3权限、审批与Subagent全栈RPC"
```

---

### Task 12: 前端类型、API、双语字典、快捷键与 `flowSessionStore` 子代理分片隔离

**Files:**
- Modify: `apps/desktop/src/types.ts`（新增 `PermissionModeDescriptor`、`OptionDescriptor`、`SubagentRunRecord`、`RuntimePermissionRequestPayload`；扩展 `RuntimeView`、`FlowSummary`、`FlowDetail`）
- Modify: `apps/desktop/src/api.ts`（`api.forHost(hostId)` 暴露 `updateFlowRuntimeOptions`、`respondRuntimePermission`、`listSubagentRuns`、`getSubagentTranscript`、`stopSubagent`、`interruptOrchestrator(flowId, force)`）
- Modify: `apps/desktop/src/platform/shortcuts.ts`（注册 `cyclePermissionMode`: `Shift+Tab`）
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts` & `en.ts`（双语严格对齐，零感叹号/Emoji）
- Modify: `apps/desktop/src/components/chat/{chatTypes,liveTurnDelta,flowSessionStore}.ts`（新增独立 `nativeSubagentStreams` 分片与 `nativeSubagentRuns` 映射，确保子代理推流不触发父时间线重渲染）
- Test: `apps/desktop/tests/flowSessionStore.test.ts`（追加子代理流隔离、多机防串台、乱序合并与权限选项同步回归测试）

**Interfaces:**
- Consumes: Task 11 的全部 IPC / `host_rpc` 方法与事件
- Produces:
  - `useFlowSession(sessionKey)`（含 `permissionMode`、`interactionMode`、`pendingRestartNotice`、`nativeSubagentRuns`）
  - `useNativeSubagentStream(sessionKey, subagentId)`（独立订阅单子代理明细流，零外溢重绘）

- [ ] **Step 1: 在 `apps/desktop/tests/flowSessionStore.test.ts` 编写失败测试**

```ts
test("native subagent stream isolates updates from parent flow listeners and across hosts", () => {
  const parentKey = makeFlowSessionKey("local", "flow-sub-1");
  const remoteKey = makeFlowSessionKey("ssh-prod", "flow-sub-1");
  let parentNotifies = 0;
  let subNotifies = 0;
  const unsubParent = subscribeFlowSession(parentKey, () => {
    parentNotifies += 1;
  });
  const unsubSub = subscribeNativeSubagentStream(parentKey, "sub-1", () => {
    subNotifies += 1;
  });

  ingestAgentDeltaBatch(
    [
      {
        flow_id: "flow-sub-1",
        node_key: "_orchestrator",
        role: "thinking",
        runtime_id: "claude-code",
        subagent_id: "sub-1",
        content: "正在检查模块边界",
      },
    ],
    "local"
  );
  // 仅命中 sub-1 分片订阅，父时间线不被高频 delta 拖累重绘
  expect(subNotifies).toBe(1);
  expect(parentNotifies).toBe(0);
  expect(getNativeSubagentStream(remoteKey, "sub-1")).toBeNull();

  unsubParent();
  unsubSub();
});
```

- [ ] **Step 2: 运行定向 Bun 测试确认红灯失败**

Run: `cd apps/desktop && bun test tests/flowSessionStore.test.ts`
Expected: FAIL（`subscribeNativeSubagentStream` / `getNativeSubagentStream` 未导出）

- [ ] **Step 3: 实现前端类型、API、快捷键、双语字典与 `flowSessionStore` 分片隔离**

1. 在 `flowSessionStore.ts` 中新增独立 `nativeSubagentStreams: Map<string, LiveStreamingTurn>` 与 `nativeSubagentListeners: Map<string, Set<() => void>>`（键 `${hostId}::${flowId}::${subagentId}`），当 `ingestAgentDeltaBatch` 收到携带 `subagent_id` 的高频 `thinking`/`assistant`/`tool_call`/`tool_result` 事件时仅更新并通知该子代理分片；仅当 `subagent_lifecycle` 改变汇总状态（标题/状态/计数）时才通知父会话。
2. 补齐 `types.ts`、`api.ts`、`shortcuts.ts`、`zh-Hans.ts` & `en.ts`。

- [ ] **Step 4: 运行前端单测、类型检查与护栏验证通过**

Run: `cd apps/desktop && bun test tests/flowSessionStore.test.ts && npx tsc --noEmit && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: PASS（0 errors，i18n 键对齐与去 AI 味护栏全通过）

- [ ] **Step 5: 提交本任务**

```bash
git add apps/desktop/src/ apps/desktop/tests/flowSessionStore.test.ts
git commit -m "feat(desktop): 对齐v3多运行时前端契约、双语字典与子代理流分片存储"
```

---

### Task 13: 沉静克制的 Composer 原生权限模式选择器与升级版 `InlineApprovalDock`

**Files:**
- Create: `apps/desktop/src/components/chat/PermissionModePicker.tsx`
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`（集成 `PermissionModePicker`、正交 `Plan` 开关、`Shift+Tab` 快捷键监听、双段式 Force Stop 按钮与静默“本轮结束后生效”行）
- Modify: `apps/desktop/src/components/chat/InlineApprovalDock.tsx`（统一承接原生实时审批、高危命令警示与禁“本会话允许”、子代理来源跳转、以及接入 `useImeCompositionGuard` 的拒绝带纠偏反馈输入框）
- Modify: `apps/desktop/src/styles/`（按设计令牌补充最小必要样式，绝无硬编码 `#hex` / `transition: all` / `<11px`）

**Interfaces:**
- Consumes: `RuntimeView.permission_modes`、`capabilities.supports_orthogonal_plan`、`api.forHost(hostId).updateFlowRuntimeOptions` / `respondRuntimePermission`、`SHORTCUTS.cyclePermissionMode`、`useImeCompositionGuard`
- Produces: `PermissionModePicker` 组件、升级版 `InlineApprovalDock`（支持 `onInspectSubagent(subagentId)` 回调）

- [ ] **Step 1: 创建 `PermissionModePicker.tsx`（100% 原厂权限名直出 + Portal/`modalStack` + 零冗余文案）**

核心渲染约束：
- 当 `permissionModes.length === 0` 时完全不渲染该控件（如 Pi 原生无权限模式）；
- 触发器直接显示当前选中项的原生 `mode.label`；下拉浮层走 Portal 并注册 `modalStack`（支持 `Esc` 关闭、外部点击关闭）；
- 仅当 `mode.enforcement === "hook-enforced" || mode.enforcement === "acp-callback"` 时在选项右侧以极淡次要色标注 `ZeroFlow`；
- 仅当 `supportsOrthogonalPlan === true` 且 `permissionModes.every((m) => !m.is_plan)` 时在旁渲染克制的 `Plan` 切换按钮。

- [ ] **Step 2: 接入 `ChatComposer.tsx`（含 `Shift+Tab` 轮切与双段式停止）并升级 `InlineApprovalDock.tsx`**

1. `ChatComposer.tsx`：监听 `Shift+Tab`（排除 IME 组合期）在当前 Runtime `permissionModes` 间循环切换并调用 `updateFlowRuntimeOptions`；若返回 `requires_restart` 且当前 `busy`，在输入栏上方显示单行安静状态“本轮结束后生效”；停止按钮在首次点击优雅中断 10s 后若仍未结束，就地切换为“强制终止”触发 `interruptOrchestrator(flowId, true)`。
2. `InlineApprovalDock.tsx`：
   - 检测 `payload.is_destructive === true` 时使用语义警示色并隐藏“本会话允许”按钮；
   - 检测 `payload.subagent_id` 时在卡片顶行显示子代理标题 + “查看”按钮触发 `onInspectSubagent`；
   - 底部提供单行可选反馈输入框（接 `useImeCompositionGuard`），输入非空时“拒绝”按钮文字平滑切换为“发送反馈”，回车或点击直接以 `deny + feedback` 提交。

- [ ] **Step 3: 运行前端类型检查、构建与静态护栏校验**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: PASS（0 errors，CSS/i18n/禁 `<select>` 护栏全通过）

- [ ] **Step 4: 提交本任务**

```bash
git add apps/desktop/src/
git commit -m "feat(desktop): 新增原生权限选择器、正交Plan开关与带纠偏反馈的实时审批底座"
```

---

### Task 14: 内联 Subagent 折叠组、窗格详情抽屉（`SubagentDetailDrawer`）、高仿真预览与全仓终验

**Files:**
- Create: `apps/desktop/src/components/chat/SubagentRunGroup.tsx`（含独立叶子计时器 `SubagentElapsed`、单行/并发折叠汇总与单点停止）
- Create: `apps/desktop/src/components/chat/SubagentDetailDrawer.tsx`（Portal + `modalStack` 窗格内抽屉、同轮并发切换栏、按需加载 + 实时子流渲染、底部直连子代理待审批卡）
- Modify: `apps/desktop/src/components/chat/MessagesTimeline.tsx`、`apps/desktop/src/views/PlainChatView.tsx`、`apps/desktop/src/views/FlowDetailView.tsx`
- Modify: `apps/desktop/src/preview/mockBackend.ts`（完整高仿真数据：Claude/Codex/ACP 差异化原生权限列表、实时审批/高危拦截/拒绝反馈、3 个并发原生 Subagent 嵌套流 + 详情抽屉）
- Test: 全仓验证门禁 + 浏览器亮暗 × 中英四象限实景核查

**Interfaces:**
- Consumes: `useNativeSubagentStream`、`api.forHost(hostId).getSubagentTranscript` / `stopSubagent`、`InlineApprovalDock`
- Produces: 完整的 PlainChat 与 Workflow 节点内联 Subagent 交互体验与浏览器高仿真预览闭环

- [ ] **Step 1: 创建 `SubagentRunGroup.tsx` 与 `SubagentDetailDrawer.tsx`**

- `SubagentRunGroup.tsx`：单子代理渲染安静单行（状态圆点 + 标题 + 模型/耗时 `.zf-tabular` + 当前步骤）；同轮并发 ≥2 个默认折叠为单行汇总（如 `3 个子代理 · 2 运行中 · 42s`），展开显示每个子代理行、单点停止按钮与点击打开抽屉；`SubagentElapsed` 为独立叶子组件避免父列表重绘。
- `SubagentDetailDrawer.tsx`：经 Portal + `modalStack` 渲染在当前聊天窗格内（底层主对话保持挂载不卸载）；顶部提供同轮并发子代理切换条；打开时立即展示 `useNativeSubagentStream` 内存实时流并异步合并 `getSubagentTranscript` 落盘记录；底部直连该子代理的待审批卡片（如存在）。

- [ ] **Step 2: 接入 `MessagesTimeline.tsx`、`PlainChatView.tsx`、`FlowDetailView.tsx` 与高仿真 `mockBackend.ts`**

在 `PlainChatView` 与 `FlowDetailView` 挂载 `SubagentDetailDrawer` 状态，将 `InlineApprovalDock` 的 `onInspectSubagent` 与时间线点击统一指向该抽屉；在 `mockBackend.ts` 构造覆盖全部新增交互路径的高仿真演示数据。

- [ ] **Step 3: 执行全仓权威验证门禁（Rust + 前端 + 护栏 + 预览）**

依次运行并确认 100% 绿灯：
1. `node scripts/guardrails.mjs`（全仓静态护栏 0 违规）
2. `cargo check -p zf-workbench -p zeroflow-desktop`
3. `cargo test -p zf-contracts -p zf-runtime-kit -p zf-store -p zf-host -p zf-orchestrator -p zf-workbench`
4. `cargo test -p zf-runtime-claude -p zf-runtime-codebuddy -p zf-runtime-codex -p zf-runtime-pi -p zf-runtime-opencode -p zf-runtime-agy -p zf-runtime-qoder -p zf-runtime-dsh -p zf-runtime-grok-build`
5. `cargo test -p zeroflow-desktop --test desktop_backend_e2e`
6. `cd apps/desktop && npx tsc --noEmit && bun test && npm run build`
7. 启动 `cd apps/desktop && npm run dev` 按 `.agents/skills/verify-desktop-ui/SKILL.md` 完成亮暗 × 中英四象限浏览器实景核查（核查原生权限列表切换、`Shift+Tab`、高危命令禁用“本会话允许”、拒绝带反馈、并发 Subagent 折叠与详情抽屉无裁切无报错）。

- [ ] **Step 4: 提交本任务**

```bash
git add apps/desktop/src/
git commit -m "feat(desktop): 完成内联Subagent折叠组、详情抽屉与高仿真多运行时v3预览闭环"
```
