# ZeroFlow 运行时能力契约、四大插件与上下文管道重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将 ZeroFlow 运行时契约干净升级至 `zeroflow:runtime@2.0.0`，抽取零业务逻辑共享底座 `crates/zf-runtime-kit`，拆分重构上下文装配管道实现全渐进披露（零内联）与 `SessionStart` 去重，并重构 Claude / Codex / OpenCode / Cursor 四大插件、`zf hook` 四运行时方言与桌面端运行时设置页。

**Architecture:** 维持 ZeroFlow「1 个运行时 = 1 个 ZPF 插件」模型。编排器侧将 1087 行单体 `execenv.rs` 拆分为 `skill_bundle.rs`、`context_assembler.rs`、`exec_spec_builder.rs`，输出平台无关的结构化 `ExecRequest` 与 `<stage_dir>/context-manifest.json`；插件侧共享 `crates/zf-runtime-kit`（`overlay`、`acp`、`materialize`、`proc`），把 `ExecRequest` 翻译为各运行时原生协议与隔离 Overlay 配置，严守“零污染用户全局目录”红线。

**Tech Stack:** Rust Workspace (Edition 2021, Tokio, Serde, TOML, Ring SHA-256, SQLite/rusqlite)、ZeroPluginFW (`zpf-bindgen` / `zpf-sdk` / `zpf-kernel`)、Tauri v2、React 19 + TypeScript + Vite。

## Global Constraints

- 严格聚焦**子项目 1**：禁止修改子项目 2 清单中的 `superpowers` 硬编码、插件只读判定或非运行时相关 UI 占位符。
- 严格零污染红线：任何测试、插件或运行期流程均**严禁修改或污染用户真实配置目录**（`~/.claude`、`~/.codex`、`~/.config/opencode`、`~/.cursor`）；Overlay 准备失败必须 Hard Fail，绝不退化为直接写用户主目录。
- `crates/zf-runtime-kit` 依赖红线：仅允许依赖 `zf-contracts` 与根 `Cargo.toml` 已有通用基础 crate（`tokio`、`serde`、`serde_json`、`toml`、`ring`、`hex`、`thiserror`、`uuid`、`anyhow`；SHA-256 直接用 `ring::digest::SHA256` + `hex::encode`，不新增重复哈希 crate）；**严禁反向依赖** `zf-engine`、`zf-orchestrator`、`zf-store`、`zf-workbench` 或 `zf-host`。
- 全渐进披露铁律：所有技能（无论必遵主技能还是可选辅助技能）均**不得内联** `SKILL.md` 正文到 `system_prompt`；`<zeroflow_skills>` 字节上限 ≤ `8192` 字节，L4 动态上下文预算 ≤ `1500` 字节。
- `SessionStart` 去重铁律：`ExecSpecBuilder` 固定下发 `matcher = Some("compact|resume|clear")`；`zf hook session-start` 收到 `source == "startup"` 时四大运行时一律返回 `{}`。
- Codex Trust Hash 精确规则：对齐 `codex-rs/hooks/src/engine/discovery.rs` 与 `codex-rs/config/src/fingerprint.rs`——构造归一化 JSON `{ "event_name": "<snake_case>", "hooks": [{ "async": false, "command": "...", "timeout": <u64>, "type": "command" }], "matcher": ... }`（仅当 `matcher` 为 `Some` 且非空时包含），递归按 key 字典序排序并紧凑序列化后取 SHA-256，格式化为 `sha256:<64位小写hex>`；key 为 `<canonical_hooks_json_path>:<event_label>:<group_index>:<handler_index>`（无 `file:` 前缀）。
- 仓库语言与 UI 规范：所有文档、代码注释、UI 文案使用中文；桌面端改动必须严格遵循 `AGENTS.md`（使用 `components/ui/` 与三层 Design Tokens，零硬编码色值，无 Emoji，字号 ≥ `11px`，禁止 `transition: all`，纯图标按钮提供 `title` 与 `aria-label`，严禁提前 `return` 后调用 React Hook）；严禁主动执行 `git push`。

---

## 文件变更总览

### 新增文件
- `crates/zf-runtime-kit/Cargo.toml` — 共享底座 crate 清单
- `crates/zf-runtime-kit/src/lib.rs` — 公共模块导出
- `crates/zf-runtime-kit/src/proc.rs` — 二进制探测、SemVer 版本比较与跨平台进程树回收
- `crates/zf-runtime-kit/src/overlay.rs` — 受管配置目录 Overlay、原子 `0600` 写入与不跟随符号链接的 RAII `Drop`
- `crates/zf-runtime-kit/src/materialize.rs` — 跨平台安全命令拼接、四大方言纯函数翻译器、Codex Trust Hash 与 OpenCode JS Hook 插件生成
- `crates/zf-runtime-kit/src/acp.rs` — 通用 ACP JSON-RPC 2.0 引擎（stdio 帧、`around_session_open`、`session/request_permission` 桥接 `zf hook pre-tool`、热续话）
- `crates/zf-orchestrator/src/execenv/mod.rs` — `execenv` 公共类型与统一入口
- `crates/zf-orchestrator/src/execenv/skill_bundle.rs` — 双形态 Skill 挂载包（`flat/` + `plugin/`）
- `crates/zf-orchestrator/src/execenv/context_assembler.rs` — 4 层纯函数系统提示词装配器
- `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs` — 结构化 `ExecRequest` 装配与 `context-manifest.json` 输出

### 修改 / 删除文件
- `Cargo.toml` — 注册 `crates/zf-runtime-kit` 到 workspace
- `contracts/zeroflow.wit` — `zeroflow:runtime@1.0.0` 升级至 `@2.0.0`
- `crates/zf-store/src/schema.rs`、`crates/zf-store/src/store.rs` — `runtime_configs` 新增 `disable_native_stop_hook` 列与自动迁移
- `crates/zf-host/src/zpf_host.rs` — `zeroflow.runtime` 契约与插件引用升至 `2.0.0`
- `crates/zf-orchestrator/src/execenv.rs` — 删除单体文件，替换为 `execenv/` 目录模块
- `crates/zf-orchestrator/src/orchestrator.rs` — 传入运行时能力与 `disable_native_stop_hook`，消费 `AgentEvent::CapabilityDegraded`
- `crates/zf-orchestrator/tests/stub_runtime.rs` — 升级测试桩至 `zeroflow:runtime@2.0.0`
- `crates/zf-workbench/src/service.rs`、`crates/zf-workbench/src/copilot.rs` — 同步 `RuntimeCapabilityDto` / `RuntimeConfigInput` / `RuntimeViewDto` 与新版 `ExecRequest`
- `crates/zf-cli/src/hook.rs` — 按 `ZF_RUNTIME` 适配四大运行时 stdin/stdout 方言与 `startup` 零输出
- `plugins/zf-runtime-{claude,codex,opencode,cursor}/{Cargo.toml,zpf.toml,src/lib.rs}` — 升级 `@2.0.0` 并接入 `zf-runtime-kit` 重构
- `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs` — 对齐新版 `PreparedExecEnv` 与 `RuntimeConfigInput`
- `apps/desktop/src/types.ts`、`apps/desktop/src/preview/mockBackend.ts`、`apps/desktop/src/views/RuntimesView.tsx` — 展示精细运行时能力与「禁用原生 Stop 拦截」开关

---

### Task 1: 初始化 `crates/zf-runtime-kit` 脚手架与 `proc.rs`

**Files:**
- Modify: `Cargo.toml:1-78`
- Create: `crates/zf-runtime-kit/Cargo.toml`
- Create: `crates/zf-runtime-kit/src/lib.rs`
- Create: `crates/zf-runtime-kit/src/proc.rs`

**Interfaces:**
- Consumes: 根 workspace 依赖（`tokio`、`serde`、`serde_json`、`toml`、`ring`、`hex`、`thiserror`、`uuid`、`anyhow`、`zf-contracts`）
- Produces:
  - `zf_runtime_kit::proc::SemVer { major: u64, minor: u64, patch: u64 }`（实现 `Ord`/`PartialOrd`、`SemVer::parse(&str) -> Option<Self>`、`SemVer::at_least(&self, u64, u64, u64) -> bool`）
  - `zf_runtime_kit::proc::find_binary(explicit: Option<&str>, candidates: &[&str], env: &[(String, String)]) -> Option<PathBuf>`
  - `pub async fn zf_runtime_kit::proc::read_cli_version(bin: &Path, args: &[&str], timeout: Duration) -> Option<SemVer>`
  - `zf_runtime_kit::proc::configure_isolated_command(cmd: &mut tokio::process::Command)`
  - `pub async fn zf_runtime_kit::proc::kill_process_tree(child: &mut tokio::process::Child)`

- [ ] **Step 1: 在根 `Cargo.toml` 注册 `zf-runtime-kit` 并创建 crate 清单与初始骨架**

在 `Cargo.toml` 的 `members` 中 `crates/zf-contracts` 之后追加 `"crates/zf-runtime-kit"`，并在 `[workspace.dependencies]` 的内部 crate 区块追加：

```toml
zf-runtime-kit = { path = "crates/zf-runtime-kit" }
```

创建 `crates/zf-runtime-kit/Cargo.toml`：

```toml
[package]
name = "zf-runtime-kit"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
anyhow.workspace = true
hex.workspace = true
ring.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
tokio.workspace = true
toml.workspace = true
uuid.workspace = true
zf-contracts.workspace = true

[dev-dependencies]
tempfile.workspace = true
```

创建 `crates/zf-runtime-kit/src/lib.rs`：

```rust
//! ZeroFlow 运行时插件零业务逻辑共享基础设施底座。
//! 严禁依赖 zf-engine / zf-orchestrator / zf-store / zf-workbench / zf-host。

pub mod proc;
```

- [ ] **Step 2: 编写 `crates/zf-runtime-kit/src/proc.rs` 的失败单元测试与函数签名桩**

创建 `crates/zf-runtime-kit/src/proc.rs`（先放入桩实现使测试按 TDD 红灯失败）：

```rust
//! 二进制探测、SemVer 版本门限与跨平台进程树隔离回收工具。

use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(_raw: &str) -> Option<Self> {
        None
    }

    pub fn at_least(&self, major: u64, minor: u64, patch: u64) -> bool {
        *self >= Self { major, minor, patch }
    }
}

pub fn find_binary(
    _explicit: Option<&str>,
    _candidates: &[&str],
    _env: &[(String, String)],
) -> Option<PathBuf> {
    None
}

pub async fn read_cli_version(
    _bin: &Path,
    _args: &[&str],
    _timeout: Duration,
) -> Option<SemVer> {
    None
}

pub fn configure_isolated_command(_cmd: &mut tokio::process::Command) {}

pub async fn kill_process_tree(_child: &mut tokio::process::Child) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_from_noisy_cli_banner() {
        assert_eq!(
            SemVer::parse("opencode version v2.0.14-beta.1 (commit abc123)"),
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 14,
            })
        );
        assert_eq!(
            SemVer::parse("1.12.0"),
            Some(SemVer {
                major: 1,
                minor: 12,
                patch: 0,
            })
        );
        assert!(SemVer::parse("2.0.14").unwrap().at_least(2, 0, 14));
        assert!(!SemVer::parse("2.0.13").unwrap().at_least(2, 0, 14));
        assert_eq!(SemVer::parse("no version here"), None);
    }

    #[test]
    fn find_binary_prefers_explicit_then_env_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_name = if cfg!(windows) { "fake-cli.cmd" } else { "fake-cli" };
        let fake = tmp.path().join(bin_name);
        std::fs::write(&fake, "#!/bin/sh\necho 1.2.3\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 显式路径优先
        let got = find_binary(Some(&fake.display().to_string()), &["other"], &[]);
        assert_eq!(got.as_deref(), Some(fake.as_path()));

        // 通过自定义 PATH 环境变量命中
        let env = vec![("PATH".to_string(), tmp.path().display().to_string())];
        let got_env = find_binary(None, &[bin_name], &env);
        assert_eq!(got_env.as_deref(), Some(fake.as_path()));
    }

    #[tokio::test]
    async fn read_cli_version_and_kill_tree_work() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ver_script = tmp.path().join("mock-ver");
            std::fs::write(&ver_script, "#!/bin/sh\necho 'codex-cli 0.98.3'\n").unwrap();
            std::fs::set_permissions(&ver_script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let v = read_cli_version(&ver_script, &["--version"], Duration::from_secs(3)).await;
            assert_eq!(
                v,
                Some(SemVer {
                    major: 0,
                    minor: 98,
                    patch: 3
                })
            );

            // 验证隔离进程组可被彻底回收
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", "sleep 30 & wait"]);
            configure_isolated_command(&mut cmd);
            let mut child = cmd.spawn().unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
            kill_process_tree(&mut child).await;
            let status = child.try_wait().unwrap();
            assert!(status.is_some(), "进程树被回收后应已退出");
        }
    }
}
```

- [ ] **Step 3: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-kit proc::tests`
Expected: FAIL（`parses_semver_from_noisy_cli_banner`、`find_binary_prefers_explicit_then_env_path` 断言失败）

- [ ] **Step 4: 实现完整的 `crates/zf-runtime-kit/src/proc.rs`**

将 `crates/zf-runtime-kit/src/proc.rs` 中的桩实现替换为完整实现：

```rust
//! 二进制探测、SemVer 版本门限与跨平台进程树隔离回收工具。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// 从 CLI 版本输出文本中提取首个 `major.minor.patch` 语义版本号。
    pub fn parse(raw: &str) -> Option<Self> {
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let token = &raw[start..i];
                let mut parts = token.split('.');
                if let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next()) {
                    if let (Ok(major), Ok(minor), Ok(patch)) =
                        (a.parse::<u64>(), b.parse::<u64>(), c.parse::<u64>())
                    {
                        return Some(Self {
                            major,
                            minor,
                            patch,
                        });
                    }
                }
            } else {
                i += 1;
            }
        }
        None
    }

    pub fn at_least(&self, major: u64, minor: u64, patch: u64) -> bool {
        *self
            >= Self {
                major,
                minor,
                patch,
            }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 探测本机可执行文件：显式路径 > 自定义 `env` PATH > 进程 PATH > 常见用户安装目录。
pub fn find_binary(
    explicit: Option<&str>,
    candidates: &[&str],
    env: &[(String, String)],
) -> Option<PathBuf> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_executable_file(&p) {
            return Some(p);
        }
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some((_, custom_path)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
        search_dirs.extend(std::env::split_paths(custom_path));
    }
    if let Some(sys_path) = std::env::var_os("PATH") {
        search_dirs.extend(std::env::split_paths(&sys_path));
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        search_dirs.push(home.join(".local/bin"));
        search_dirs.push(home.join(".bun/bin"));
        search_dirs.push(home.join(".npm-global/bin"));
        search_dirs.push(home.join(".opencode/bin"));
        #[cfg(windows)]
        search_dirs.push(home.join("AppData/Roaming/npm"));
    }
    #[cfg(unix)]
    {
        search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        search_dirs.push(PathBuf::from("/usr/local/bin"));
    }

    for dir in search_dirs {
        for name in candidates {
            let direct = dir.join(name);
            if is_executable_file(&direct) {
                return Some(direct);
            }
            #[cfg(windows)]
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{name}.{ext}"));
                if is_executable_file(&with_ext) {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

/// 带超时读取 CLI 版本输出并解析 `SemVer`。
pub async fn read_cli_version(bin: &Path, args: &[&str], timeout: Duration) -> Option<SemVer> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .ok()?
        .ok()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    SemVer::parse(&combined)
}

/// 将子进程配置为独立进程组（POSIX `setsid`）并抑制 Windows 控制台弹窗，确保可整树回收。
pub fn configure_isolated_command(cmd: &mut tokio::process::Command) {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            // 新建会话与进程组，使子进程成为进程组长（pgid == pid）
            let rc = libc_setsid();
            if rc == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
}

#[cfg(unix)]
extern "C" {
    #[link_name = "setsid"]
    fn libc_setsid() -> i32;
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// 跨平台彻底回收子进程树，避免 ZeroPluginFW `$release` 遗留孤儿进程。
pub async fn kill_process_tree(child: &mut tokio::process::Child) {
    let Some(pid) = child.id() else {
        let _ = child.wait().await;
        return;
    };

    #[cfg(unix)]
    {
        let pgid = -(pid as i32);
        // 先向进程组发送 SIGTERM(15)，给予优雅退出窗口
        unsafe {
            let _ = libc_kill(pgid, 15);
        }
        if tokio::time::timeout(Duration::from_millis(1500), child.wait())
            .await
            .is_err()
        {
            // 超时则强制 SIGKILL(9) 整棵进程组
            unsafe {
                let _ = libc_kill(pgid, 9);
            }
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        }
    }

    #[cfg(windows)]
    {
        let mut killer = tokio::process::Command::new("taskkill");
        killer
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = tokio::time::timeout(Duration::from_secs(3), killer.status()).await;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    }
}
```

（保留 Step 2 的 `#[cfg(test)] mod tests` 全部测试代码于文件末尾。）

- [ ] **Step 5: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-kit proc::tests`
Expected: PASS（3 passed, 0 failed）

```bash
git add Cargo.toml crates/zf-runtime-kit/Cargo.toml crates/zf-runtime-kit/src/lib.rs crates/zf-runtime-kit/src/proc.rs
git commit -m "feat(runtime-kit): 初始化 zf-runtime-kit 底座并实现 proc 工具"
```

---

### Task 2: 实现 `crates/zf-runtime-kit/src/overlay.rs`（零污染受管配置目录 Overlay）

**Files:**
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Create: `crates/zf-runtime-kit/src/overlay.rs`

**Interfaces:**
- Consumes: 标准库文件系统与 `thiserror`、`uuid`
- Produces:
  - `zf_runtime_kit::overlay::OverlayError`
  - `zf_runtime_kit::overlay::OverlayOptions { source_dir: Option<PathBuf>, overlay_dir: PathBuf, exclude_entries: Vec<String>, windows_copy_allowlist: Vec<String> }`
  - `zf_runtime_kit::overlay::OverlayGuard`（方法：`prepare(&OverlayOptions) -> Result<Self, OverlayError>`、`root(&self) -> &Path`、`write_atomic_0600(&self, rel_path: &str, bytes: &[u8]) -> Result<PathBuf, OverlayError>`；实现绝不跟随符号链接的 `Drop`）

- [ ] **Step 1: 在 `lib.rs` 导出 `pub mod overlay;` 并编写 `overlay.rs` 失败测试与桩**

在 `crates/zf-runtime-kit/src/lib.rs` 追加 `pub mod overlay;`。创建 `crates/zf-runtime-kit/src/overlay.rs`（含 4 项完整单测）：

```rust
//! 严格零污染配置目录 Overlay：符号链接继承用户认证态，隔离覆写会话级配置，Drop 绝不跟随符号链接。

use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("Overlay 路径非法: {0}")]
    InvalidPath(String),
    #[error("创建或清理 Overlay 失败: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct OverlayOptions {
    pub source_dir: Option<PathBuf>,
    pub overlay_dir: PathBuf,
    pub exclude_entries: Vec<String>,
    pub windows_copy_allowlist: Vec<String>,
}

pub struct OverlayGuard {
    canonical_root: PathBuf,
}

impl OverlayGuard {
    pub fn prepare(_opts: &OverlayOptions) -> Result<Self, OverlayError> {
        Err(OverlayError::InvalidPath("未实现".into()))
    }

    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    pub fn write_atomic_0600(&self, _rel_path: &str, _bytes: &[u8]) -> Result<PathBuf, OverlayError> {
        Err(OverlayError::InvalidPath("未实现".into()))
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_links_non_excluded_entries_and_never_touches_source_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("user-codex");
        let auth_dir = src.join("sessions");
        std::fs::create_dir_all(&auth_dir).unwrap();
        std::fs::write(src.join("auth.json"), r#"{"token":"secret"}"#).unwrap();
        std::fs::write(auth_dir.join("s1.jsonl"), "line1\n").unwrap();
        std::fs::write(src.join("hooks.json"), r#"{"user":"orig"}"#).unwrap();
        std::fs::write(src.join("config.toml"), "model = \"o3\"\n").unwrap();

        let overlay_path = tmp.path().join("stage/overlay-codex");
        {
            let guard = OverlayGuard::prepare(&OverlayOptions {
                source_dir: Some(src.clone()),
                overlay_dir: overlay_path.clone(),
                exclude_entries: vec!["hooks.json".into(), "config.toml".into()],
                windows_copy_allowlist: vec!["auth.json".into()],
            })
            .unwrap();

            // 应规范化为 canonical 绝对路径
            assert_eq!(guard.root(), std::fs::canonicalize(&overlay_path).unwrap());
            // 认证文件与会话目录可见
            assert_eq!(
                std::fs::read_to_string(guard.root().join("auth.json")).unwrap(),
                r#"{"token":"secret"}"#
            );
            assert_eq!(
                std::fs::read_to_string(guard.root().join("sessions/s1.jsonl")).unwrap(),
                "line1\n"
            );
            // 排除条目绝不从源目录链接过来
            assert!(!guard.root().join("hooks.json").exists());
            assert!(!guard.root().join("config.toml").exists());

            // 原子 0600 写入隔离配置
            let written = guard
                .write_atomic_0600("hooks.json", br#"{"hooks":{}}"#)
                .unwrap();
            assert_eq!(std::fs::read_to_string(&written).unwrap(), r#"{"hooks":{}}"#);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&written).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "Overlay 写入文件必须为 0600 权限");
            }
        }

        // Drop 后 Overlay 目录应已删除，且用户源目录 100% 完好无损
        assert!(!overlay_path.exists());
        assert_eq!(
            std::fs::read_to_string(src.join("auth.json")).unwrap(),
            r#"{"token":"secret"}"#
        );
        assert_eq!(
            std::fs::read_to_string(src.join("sessions/s1.jsonl")).unwrap(),
            "line1\n"
        );
        assert_eq!(
            std::fs::read_to_string(src.join("hooks.json")).unwrap(),
            r#"{"user":"orig"}"#
        );
        assert_eq!(
            std::fs::read_to_string(src.join("config.toml")).unwrap(),
            "model = \"o3\"\n"
        );
    }

    #[test]
    fn write_atomic_rejects_path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = OverlayGuard::prepare(&OverlayOptions {
            source_dir: None,
            overlay_dir: tmp.path().join("ov"),
            exclude_entries: vec![],
            windows_copy_allowlist: vec![],
        })
        .unwrap();
        assert!(guard.write_atomic_0600("../escape.txt", b"x").is_err());
        assert!(guard.write_atomic_0600("/abs/escape.txt", b"x").is_err());
    }

    #[test]
    fn prepare_fails_hard_when_overlay_dir_equals_source_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("real-home");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("auth.json"), "keep").unwrap();

        let err = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(src.clone()),
            overlay_dir: src.clone(),
            exclude_entries: vec!["config.toml".into()],
            windows_copy_allowlist: vec![],
        });
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(src.join("auth.json")).unwrap(), "keep");
    }
}
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-kit overlay::tests`
Expected: FAIL（`OverlayError::InvalidPath("未实现")`）

- [ ] **Step 3: 实现完整的 `crates/zf-runtime-kit/src/overlay.rs`**

替换桩实现为以下完整代码（保留 Step 1 的测试模块）：

```rust
//! 严格零污染配置目录 Overlay：符号链接继承用户认证态，隔离覆写会话级配置，Drop 绝不跟随符号链接。

use std::fs;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("Overlay 路径非法: {0}")]
    InvalidPath(String),
    #[error("Overlay 准备或写入失败（绝不退化修改用户真实配置目录）: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct OverlayOptions {
    /// 用户真实配置源目录（例如 `~/.codex`），不存在时视为空源目录。
    pub source_dir: Option<PathBuf>,
    /// 私有 Overlay 目标目录（位于 `<stage_dir>/overlay-<runtime>`）。
    pub overlay_dir: PathBuf,
    /// 需要排除、由 ZeroFlow 独立覆写而不链接回源目录的顶层条目名列表。
    pub exclude_entries: Vec<String>,
    /// Windows 无符号链接权限时，允许以 0600 安全拷贝的白名单凭据文件名。
    pub windows_copy_allowlist: Vec<String>,
}

pub struct OverlayGuard {
    canonical_root: PathBuf,
}

impl OverlayGuard {
    /// 准备隔离 Overlay 目录。任何失败均直接返回错误，绝不修改 `source_dir`。
    pub fn prepare(opts: &OverlayOptions) -> Result<Self, OverlayError> {
        if opts.overlay_dir.as_os_str().is_empty() {
            return Err(OverlayError::InvalidPath("overlay_dir 不能为空".into()));
        }

        // 防御性校验：严禁 overlay_dir 与 source_dir 指向同一目录
        let canonical_src = opts
            .source_dir
            .as_ref()
            .filter(|p| p.is_dir())
            .and_then(|p| fs::canonicalize(p).ok());

        if let (Some(src_canon), Ok(ov_canon)) =
            (canonical_src.as_ref(), fs::canonicalize(&opts.overlay_dir))
        {
            if src_canon == &ov_canon {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 不得与用户真实 source_dir 相同".into(),
                ));
            }
        }

        fs::create_dir_all(&opts.overlay_dir)?;
        let canonical_root = fs::canonicalize(&opts.overlay_dir)?;
        if let Some(src_canon) = canonical_src.as_ref() {
            if src_canon == &canonical_root {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 不得指向用户真实 source_dir".into(),
                ));
            }
        }

        let guard = Self { canonical_root };

        // 将源目录中的非排除顶层条目以符号链接方式暴露到 Overlay 根目录
        if let Some(src_dir) = canonical_src.as_ref() {
            for entry in fs::read_dir(src_dir)? {
                let entry = entry?;
                let file_name = entry.file_name();
                let name_str = file_name.to_string_lossy();
                if opts
                    .exclude_entries
                    .iter()
                    .any(|ex| ex == name_str.as_ref())
                {
                    continue;
                }
                let src_path = entry.path();
                let dst_path = guard.canonical_root.join(&file_name);
                if dst_path.symlink_metadata().is_ok() {
                    continue;
                }
                link_or_windows_fallback(
                    &src_path,
                    &dst_path,
                    name_str.as_ref(),
                    &opts.windows_copy_allowlist,
                )?;
            }
        }

        Ok(guard)
    }

    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    /// 在 Overlay 内部原子写入文件（同目录临时文件 + 0600 权限 + rename），禁止路径穿越。
    pub fn write_atomic_0600(
        &self,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, OverlayError> {
        let rel = Path::new(rel_path);
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(OverlayError::InvalidPath(format!(
                "不允许路径穿越或绝对路径: {rel_path}"
            )));
        }

        let target = self.canonical_root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let parent = target.parent().unwrap_or(&self.canonical_root);
        let tmp_name = format!(".zf-tmp-{}", uuid::Uuid::new_v4().simple());
        let tmp_path = parent.join(tmp_name);

        write_file_0600(&tmp_path, bytes)?;
        fs::rename(&tmp_path, &target)?;
        Ok(target)
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        let _ = remove_overlay_tree_no_follow(&self.canonical_root);
    }
}

fn write_file_0600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
}

fn link_or_windows_fallback(
    src_path: &Path,
    dst_path: &Path,
    name: &str,
    windows_allowlist: &[String],
) -> Result<(), OverlayError> {
    #[cfg(unix)]
    {
        let _ = (name, windows_allowlist);
        std::os::unix::fs::symlink(src_path, dst_path)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let meta = fs::metadata(src_path)?;
        let link_res = if meta.is_dir() {
            std::os::windows::fs::symlink_dir(src_path, dst_path)
        } else {
            std::os::windows::fs::symlink_file(src_path, dst_path)
        };
        if link_res.is_ok() {
            return Ok(());
        }
        // Windows 无开发者模式/符号链接权限时：仅拷贝白名单凭据文件（0600）
        if meta.is_file() && windows_allowlist.iter().any(|w| w == name) {
            let bytes = fs::read(src_path)?;
            write_file_0600(dst_path, &bytes)?;
            return Ok(());
        }
        // 其余非关键缓存条目跳过，避免把大体积历史日志全量拷贝进临时目录
        Ok(())
    }
}

/// 严格不跟随符号链接的目录清理：遇到 symlink 仅删除链接本体，绝不触碰目标源目录。
fn remove_overlay_tree_no_follow(dir: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return remove_symlink_entry(dir);
    }
    if !meta.is_dir() {
        return fs::remove_file(dir);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)?;
        if entry_meta.file_type().is_symlink() {
            remove_symlink_entry(&path)?;
        } else if entry_meta.is_dir() {
            remove_overlay_tree_no_follow(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)
}

fn remove_symlink_entry(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if fs::remove_file(path).is_ok() {
            return Ok(());
        }
        fs::remove_dir(path)
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}
```

- [ ] **Step 4: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-kit overlay::tests`
Expected: PASS（3 passed, 0 failed）

```bash
git add crates/zf-runtime-kit/src/lib.rs crates/zf-runtime-kit/src/overlay.rs
git commit -m "feat(runtime-kit): 实现严格零污染配置目录 Overlay 与 RAII 清理"
```

---

### Task 3: `crates/zf-store` 新增 `disable_native_stop_hook` 持久化与自动迁移

**Files:**
- Modify: `crates/zf-store/src/schema.rs:24-38`
- Modify: `crates/zf-store/src/store.rs:77-92,380-405,565-720,3619-3665`

**Interfaces:**
- Consumes: 既有 `Store`、`INIT_SQL`、`RuntimeConfigRecord`
- Produces:
  - `RuntimeConfigRecord.disable_native_stop_hook: bool`（带 `#[serde(default)]`）
  - `ensure_runtime_config_columns(&Connection) -> Result<(), StoreError>`（兼容旧库无损迁移）

- [ ] **Step 1: 在 `crates/zf-store/src/store.rs` 测试模块中新增迁移与往返失败测试**

在 `crates/zf-store/src/store.rs` 现有测试模块末尾新增测试：

```rust
    #[test]
    fn runtime_config_persists_disable_native_stop_hook_and_migrates_legacy_db() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("legacy.db");

        // 1. 模拟旧版无 disable_native_stop_hook 列的数据库
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE runtime_configs (
                    runtime_id TEXT PRIMARY KEY,
                    display_name TEXT NOT NULL,
                    adapter_id TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    binary_path TEXT,
                    default_model TEXT,
                    default_reasoning_effort TEXT,
                    env_json TEXT NOT NULL DEFAULT '{}',
                    extra_args_json TEXT NOT NULL DEFAULT '[]',
                    last_scanned_at TEXT,
                    cached_scan_json TEXT,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO runtime_configs (runtime_id, display_name, adapter_id, enabled, updated_at)
                VALUES ('codex', 'Codex', 'codex', 1, '2026-12-26T00:00:00Z');",
            )
            .unwrap();
        }

        // 2. 用 Store::open 自动迁移并读取默认值 false
        let store = Store::open(&db_path).unwrap();
        let legacy = store.get_runtime_config("codex").unwrap().unwrap();
        assert!(!legacy.disable_native_stop_hook);

        // 3. 更新为 true 后往返持久化
        let mut updated = legacy;
        updated.disable_native_stop_hook = true;
        store.upsert_runtime_config(&updated).unwrap();
        let reloaded = store.get_runtime_config("codex").unwrap().unwrap();
        assert!(reloaded.disable_native_stop_hook);
        let all = store.list_runtime_configs().unwrap();
        assert!(all.iter().any(|r| r.runtime_id == "codex" && r.disable_native_stop_hook));
    }
```

- [ ] **Step 2: 运行测试确认编译失败（字段尚不存在）**

Run: `cargo test -p zf-store runtime_config_persists_disable_native_stop_hook_and_migrates_legacy_db`
Expected: FAIL（`no field disable_native_stop_hook on type RuntimeConfigRecord`）

- [ ] **Step 3: 修改 `schema.rs` 与 `store.rs` 完成字段、CRUD 与增量列迁移**

1. 在 `crates/zf-store/src/schema.rs` 的 `CREATE TABLE IF NOT EXISTS runtime_configs` 补入列：
```sql
    disable_native_stop_hook INTEGER NOT NULL DEFAULT 0,
```
2. 在 `crates/zf-store/src/store.rs`：
   - `RuntimeConfigRecord` 新增字段：
     ```rust
     #[serde(default)]
     pub disable_native_stop_hook: bool,
     ```
   - `Store::open` 与 `Store::open_in_memory` 在 `ensure_asset_plugin_columns(&conn)?;` 之后调用 `ensure_runtime_config_columns(&conn)?;`；
   - 新增迁移函数：
     ```rust
     fn ensure_runtime_config_columns(conn: &Connection) -> Result<(), StoreError> {
         let mut stmt = conn.prepare("PRAGMA table_info(runtime_configs)")?;
         let cols: Vec<String> = stmt
             .query_map([], |row| row.get::<_, String>(1))?
             .collect::<Result<Vec<_>, _>>()?;
         if !cols.iter().any(|c| c == "disable_native_stop_hook") {
             conn.execute(
                 "ALTER TABLE runtime_configs ADD COLUMN disable_native_stop_hook INTEGER NOT NULL DEFAULT 0",
                 [],
             )?;
         }
         Ok(())
     }
     ```
   - 在 `upsert_runtime_config`、`get_runtime_config`、`list_runtime_configs` 的 SQL 与行映射中补齐 `disable_native_stop_hook`（`if cfg.disable_native_stop_hook { 1i64 } else { 0i64 }` 与 `disable_native_stop_hook != 0`）；
   - 在 `crates/zf-store/src/store.rs` 与 `crates/zf-workbench/src/state.rs` 现有构造 `RuntimeConfigRecord` 的位置补齐 `disable_native_stop_hook: false`。

- [ ] **Step 4: 运行 `zf-store` 全量测试验证绿灯并提交**

Run: `cargo test -p zf-store`
Expected: PASS（全部通过，0 failed）

```bash
git add crates/zf-store/src/schema.rs crates/zf-store/src/store.rs crates/zf-workbench/src/state.rs
git commit -m "feat(store): runtime_configs 增加 disable_native_stop_hook 字段与自动迁移"
```

---

### Task 4: 升级 `contracts/zeroflow.wit` 至 `zeroflow:runtime@2.0.0` 并原子对齐全仓编译边界

**Files:**
- Modify: `contracts/zeroflow.wit:1-130`
- Modify: `crates/zf-host/src/zpf_host.rs:85-120,170-235`
- Modify: `plugins/zf-runtime-claude/zpf.toml`
- Modify: `plugins/zf-runtime-codex/zpf.toml`
- Modify: `plugins/zf-runtime-opencode/zpf.toml`
- Modify: `plugins/zf-runtime-cursor/zpf.toml`
- Modify: `plugins/zf-runtime-{claude,codex,opencode,cursor}/src/lib.rs`（最小字段对齐，完整插件重构在 Task 9–12 独立进行）
- Modify: `crates/zf-orchestrator/src/execenv.rs`（最小字段对齐，完整拆分在 Task 7 独立进行）
- Modify: `crates/zf-orchestrator/src/orchestrator.rs:6810-6970`（处理 `AgentEvent::CapabilityDegraded`）
- Modify: `crates/zf-orchestrator/tests/stub_runtime.rs`
- Modify: `crates/zf-workbench/src/service.rs:328-430,4534-4610,6003-6050`
- Modify: `crates/zf-workbench/src/copilot.rs:1485-1520,1580-1740`
- Modify: `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs:343-430`

**Interfaces:**
- Consumes: Task 3 的 `RuntimeConfigRecord.disable_native_stop_hook`
- Produces:
  - `zf_contracts::zeroflow_runtime::types::{SkillDeliveryMode, TransportMode, HookCapabilities, RuntimeCapability, McpTransport, McpServerSpec, HookEventKind, HookSpec, SkillRootSpec, ToolPolicySpec, ExecRequest, AgentEvent::CapabilityDegraded}`
  - `zf_host::ZeroFlowZpfHost` 成功启动并绑定 `zeroflow:runtime/adapter@2.0.0`
  - `zf_workbench::{HookCapabilitiesDto, RuntimeCapabilityDto, RuntimeViewDto, RuntimeConfigInput}`

- [ ] **Step 1: 更新 `contracts/zeroflow.wit` 为 `zeroflow:runtime@2.0.0`**

将 `contracts/zeroflow.wit` 第 1–130 行的 `package zeroflow:runtime@1.0.0;` 块替换为设计规格第 4.1 节的完整 `package zeroflow:runtime@2.0.0;` 定义（保留第 131 行起的 `zeroflow:hook/checker/vcs/market/notifier@1.0.0` 不变）。

- [ ] **Step 2: 升级 `crates/zf-host/src/zpf_host.rs` 与 4 个插件 `zpf.toml` 至 `2.0.0`**

1. 在 `crates/zf-host/src/zpf_host.rs`：
   - `host_driver_spec()` 中 `"zeroflow.runtime" = "^2.0"` 与 `interface = "zeroflow.runtime/adapter@^2.0"`；
   - 动态生成 `plugins/zeroflow-runtime/zpf.toml` 时，`zeroflow-runtime` 的 `version` 为 `"2.0.0"`（其余 5 个契约保持 `"1.0.0"`）；
   - `profile_toml` 中 `"zeroflow.runtime" = { version = "^2.0", publisher = "zeroflow" }`。
2. 将 `plugins/zf-runtime-{claude,codex,opencode,cursor}/zpf.toml` 中的：
   ```toml
   [contracts]
   "zeroflow.runtime" = "^2.0"

   [[provides]]
   interface = "zeroflow.runtime/adapter@2.0.0"
   ```
   全部更新为 `2.0.0`（保留各自的 `attributes = { runtime = "..." }`）。

- [ ] **Step 3: 同步 `zf-workbench` DTO（`RuntimeCapabilityDto` / `HookCapabilitiesDto` / `RuntimeViewDto` / `RuntimeConfigInput`）**

在 `crates/zf-workbench/src/service.rs` 中将 `RuntimeCapabilityDto` 替换为：

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookCapabilitiesDto {
    pub pre_tool_use: bool,
    pub post_tool_use: bool,
    pub session_start: bool,
    pub pre_compact: bool,
    pub stop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCapabilityDto {
    pub transport: String,
    pub supports_resume: bool,
    pub supports_followup: bool,
    pub supports_mcp: bool,
    pub supports_tool_policy: bool,
    pub supports_reasoning_effort: bool,
    pub supports_compact: bool,
    pub skill_delivery: String,
    pub instructions_each_start: bool,
    pub hooks: HookCapabilitiesDto,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        let transport = match c.transport {
            zf_contracts::zeroflow_runtime::types::TransportMode::NativeStream => "native-stream",
            zf_contracts::zeroflow_runtime::types::TransportMode::AppServer => "app-server",
            zf_contracts::zeroflow_runtime::types::TransportMode::Acp => "acp",
            zf_contracts::zeroflow_runtime::types::TransportMode::OneShotCli => "one-shot-cli",
        }
        .to_string();
        let skill_delivery = match c.skill_delivery {
            zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::NativeRoots => "native-roots",
            zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::PromptIndexOnly => {
                "prompt-index-only"
            }
        }
        .to_string();
        Self {
            transport,
            supports_resume: c.supports_resume,
            supports_followup: c.supports_followup,
            supports_mcp: c.supports_mcp,
            supports_tool_policy: c.supports_tool_policy,
            supports_reasoning_effort: c.supports_reasoning_effort,
            supports_compact: c.supports_compact,
            skill_delivery,
            instructions_each_start: c.instructions_each_start,
            hooks: HookCapabilitiesDto {
                pre_tool_use: c.hooks.pre_tool_use,
                post_tool_use: c.hooks.post_tool_use,
                session_start: c.hooks.session_start,
                pre_compact: c.hooks.pre_compact,
                stop: c.hooks.stop,
            },
        }
    }
}
```

同步在 `RuntimeViewDto`、`RuntimeConfigInput` 添加 `#[serde(default)] pub disable_native_stop_hook: bool`，并在 `svc_save_runtime_config`、`runtime_record_to_view`、`desktop_backend_e2e.rs` 中透传该字段。

- [ ] **Step 4: 对齐 `execenv.rs`、`copilot.rs`、`orchestrator.rs`、`stub_runtime.rs` 与 4 大插件的 `@2.0.0` 结构字段**

1. 在 `crates/zf-orchestrator/src/execenv.rs` 暂将 `ExecRequest` 构造对齐新字段（`stage_dir`、`mcp_servers`、`hooks`、`skill_roots`、`tool_policy`），保证现有单测可编译；
2. 在 `crates/zf-orchestrator/src/orchestrator.rs` 与 `crates/zf-workbench/src/copilot.rs` 的 `match ev` 中新增 `AgentEvent::CapabilityDegraded(reason)` 分支（记录系统信息与 `warning` 轨迹）；
3. 在 `crates/zf-workbench/src/copilot.rs` 对齐 `ExecRequest` 构造（`stage_dir` 指向 `ws.session_dir`、`skill_roots` 指向 `ws.skills_root`、`mcp_servers: vec![]`、`hooks: vec![]`、`tool_policy`）；
4. 更新 `crates/zf-orchestrator/tests/stub_runtime.rs` 中的 `zpf.toml`（`zeroflow.runtime = "^2.0"`、`adapter@2.0.0`）与 `RuntimeCapability` 字段；
5. 在 4 个插件 `plugins/zf-runtime-{claude,codex,opencode,cursor}/src/lib.rs` 中完成最小字段迁移，使 `cargo check --workspace` 全部零报错编译通过（深度协议/Overlay 重构将在 Task 9–12 逐插件完成）。

- [ ] **Step 5: 验证全仓编译与宿主启动测试通过并提交**

Run: `cargo check --workspace && cargo test -p zf-contracts -p zf-host`
Expected: PASS（0 errors，ZPF 内核成功以 `zeroflow:runtime@2.0.0` 加载全部 4 个运行时插件）

```bash
git add contracts/zeroflow.wit crates/zf-host crates/zf-orchestrator crates/zf-workbench plugins/ apps/desktop/src-tauri/tests/desktop_backend_e2e.rs
git commit -m "feat(contracts): 升级 zeroflow:runtime 至 2.0.0 并对齐宿主与全仓编译边界"
```

---

### Task 5: 实现 `crates/zf-runtime-kit/src/materialize.rs`（四大方言纯函数翻译器与 Codex Trust Hash）

**Files:**
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Create: `crates/zf-runtime-kit/src/materialize.rs`

**Interfaces:**
- Consumes: Task 1 `SemVer`、Task 4 `zf_contracts::zeroflow_runtime::types::{EnvPair, HookEventKind, HookSpec, McpServerSpec, McpTransport, SkillRootSpec, ToolPolicySpec}`
- Produces:
  - `shell_join_command(command: &str, args: &[String]) -> String`
  - `render_claude_mcp_json(servers: &[McpServerSpec]) -> serde_json::Value`
  - `render_claude_settings_json(hooks: &[HookSpec], tool_policy: &ToolPolicySpec, req_env: &[EnvPair]) -> serde_json::Value`
  - `render_codex_mcp_cli_overrides(servers: &[McpServerSpec], existing_user_mcp_keys: &[String]) -> (Vec<String>, Vec<(String, String)>)`
  - `render_codex_hooks_json(hooks: &[HookSpec]) -> serde_json::Value`
  - `compute_codex_hook_trust_entries(hooks_json_canonical_path: &Path, hooks: &[HookSpec]) -> Vec<(String, String)>`
  - `merge_codex_config_toml(user_config_raw: Option<&str>, trust_entries: &[(String, String)]) -> anyhow::Result<String>`
  - `render_opencode_config_content(servers: &[McpServerSpec], skill_roots: &[SkillRootSpec], cli_version: Option<SemVer>, system_prompt_file: Option<&Path>) -> serde_json::Value`
  - `render_opencode_hook_plugin_js(hooks: &[HookSpec]) -> String`
  - `render_cursor_hooks_json(hooks: &[HookSpec]) -> serde_json::Value`
  - `render_cursor_temp_rule_mdc(system_prompt: &str) -> String`

- [ ] **Step 1: 在 `crates/zf-runtime-kit/src/lib.rs` 导出 `pub mod materialize;` 并编写失败单测与函数桩**

在 `crates/zf-runtime-kit/src/lib.rs` 追加 `pub mod materialize;`。创建 `crates/zf-runtime-kit/src/materialize.rs`，先放入函数签名桩与以下完整离线单测（含 Codex Trust Hash 黄金样本对拍）：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample_hook(event: HookEventKind, matcher: Option<&str>, subcmd: &str) -> HookSpec {
        HookSpec {
            event,
            matcher: matcher.map(ToString::to_string),
            command: "/opt/Zero Flow/bin/zf".into(),
            args: vec!["hook".into(), subcmd.into()],
            timeout_secs: 5,
        }
    }

    #[test]
    fn shell_join_quotes_paths_with_spaces() {
        let joined = shell_join_command(
            "/Users/a b/Application Support/zf",
            &["hook".into(), "pre-tool".into()],
        );
        #[cfg(unix)]
        assert_eq!(joined, "'/Users/a b/Application Support/zf' 'hook' 'pre-tool'");
        #[cfg(windows)]
        assert!(joined.contains("\"/Users/a b/Application Support/zf\""));
    }

    #[test]
    fn codex_trust_hash_matches_codex_rs_canonical_fingerprint_byte_for_byte() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
            sample_hook(HookEventKind::Stop, None, "stop"),
        ];
        let path = PathBuf::from(r#"/private/tmp/ov-"quoted"/hooks.json"#);
        let entries = compute_codex_hook_trust_entries(&path, &hooks);
        assert_eq!(entries.len(), 3);

        // 黄金样本手算校验（与 codex-rs/hooks/src/engine/discovery.rs 完全一致）：
        // Stop 事件无 matcher 字段，canonical JSON 按字段字典序排列：
        // {"event_name":"stop","hooks":[{"async":false,"command":"...","timeout":5,"type":"command"}]}
        let stop_cmd = shell_join_command(&hooks[2].command, &hooks[2].args);
        let expected_canonical = serde_json::json!({
            "event_name": "stop",
            "hooks": [{
                "async": false,
                "command": stop_cmd,
                "timeout": 5u64,
                "type": "command"
            }]
        });
        let expected_bytes = serde_json::to_vec(&expected_canonical).unwrap();
        let expected_digest = ring::digest::digest(&ring::digest::SHA256, &expected_bytes);
        let expected_hash = format!("sha256:{}", hex::encode(expected_digest.as_ref()));

        assert_eq!(
            entries[2].0,
            format!("{}:stop:0:0", path.display()),
            "key 不应含 file: 前缀且应为 canonical_path:event_label:group:handler"
        );
        assert_eq!(entries[2].1, expected_hash);

        // 验证合并到用户 config.toml 时保留用户字段并正确转义引号键
        let merged = merge_codex_config_toml(
            Some("model = \"gpt-5\"\n[profiles.dev]\nmodel = \"o3\"\n"),
            &entries,
        )
        .unwrap();
        let parsed: toml::Value = toml::from_str(&merged).unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5"));
        let state_tbl = parsed["hooks"]["state"].as_table().unwrap();
        let stop_entry = state_tbl.get(&entries[2].0).unwrap().as_table().unwrap();
        assert_eq!(stop_entry["enabled"].as_bool(), Some(true));
        assert_eq!(stop_entry["trusted_hash"].as_str(), Some(expected_hash.as_str()));
    }

    #[test]
    fn codex_mcp_overrides_extract_bearer_token_and_avoid_user_non_priority_collision() {
        let servers = vec![
            McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: vec![],
                env: vec![EnvPair {
                    key: "ZF_FLOW_ID".into(),
                    value: "f1".into(),
                }],
                priority: true,
            },
            McpServerSpec {
                id: "my-http".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://mcp.example.com".into()),
                headers: vec![EnvPair {
                    key: "Authorization".into(),
                    value: "Bearer super-secret-token".into(),
                }],
                env: vec![],
                priority: false,
            },
            McpServerSpec {
                id: "user-existing".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://should-skip.example.com".into()),
                headers: vec![],
                env: vec![],
                priority: false,
            },
        ];

        let (args, extra_env) = render_codex_mcp_cli_overrides(
            &servers,
            &["zeroflow-ui".into(), "user-existing".into()],
        );
        let joined = args.join(" ");
        // priority=true 即使重名也强制注入；非 priority 重名则避让跳过
        assert!(joined.contains("mcp_servers.zeroflow-ui.command"));
        assert!(!joined.contains("user-existing"));
        // Bearer Token 严禁以明文出现在 CLI 参数中，必须转交 bearer_token_env_var
        assert!(!joined.contains("super-secret-token"));
        assert!(joined.contains("bearer_token_env_var"));
        assert!(extra_env.iter().any(|(_, v)| v == "super-secret-token"));
    }

    #[test]
    fn opencode_config_switches_schema_and_skills_by_version() {
        let srv = McpServerSpec {
            id: "zeroflow-ui".into(),
            transport: McpTransport::Stdio,
            command: Some("/bin/zf".into()),
            args: vec!["ui-mcp".into()],
            url: None,
            headers: vec![],
            env: vec![],
            priority: true,
        };
        let roots = vec![SkillRootSpec {
            id: "zf-core".into(),
            root_dir: "/tmp/stage/flat".into(),
            plugin_dir: "/tmp/stage/plugin".into(),
        }];

        let v1 = render_opencode_config_content(
            &[srv.clone()],
            &roots,
            Some(SemVer { major: 1, minor: 9, patch: 0 }),
            Some(Path::new("/tmp/stage/system-prompt.md")),
        );
        assert!(v1["mcp"]["zeroflow-ui"].is_object());
        assert!(v1.get("skills").is_none());
        assert_eq!(v1["instructions"][0], "/tmp/stage/system-prompt.md");

        let v2 = render_opencode_config_content(
            &[srv],
            &roots,
            Some(SemVer { major: 2, minor: 0, patch: 14 }),
            None,
        );
        assert!(v2["mcp"]["servers"]["zeroflow-ui"].is_object());
        assert_eq!(v2["skills"]["paths"][0], "/tmp/stage/flat");
    }

    #[test]
    fn claude_cursor_and_opencode_hook_renderers_produce_expected_dialects() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
            sample_hook(HookEventKind::Stop, None, "stop"),
        ];
        let policy = ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec!["Read".into(), "Bash(zf *)".into()],
            disallowed_tools: vec!["AskUserQuestion".into()],
            zf_bin_path: "/bin/zf".into(),
        };

        let claude = render_claude_settings_json(&hooks, &policy, &[]);
        assert_eq!(claude["env"]["ENABLE_TOOL_SEARCH"], "auto");
        assert_eq!(claude["hooks"]["SessionStart"][0]["matcher"], "compact|resume|clear");
        assert_eq!(claude["permissions"]["deny"][0], "AskUserQuestion");

        let cursor = render_cursor_hooks_json(&hooks);
        assert_eq!(cursor["version"], 1);
        assert!(cursor["hooks"]["beforeShellExecution"].as_array().unwrap().len() == 1);
        assert!(cursor["hooks"]["stop"].as_array().unwrap().len() == 1);

        let js = render_opencode_hook_plugin_js(&hooks);
        assert!(js.contains("execFileSync"));
        assert!(js.contains("ZF_RUNTIME: 'opencode'"));
        assert!(js.contains("tool.execute.before"));
        assert!(js.contains("session.idle"));

        let mdc = render_cursor_temp_rule_mdc("你是架构师");
        assert!(mdc.contains("alwaysApply: true"));
        assert!(mdc.contains("你是架构师"));
    }
}
```

- [ ] **Step 2: 运行测试确认红灯失败**

Run: `cargo test -p zf-runtime-kit materialize::tests`
Expected: FAIL（桩函数未实现）

- [ ] **Step 3: 编写 `crates/zf-runtime-kit/src/materialize.rs` 完整实现**

```rust
//! 四大运行时配置与 Hook 方言纯函数翻译器，以及 Codex Hook Trust Hash 计算器。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use ring::digest::{digest, SHA256};
use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, HookEventKind, HookSpec, McpServerSpec, McpTransport, SkillRootSpec, ToolPolicySpec,
};

use crate::proc::SemVer;

/// 跨平台安全命令拼接，避免可执行路径或参数含空格/特殊字符导致 Hook 执行失败。
pub fn shell_join_command(command: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(shell_quote_token(command));
    for a in args {
        parts.push(shell_quote_token(a));
    }
    parts.join(" ")
}

fn shell_quote_token(tok: &str) -> String {
    #[cfg(unix)]
    {
        format!("'{}'", tok.replace('\'', r#"'\''"#))
    }
    #[cfg(windows)]
    {
        if tok.is_empty()
            || tok
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^'))
        {
            format!("\"{}\"", tok.replace('"', r#"\""#))
        } else {
            tok.to_string()
        }
    }
}

/// 渲染 Claude Code `--mcp-config=<path>` 所需 JSON。
pub fn render_claude_mcp_json(servers: &[McpServerSpec]) -> Value {
    let mut map = Map::new();
    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        let obj = match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let env_map: Map<String, Value> = srv
                    .env
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "command": cmd,
                    "args": srv.args,
                    "env": env_map,
                })
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let typ = match srv.transport {
                    McpTransport::Http => "http",
                    McpTransport::Sse => "sse",
                    McpTransport::Stdio => unreachable!(),
                };
                let headers_map: Map<String, Value> = srv
                    .headers
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": typ,
                    "url": url,
                    "headers": headers_map,
                })
            }
        };
        map.insert(key, obj);
    }
    json!({ "mcpServers": map })
}

fn claude_or_codex_event_name(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "PreToolUse",
        HookEventKind::PostToolUse => "PostToolUse",
        HookEventKind::SessionStart => "SessionStart",
        HookEventKind::PreCompact => "PreCompact",
        HookEventKind::Stop => "Stop",
    }
}

fn codex_event_key_label(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "pre_tool_use",
        HookEventKind::PostToolUse => "post_tool_use",
        HookEventKind::SessionStart => "session_start",
        HookEventKind::PreCompact => "pre_compact",
        HookEventKind::Stop => "stop",
    }
}

/// 渲染 Claude Code `--settings` JSON（含 permissions、hooks 与默认 `ENABLE_TOOL_SEARCH=auto`）。
pub fn render_claude_settings_json(
    hooks: &[HookSpec],
    tool_policy: &ToolPolicySpec,
    req_env: &[EnvPair],
) -> Value {
    let mut hooks_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = claude_or_codex_event_name(h.event);
        let cmd_line = shell_join_command(&h.command, &h.args);
        let matcher = h
            .matcher
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("*");
        let entry = json!({
            "matcher": matcher,
            "hooks": [{
                "type": "command",
                "command": cmd_line,
                "timeout": h.timeout_secs.max(1),
            }]
        });
        hooks_map
            .entry(ev_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(entry);
    }

    let tool_search = req_env
        .iter()
        .find(|kv| kv.key == "ENABLE_TOOL_SEARCH")
        .map(|kv| kv.value.as_str())
        .unwrap_or("auto");

    json!({
        "env": {
            "ENABLE_TOOL_SEARCH": tool_search,
        },
        "permissions": {
            "allow": tool_policy.allowed_tools,
            "deny": tool_policy.disallowed_tools,
        },
        "hooks": hooks_map,
    })
}

/// 渲染 Codex `-c mcp_servers.<name>.*` 参数与需注入子进程的 Bearer Token 临时环境变量。
/// 遵循同名避让：`priority == false` 且用户原 `config.toml` 已配置同名 MCP 时跳过不覆盖。
pub fn render_codex_mcp_cli_overrides(
    servers: &[McpServerSpec],
    existing_user_mcp_keys: &[String],
) -> (Vec<String>, Vec<(String, String)>) {
    let mut cli_args = Vec::new();
    let mut extra_env = Vec::new();

    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        if !srv.priority && existing_user_mcp_keys.iter().any(|u| u == &key) {
            continue;
        }
        let prefix = format!("mcp_servers.{key}");
        match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                cli_args.push("-c".into());
                cli_args.push(format!(
                    "{prefix}.command={}",
                    toml::Value::String(cmd.to_string())
                ));
                if !srv.args.is_empty() {
                    let arr = toml::Value::Array(
                        srv.args
                            .iter()
                            .map(|a| toml::Value::String(a.clone()))
                            .collect(),
                    );
                    cli_args.push("-c".into());
                    cli_args.push(format!("{prefix}.args={arr}"));
                }
                if !srv.env.is_empty() {
                    let mut tbl = toml::map::Map::new();
                    for kv in &srv.env {
                        tbl.insert(kv.key.clone(), toml::Value::String(kv.value.clone()));
                    }
                    cli_args.push("-c".into());
                    cli_args.push(format!("{prefix}.env={}", toml::Value::Table(tbl)));
                }
                cli_args.push("-c".into());
                cli_args.push(format!("{prefix}.tool_timeout_sec=3600"));
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                cli_args.push("-c".into());
                cli_args.push(format!(
                    "{prefix}.url={}",
                    toml::Value::String(url.to_string())
                ));
                let mut normal_headers = toml::map::Map::new();
                for kv in &srv.headers {
                    if kv.key.eq_ignore_ascii_case("authorization") {
                        if let Some(token) = kv
                            .value
                            .strip_prefix("Bearer ")
                            .or_else(|| kv.value.strip_prefix("bearer "))
                        {
                            let env_var = format!(
                                "ZF_MCP_TOKEN_{}",
                                key.to_ascii_uppercase().replace('-', "_")
                            );
                            extra_env.push((env_var.clone(), token.trim().to_string()));
                            cli_args.push("-c".into());
                            cli_args.push(format!(
                                "{prefix}.bearer_token_env_var={}",
                                toml::Value::String(env_var)
                            ));
                            continue;
                        }
                    }
                    normal_headers.insert(kv.key.clone(), toml::Value::String(kv.value.clone()));
                }
                if !normal_headers.is_empty() {
                    cli_args.push("-c".into());
                    cli_args.push(format!(
                        "{prefix}.http_headers={}",
                        toml::Value::Table(normal_headers)
                    ));
                }
            }
        }
    }
    (cli_args, extra_env)
}

/// 渲染 Codex Overlay `hooks.json`（匹配 `codex-rs/config/src/hook_config.rs` 的 `HooksFile`）。
pub fn render_codex_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut events_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = claude_or_codex_event_name(h.event);
        let cmd_line = shell_join_command(&h.command, &h.args);
        let timeout_sec = u64::from(h.timeout_secs.max(1));
        let mut group = Map::new();
        if let Some(m) = h.matcher.as_deref().filter(|s| !s.trim().is_empty()) {
            group.insert("matcher".into(), Value::String(m.to_string()));
        }
        group.insert(
            "hooks".into(),
            json!([{
                "type": "command",
                "command": cmd_line,
                "timeout": timeout_sec,
                "async": false,
            }]),
        );
        events_map
            .entry(ev_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(Value::Object(group));
    }
    json!({ "hooks": events_map })
}

fn canonicalize_json_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, val)| (k.clone(), canonicalize_json_value(val)))
                .collect();
            let mut out = Map::new();
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}

/// 按 `codex-rs/hooks/src/engine/discovery.rs` 与 `fingerprint.rs` 算法计算每条 Hook 的
/// `(state_key, trusted_hash)` 对，供写入 Overlay `config.toml` 的 `[hooks.state."<key>"]`。
pub fn compute_codex_hook_trust_entries(
    hooks_json_canonical_path: &Path,
    hooks: &[HookSpec],
) -> Vec<(String, String)> {
    let mut group_counters: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(hooks.len());
    let key_source = hooks_json_canonical_path.display().to_string();

    for h in hooks {
        let label = codex_event_key_label(h.event);
        let group_idx = {
            let c = group_counters.entry(label).or_insert(0);
            let cur = *c;
            *c += 1;
            cur
        };
        let handler_idx = 0usize;
        let cmd_line = shell_join_command(&h.command, &h.args);
        let timeout_sec = u64::from(h.timeout_secs.max(1));

        let mut identity = Map::new();
        identity.insert("event_name".into(), Value::String(label.to_string()));
        if let Some(m) = h.matcher.as_deref().filter(|s| !s.trim().is_empty()) {
            identity.insert("matcher".into(), Value::String(m.to_string()));
        }
        identity.insert(
            "hooks".into(),
            json!([{
                "type": "command",
                "command": cmd_line,
                "timeout": timeout_sec,
                "async": false,
            }]),
        );

        let canonical = canonicalize_json_value(&Value::Object(identity));
        let serialized = serde_json::to_vec(&canonical).unwrap_or_default();
        let hash = digest(&SHA256, &serialized);
        let trusted_hash = format!("sha256:{}", hex::encode(hash.as_ref()));
        let key = format!("{key_source}:{label}:{group_idx}:{handler_idx}");
        out.push((key, trusted_hash));
    }
    out
}

/// 在内存中合并用户原 `~/.codex/config.toml` 与 ZeroFlow 预授信 `[hooks.state.*]` 表，返回 TOML 文本。
pub fn merge_codex_config_toml(
    user_config_raw: Option<&str>,
    trust_entries: &[(String, String)],
) -> Result<String> {
    let mut root: toml::map::Map<String, toml::Value> = match user_config_raw {
        Some(raw) if !raw.trim().is_empty() => toml::from_str::<toml::Value>(raw)?
            .as_table()
            .cloned()
            .unwrap_or_default(),
        _ => toml::map::Map::new(),
    };

    let hooks_tbl = root
        .entry("hooks".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config.toml 中 hooks 字段不是合法 TOML 表"))?;

    let state_tbl = hooks_tbl
        .entry("state".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config.toml 中 hooks.state 字段不是合法 TOML 表"))?;

    for (key, hash) in trust_entries {
        let mut entry = toml::map::Map::new();
        entry.insert("enabled".into(), toml::Value::Boolean(true));
        entry.insert("trusted_hash".into(), toml::Value::String(hash.clone()));
        state_tbl.insert(key.clone(), toml::Value::Table(entry));
    }

    Ok(toml::to_string_pretty(&toml::Value::Table(root))?)
}

/// 渲染 OpenCode `OPENCODE_CONFIG_CONTENT` JSON（兼容 1.x `mcp` / 2.x `mcp.servers` 与 `>=2.0.14` `skills.paths`）。
pub fn render_opencode_config_content(
    servers: &[McpServerSpec],
    skill_roots: &[SkillRootSpec],
    cli_version: Option<SemVer>,
    system_prompt_file: Option<&Path>,
) -> Value {
    let is_v2 = cli_version.is_some_and(|v| v.major >= 2);
    let supports_skill_paths = cli_version.is_some_and(|v| v.at_least(2, 0, 14));

    let mut mcp_entries = Map::new();
    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        let obj = match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let mut command_vec = vec![Value::String(cmd.to_string())];
                for a in &srv.args {
                    command_vec.push(Value::String(a.clone()));
                }
                let env_map: Map<String, Value> = srv
                    .env
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": "local",
                    "command": command_vec,
                    "environment": env_map,
                    "enabled": true,
                })
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let headers_map: Map<String, Value> = srv
                    .headers
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": "remote",
                    "url": url,
                    "headers": headers_map,
                    "enabled": true,
                })
            }
        };
        mcp_entries.insert(key, obj);
    }

    let mut cfg = Map::new();
    cfg.insert(
        "$schema".into(),
        Value::String("https://opencode.ai/config.json".into()),
    );
    cfg.insert("permission".into(), json!({ "question": "deny" }));
    if is_v2 {
        cfg.insert("mcp".into(), json!({ "servers": mcp_entries }));
    } else {
        cfg.insert("mcp".into(), Value::Object(mcp_entries));
    }

    if let Some(sp) = system_prompt_file {
        cfg.insert(
            "instructions".into(),
            json!([sp.display().to_string()]),
        );
    }

    if supports_skill_paths && !skill_roots.is_empty() {
        let mut paths = Vec::new();
        for r in skill_roots {
            if !r.root_dir.trim().is_empty() && !paths.iter().any(|p| p == &r.root_dir) {
                paths.push(r.root_dir.clone());
            }
        }
        if !paths.is_empty() {
            cfg.insert("skills".into(), json!({ "paths": paths }));
        }
    }

    Value::Object(cfg)
}

/// 生成写入 OpenCode Overlay `plugins/zeroflow-hook-plugin.js` 的轻量无依赖 JS Hook 桥接插件。
pub fn render_opencode_hook_plugin_js(hooks: &[HookSpec]) -> String {
    let has_pre_tool = hooks.iter().any(|h| h.event == HookEventKind::PreToolUse);
    let has_post_tool = hooks.iter().any(|h| h.event == HookEventKind::PostToolUse);
    let has_session_start = hooks.iter().any(|h| h.event == HookEventKind::SessionStart);
    let has_stop = hooks.iter().any(|h| h.event == HookEventKind::Stop);

    format!(
        r#"// 由 ZeroFlow 自动生成：将 OpenCode 生命周期事件转发给本地 Rust `zf hook`
import {{ execFileSync }} from 'node:child_process';

function runZfHook(subcmd, payload, timeoutMs = 5000) {{
  const bin = process.env.ZF_BIN;
  if (!bin) return {{}};
  try {{
    const out = execFileSync(bin, ['hook', subcmd], {{
      input: JSON.stringify(payload ?? {{}}),
      encoding: 'utf8',
      timeout: timeoutMs,
      env: {{ ...process.env, ZF_RUNTIME: 'opencode' }},
    }});
    const trimmed = (out || '').trim();
    return trimmed ? JSON.parse(trimmed) : {{}};
  }} catch {{
    return {{}};
  }}
}}

export default async function ZeroFlowHookPlugin() {{
  return {{
    {pre_tool}
    {post_tool}
    {session_start}
    {stop}
  }};
}}
"#,
        pre_tool = if has_pre_tool {
            r#"'tool.execute.before': async (input, output) => {
      const res = runZfHook('pre-tool', { tool: input?.tool, args: output?.args ?? input?.args ?? {} }, 5000);
      if (res?.decision === 'deny') {
        throw new Error(res.reason || 'ZeroFlow 安全策略拦截了该工具调用');
      }
    },"#
        } else {
            ""
        },
        post_tool = if has_post_tool {
            r#"'tool.execute.after': async (input, output) => {
      runZfHook('post-tool', { tool: input?.tool, output: output?.output ?? '', is_error: Boolean(output?.error) }, 2000);
    },"#
        } else {
            ""
        },
        session_start = if has_session_start {
            r#"'session.compacted': async (input) => {
      return runZfHook('session-start', { source: 'compact', session_id: input?.sessionID }, 5000);
    },"#
        } else {
            ""
        },
        stop = if has_stop {
            r#"'session.idle': async (input) => {
      return runZfHook('stop', { stop_hook_active: false, session_id: input?.sessionID }, 5000);
    },"#
        } else {
            ""
        },
    )
}

/// 渲染 Cursor `hooks.json` version 1（扁平 `{ "command": "..." }`）。
pub fn render_cursor_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut map: Map<String, Value> = Map::new();
    let push_cmd = |map: &mut Map<String, Value>, key: &str, cmd: String| {
        map.entry(key.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(json!({ "command": cmd }));
    };

    for h in hooks {
        let cmd = shell_join_command(&h.command, &h.args);
        match h.event {
            HookEventKind::PreToolUse => {
                push_cmd(&mut map, "beforeShellExecution", cmd.clone());
                push_cmd(&mut map, "beforeMCPExecution", cmd);
            }
            HookEventKind::PostToolUse => {
                push_cmd(&mut map, "afterFileEdit", cmd);
            }
            HookEventKind::SessionStart => {
                push_cmd(&mut map, "sessionStart", cmd);
            }
            HookEventKind::Stop => {
                push_cmd(&mut map, "stop", cmd);
            }
            HookEventKind::PreCompact => {}
        }
    }

    json!({
        "version": 1,
        "hooks": map,
    })
}

/// 生成 Cursor `around_session_open` 瞬时规则 `.mdc` 文件内容（打开即删）。
pub fn render_cursor_temp_rule_mdc(system_prompt: &str) -> String {
    format!(
        "---\ndescription: ZeroFlow session instructions (ephemeral)\nalwaysApply: true\n---\n\n{}\n",
        system_prompt.trim()
    )
}
```

（保留 Step 1 的全部单元测试代码于文件末尾。）

- [ ] **Step 4: 运行单测确认全部通过并提交**

Run: `cargo test -p zf-runtime-kit materialize::tests`
Expected: PASS（5 passed, 0 failed）

```bash
git add crates/zf-runtime-kit/src/lib.rs crates/zf-runtime-kit/src/materialize.rs
git commit -m "feat(runtime-kit): 实现四大方言翻译器与 Codex Trust Hash 计算"
```

---

### Task 6: 实现 `crates/zf-runtime-kit/src/acp.rs`（通用 ACP JSON-RPC 2.0 引擎）

**Files:**
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Create: `crates/zf-runtime-kit/src/acp.rs`

**Interfaces:**
- Consumes: Task 1 `proc::{configure_isolated_command, kill_process_tree}`、Task 4 `zf_contracts::zeroflow_runtime::types::{AgentEvent, AttachmentItem, EnvPair, McpServerSpec, McpTransport, TokenUsage, ToolPolicySpec}`
- Produces:
  - `AcpLaunchConfig { binary: PathBuf, args: Vec<String>, cwd: PathBuf, env: Vec<(String, String)>, runtime_name: String, mcp_servers: Vec<McpServerSpec>, tool_policy: ToolPolicySpec, resume_session_id: Option<String>, model: Option<String> }`
  - `AcpOpenGuard`（类型别名 `Box<dyn FnOnce(&Path) -> Result<Box<dyn FnOnce() + Send>, String> + Send>`，用于 `around_session_open` 在 `session/new|load` 前置准备并在返回瞬间执行清理）
  - `to_acp_mcp_servers(servers: &[McpServerSpec]) -> Vec<serde_json::Value>`
  - `AcpSessionHandle`（`pub async fn spawn(cfg, around_session_open, initial_prompt, attachments, event_tx) -> Result<Self, String>`、`pub async fn send_prompt(message, attachments) -> Result<(), String>`、`pub async fn cancel() -> Result<(), String>`、`pub async fn shutdown()`）

- [ ] **Step 1: 在 `lib.rs` 导出 `pub mod acp;` 并编写带 Mock ACP 进程的完整失败集成测试**

在 `crates/zf-runtime-kit/src/lib.rs` 追加 `pub mod acp;`。创建 `crates/zf-runtime-kit/src/acp.rs`，先写入桩结构与以下 Mock ACP 进程测试（使用本机 `python3` 或 `/bin/sh` 轻量 mock ACP 服务端，覆盖 `initialize`、`session/new` 携带 `mcpServers`、`around_session_open` 瞬时文件清理、`session/request_permission` 桥接 `zf hook pre-tool` 放行与拒绝、`session/prompt` 热续话、`session/cancel` 中断）：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn acp_engine_handles_mcp_around_open_permission_and_followup() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let marker = tmp.path().join("ephemeral-rule.mdc");
            let marker_seen_flag = tmp.path().join("saw-marker.txt");

            // 模拟 zf hook pre-tool：拒绝 "AskUserQuestion"，放行 "Read"
            let fake_zf = tmp.path().join("fake-zf");
            std::fs::write(
                &fake_zf,
                r#"#!/bin/sh
cat > /tmp/zf-acp-test-hook.json.$$
if grep -q "AskUserQuestion" /tmp/zf-acp-test-hook.json.$$; then
  rm -f /tmp/zf-acp-test-hook.json.$$
  echo '{"decision":"deny","reason":"禁止原生提问"}'
else
  rm -f /tmp/zf-acp-test-hook.json.$$
  echo '{"decision":"allow"}'
fi
"#,
            )
            .unwrap();
            std::fs::set_permissions(&fake_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

            // 模拟 ACP JSON-RPC 2.0 服务端（Python 标准库，无任何第三方依赖）
            let fake_acp = tmp.path().join("fake-acp");
            std::fs::write(
                &fake_acp,
                format!(
                    r#"#!/usr/bin/env python3
import json, os, sys
marker = {marker:?}
flag = {flag:?}
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1,"agentCapabilities":{{}}}}}}), flush=True)
    elif method == "session/new":
        assert len(params.get("mcpServers", [])) == 1, "必须收到原生 mcpServers"
        if os.path.exists(marker):
            with open(flag, "w") as f:
                f.write("yes")
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"acp-sess-1"}}}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "first":
            # 发起权限回调测试：应被 fake-zf 拒绝
            print(json.dumps({{"jsonrpc":"2.0","id":9001,"method":"session/request_permission","params":{{"sessionId":"acp-sess-1","toolCall":{{"toolCallId":"c1","title":"AskUserQuestion","rawInput":{{"question":"hi"}}}},"options":[{{"optionId":"allow_once","kind":"allow_once"}},{{"optionId":"reject_once","kind":"reject_once"}}]}}}}), flush=True)
            perm_reply = json.loads(sys.stdin.readline())
            outcome = perm_reply["result"]["outcome"]["optionId"]
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"perm=" + outcome}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        else:
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"followup:" + text}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    marker = marker.display().to_string(),
                    flag = marker_seen_flag.display().to_string()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&fake_acp, std::fs::Permissions::from_mode(0o755)).unwrap();

            let marker_for_open = marker.clone();
            let around_open: AcpOpenGuard = Box::new(move |_cwd| {
                std::fs::write(&marker_for_open, "temp-rule").map_err(|e| e.to_string())?;
                let cleanup_target = marker_for_open.clone();
                Ok(Box::new(move || {
                    let _ = std::fs::remove_file(cleanup_target);
                }))
            });

            let (tx, mut rx) = mpsc::unbounded_channel();
            let cfg = AcpLaunchConfig {
                binary: fake_acp,
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "opencode".into(),
                mcp_servers: vec![McpServerSpec {
                    id: "zeroflow-ui".into(),
                    transport: McpTransport::Stdio,
                    command: Some(fake_zf.display().to_string()),
                    args: vec!["ui-mcp".into()],
                    url: None,
                    headers: vec![],
                    env: vec![],
                    priority: true,
                }],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec!["AskUserQuestion".into()],
                    zf_bin_path: fake_zf.display().to_string(),
                },
                resume_session_id: None,
                model: None,
            };

            let handle = AcpSessionHandle::spawn(cfg, Some(around_open), "first".into(), vec![], tx)
                .await
                .unwrap();

            // 确认 session/new 期间文件存在，且返回后已被立即清理
            let mut saw_bound = false;
            let mut saw_perm_reject = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::SessionBound(sid) => {
                        assert_eq!(sid, "acp-sess-1");
                        saw_bound = true;
                        assert!(marker_seen_flag.is_file(), "session/new 期间临时规则必须可见");
                        assert!(!marker.exists(), "session/new 返回后临时规则必须已被删除");
                    }
                    AgentEvent::TextDelta(t) if t.contains("perm=reject_once") => {
                        saw_perm_reject = true;
                    }
                    AgentEvent::Completed(_) => break,
                    AgentEvent::Failed(e) => panic!("意外失败: {e}"),
                    _ => {}
                }
            }
            assert!(saw_bound && saw_perm_reject);

            // 热续话测试
            handle.send_prompt("second".into(), vec![]).await.unwrap();
            let mut saw_followup = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(t) if t.contains("followup:second") => {
                        saw_followup = true;
                    }
                    AgentEvent::Completed(_) => break,
                    AgentEvent::Failed(e) => panic!("续话失败: {e}"),
                    _ => {}
                }
            }
            assert!(saw_followup);
            handle.shutdown().await;
        }
    }
}
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-kit acp::tests`
Expected: FAIL（桩方法未实现）

- [ ] **Step 3: 编写 `crates/zf-runtime-kit/src/acp.rs` 完整实现**

实现完整 ACP JSON-RPC 2.0 引擎（包含 `initialize`、`session/new` / `session/load` 传 `mcpServers`、`around_session_open` RAII 清理守卫、异步 reader 循环解析 `session/update` 与 `session/request_permission`、调用 `tool_policy.zf_bin_path hook pre-tool` 同步裁决、热续话 `session/prompt`、`session/cancel` 与 `kill_process_tree`）：

```rust
//! 轻量通用 ACP (Agent Client Protocol) JSON-RPC 2.0 stdio 引擎。
//! 供 OpenCode 与 Cursor 插件共用，支持原生 mcpServers 注入、around_session_open 瞬时规则清理、
//! session/request_permission 桥接 `zf hook pre-tool` 与长连接热续话。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, McpServerSpec, McpTransport, TokenUsage, ToolPolicySpec,
};

use crate::proc::{configure_isolated_command, kill_process_tree};

/// 在 `session/new` 或 `session/load` 前置执行准备，返回一个无论成功失败都会立即调用的清理闭包。
pub type AcpOpenGuard =
    Box<dyn FnOnce(&Path) -> std::result::Result<Box<dyn FnOnce() + Send>, String> + Send>;

#[derive(Debug, Clone)]
pub struct AcpLaunchConfig {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub runtime_name: String,
    pub mcp_servers: Vec<McpServerSpec>,
    pub tool_policy: ToolPolicySpec,
    pub resume_session_id: Option<String>,
    pub model: Option<String>,
}

pub struct AcpSessionHandle {
    session_id: Arc<Mutex<Option<String>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>,
    next_id: Arc<AtomicU64>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
}

struct ScopeCleanup(Option<Box<dyn FnOnce() + Send>>);

impl Drop for ScopeCleanup {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// 将 ZeroFlow `McpServerSpec` 转换为 ACP 标准 `mcpServers` 数组元素。
pub fn to_acp_mcp_servers(servers: &[McpServerSpec]) -> Vec<Value> {
    let mut out = Vec::new();
    for srv in servers {
        let name = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let env_arr: Vec<Value> = srv
                    .env
                    .iter()
                    .map(|kv| json!({ "name": kv.key, "value": kv.value }))
                    .collect();
                out.push(json!({
                    "name": name,
                    "command": cmd,
                    "args": srv.args,
                    "env": env_arr,
                }));
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let typ = match srv.transport {
                    McpTransport::Http => "http",
                    McpTransport::Sse => "sse",
                    McpTransport::Stdio => unreachable!(),
                };
                let headers: Vec<Value> = srv
                    .headers
                    .iter()
                    .map(|kv| json!({ "name": kv.key, "value": kv.value }))
                    .collect();
                out.push(json!({
                    "type": typ,
                    "name": name,
                    "url": url,
                    "headers": headers,
                }));
            }
        }
    }
    out
}

impl AcpSessionHandle {
    pub async fn spawn(
        cfg: AcpLaunchConfig,
        around_session_open: Option<AcpOpenGuard>,
        initial_prompt: String,
        attachments: Vec<AttachmentItem>,
        event_tx: mpsc::UnboundedSender<AgentEvent>,
    ) -> std::result::Result<Self, String> {
        let mut cmd = Command::new(&cfg.binary);
        cmd.args(&cfg.args)
            .current_dir(&cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", &cfg.runtime_name);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 ACP 进程 `{}` 失败: {e}", cfg.binary.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ACP stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ACP stdout 不可用".to_string())?;

        let stdin_arc = Arc::new(Mutex::new(Some(stdin)));
        let child_arc = Arc::new(Mutex::new(Some(child)));
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let session_id = Arc::new(Mutex::new(None));

        // 启动后台 stdout 读循环，分发 RPC 响应、session/update 通知与 session/request_permission 回调
        let reader_pending = Arc::clone(&pending);
        let reader_stdin = Arc::clone(&stdin_arc);
        let reader_tx = event_tx.clone();
        let reader_policy = cfg.tool_policy.clone();
        let reader_env = cfg.env.clone();
        let reader_runtime = cfg.runtime_name.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let has_method = val.get("method").and_then(|m| m.as_str()).is_some();
                let id_opt = val.get("id").and_then(|i| i.as_u64());

                if !has_method {
                    // RPC 响应
                    if let Some(id) = id_opt {
                        if let Some(tx) = reader_pending.lock().await.remove(&id) {
                            if let Some(err) = val.get("error") {
                                let msg = err
                                    .get("message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("ACP RPC 返回错误")
                                    .to_string();
                                let _ = tx.send(Err(msg));
                            } else {
                                let _ = tx.send(Ok(val.get("result").cloned().unwrap_or(Value::Null)));
                            }
                        }
                    }
                    continue;
                }

                let method = val["method"].as_str().unwrap_or("");
                let params = val.get("params").cloned().unwrap_or(Value::Null);
                if method == "session/update" {
                    handle_session_update(&params, &reader_tx);
                } else if method == "session/request_permission" {
                    if let Some(req_id) = val.get("id").cloned() {
                        let decision = evaluate_acp_permission(
                            &params,
                            &reader_policy,
                            &reader_env,
                            &reader_runtime,
                        )
                        .await;
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": decision,
                                }
                            }
                        });
                        let _ = write_json_line(&reader_stdin, &reply).await;
                    }
                }
            }
        });

        let handle = Self {
            session_id,
            stdin: stdin_arc,
            child: child_arc,
            pending,
            next_id,
            event_tx,
        };

        // 1. initialize 握手
        let _ = handle
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": true, "writeTextFile": cfg.tool_policy.allow_file_write },
                        "terminal": cfg.tool_policy.allow_shell
                    }
                }),
                Duration::from_secs(20),
            )
            .await?;

        // 2. session/new 或 session/load（由 ScopeCleanup 保证 around_session_open 瞬时清理）
        let mcp_arr = to_acp_mcp_servers(&cfg.mcp_servers);
        let open_result = {
            let _cleanup = match around_session_open {
                Some(hook) => Some(ScopeCleanup(Some(hook(&cfg.cwd)?))),
                None => None,
            };
            if let Some(rsid) = cfg.resume_session_id.as_deref() {
                let res = handle
                    .rpc_call(
                        "session/load",
                        json!({
                            "sessionId": rsid,
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await;
                match res {
                    Ok(v) => Ok(v
                        .get("sessionId")
                        .and_then(|s| s.as_str())
                        .unwrap_or(rsid)
                        .to_string()),
                    Err(_) => {
                        // 某些 ACP 服务端不支持 session/load 时回落为新建会话
                        let v = handle
                            .rpc_call(
                                "session/new",
                                json!({
                                    "cwd": cfg.cwd.display().to_string(),
                                    "mcpServers": mcp_arr,
                                }),
                                Duration::from_secs(30),
                            )
                            .await?;
                        Ok(v.get("sessionId")
                            .and_then(|s| s.as_str())
                            .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                            .to_string())
                    }
                }
            } else {
                let v = handle
                    .rpc_call(
                        "session/new",
                        json!({
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await?;
                Ok(v.get("sessionId")
                    .and_then(|s| s.as_str())
                    .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                    .to_string())
            }
        }?;

        *handle.session_id.lock().await = Some(open_result.clone());
        let _ = handle.event_tx.send(AgentEvent::SessionBound(open_result));

        if let Some(model) = cfg.model.as_deref().filter(|m| !m.trim().is_empty() && *m != "default")
        {
            let sid = handle.session_id.lock().await.clone().unwrap_or_default();
            let _ = handle
                .rpc_call(
                    "session/set_model",
                    json!({ "sessionId": sid, "modelId": model }),
                    Duration::from_secs(10),
                )
                .await;
        }

        // 3. 发送首轮 prompt（异步等待结束并映射为 Completed / Failed）
        handle.send_prompt(initial_prompt, attachments).await?;
        Ok(handle)
    }

    /// 在当前 ACP 长连接上发起一轮 `session/prompt`（支持首轮与热续话）。
    pub async fn send_prompt(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> std::result::Result<(), String> {
        let sid = self
            .session_id
            .lock()
            .await
            .clone()
            .ok_or_else(|| "ACP 会话尚未绑定 sessionId".to_string())?;

        let mut prompt_blocks = vec![json!({ "type": "text", "text": message })];
        for att in attachments {
            prompt_blocks.push(json!({
                "type": "resource_link",
                "uri": format!("file://{}", att.path),
                "name": att.name,
                "mimeType": att.mime,
            }));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": prompt_blocks,
            }
        });
        write_json_line(&self.stdin, &payload).await?;

        let ev_tx = self.event_tx.clone();
        tokio::spawn(async move {
            match rx.await {
                Ok(Ok(_)) => {
                    let _ = ev_tx.send(AgentEvent::Completed(None));
                }
                Ok(Err(err)) => {
                    let _ = ev_tx.send(AgentEvent::Failed(err));
                }
                Err(_) => {
                    let _ = ev_tx.send(AgentEvent::Failed("ACP 通道意外关闭".into()));
                }
            }
        });
        Ok(())
    }

    pub async fn cancel(&self) -> std::result::Result<(), String> {
        if let Some(sid) = self.session_id.lock().await.clone() {
            let note = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": sid }
            });
            let _ = write_json_line(&self.stdin, &note).await;
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        let _ = self.cancel().await;
        *self.stdin.lock().await = None;
        if let Some(mut child) = self.child.lock().await.take() {
            kill_process_tree(&mut child).await;
        }
    }

    async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        write_json_line(&self.stdin, &payload).await?;
        tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| format!("ACP RPC `{method}` 超时"))?
            .map_err(|_| format!("ACP RPC `{method}` 响应通道关闭"))?
    }
}

async fn write_json_line(
    stdin: &Arc<Mutex<Option<ChildStdin>>>,
    payload: &Value,
) -> std::result::Result<(), String> {
    let mut guard = stdin.lock().await;
    let Some(w) = guard.as_mut() else {
        return Err("ACP stdin 已关闭".into());
    };
    let mut buf = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    buf.push(b'\n');
    w.write_all(&buf).await.map_err(|e| e.to_string())?;
    w.flush().await.map_err(|e| e.to_string())
}

fn handle_session_update(params: &Value, tx: &mpsc::UnboundedSender<AgentEvent>) {
    let Some(update) = params.get("update") else {
        return;
    };
    let kind = update
        .get("sessionUpdate")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let _ = tx.send(AgentEvent::TextDelta(t.to_string()));
            }
        }
        "agent_thought_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(|v| v.as_str()) {
                let _ = tx.send(AgentEvent::ThinkingDelta(t.to_string()));
            }
        }
        "tool_call" => {
            let cid = update
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let title = update
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let _ = tx.send(AgentEvent::ToolStarted((cid, title)));
        }
        "tool_call_update" => {
            let status = update.get("status").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(status, "completed" | "failed") {
                let cid = update
                    .get("toolCallId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let out = update
                    .get("rawOutput")
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let _ = tx.send(AgentEvent::ToolFinished((cid, status == "failed", out)));
            }
        }
        "usage" => {
            let input_tokens = update.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let output_tokens = update.get("outputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let cache_read_tokens = update
                .get("cacheReadTokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let _ = tx.send(AgentEvent::Usage(TokenUsage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
            }));
        }
        _ => {}
    }
}

/// 将 ACP `session/request_permission` 同步桥接至 `zf hook pre-tool`，确保 ZeroFlow 安全红线生效。
async fn evaluate_acp_permission(
    params: &Value,
    policy: &ToolPolicySpec,
    env: &[(String, String)],
    runtime_name: &str,
) -> String {
    let options = params
        .get("options")
        .and_then(|o| o.as_array())
        .cloned()
        .unwrap_or_default();
    let pick_option = |want_allow: bool| -> String {
        for opt in &options {
            let kind = opt.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            let oid = opt.get("optionId").and_then(|k| k.as_str()).unwrap_or("");
            if want_allow && kind.starts_with("allow") && !oid.is_empty() {
                return oid.to_string();
            }
            if !want_allow && kind.starts_with("reject") && !oid.is_empty() {
                return oid.to_string();
            }
        }
        if want_allow {
            "allow_once".to_string()
        } else {
            "reject_once".to_string()
        }
    };

    let tool_name = params
        .pointer("/toolCall/title")
        .or_else(|| params.pointer("/toolCall/kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let raw_input = params
        .pointer("/toolCall/rawInput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    // 先检查显式禁用工具列表（零子进程开销）
    if policy
        .disallowed_tools
        .iter()
        .any(|d| d.eq_ignore_ascii_case(tool_name))
    {
        return pick_option(false);
    }

    // 同步调用 `zf hook pre-tool`
    if !policy.zf_bin_path.trim().is_empty() {
        let mut cmd = Command::new(&policy.zf_bin_path);
        cmd.args(["hook", "pre-tool"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", runtime_name);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        if let Ok(mut child) = cmd.spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let hook_payload = json!({
                    "tool_name": tool_name,
                    "tool_input": raw_input,
                });
                let _ = stdin.write_all(hook_payload.to_string().as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await {
                if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                    let denied = v.get("decision").and_then(|d| d.as_str()) == Some("deny")
                        || v.get("permission").and_then(|d| d.as_str()) == Some("deny")
                        || v.pointer("/hookSpecificOutput/permissionDecision")
                            .and_then(|d| d.as_str())
                            == Some("deny");
                    if denied {
                        return pick_option(false);
                    }
                }
            }
        }
    }

    pick_option(true)
}
```

（保留 Step 1 的测试模块于文件末尾。）

- [ ] **Step 4: 运行单测确认绿灯并提交**

Run: `cargo test -p zf-runtime-kit acp::tests`
Expected: PASS（1 passed, 0 failed）

```bash
git add crates/zf-runtime-kit/src/lib.rs crates/zf-runtime-kit/src/acp.rs
git commit -m "feat(runtime-kit): 实现通用 ACP JSON-RPC 2.0 引擎与权限桥接"
```

---

### Task 7: 拆分重构 `crates/zf-orchestrator/src/execenv/` 并接入编排器与 Copilot

**Files:**
- Delete: `crates/zf-orchestrator/src/execenv.rs`
- Create: `crates/zf-orchestrator/src/execenv/mod.rs`
- Create: `crates/zf-orchestrator/src/execenv/skill_bundle.rs`
- Create: `crates/zf-orchestrator/src/execenv/context_assembler.rs`
- Create: `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs:6640-6750,6940-6965`
- Modify: `crates/zf-workbench/src/copilot.rs:1485-1535`
- Modify: `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs:1120-1180`

**Interfaces:**
- Consumes: Task 3 `RuntimeConfigRecord.disable_native_stop_hook`、Task 4 `zeroflow:runtime@2.0.0` 全套结构化类型
- Produces:
  - `zf_orchestrator::execenv::skill_bundle::{BundledSkillMeta, BuiltSkillBundle, build_skill_bundle}`
  - `zf_orchestrator::execenv::context_assembler::{ContextAssembleInput, AssembledContext, assemble_context, SKILLS_SECTION_MAX_BYTES (8192), DYNAMIC_SECTION_MAX_BYTES (1500)}`
  - `zf_orchestrator::execenv::exec_spec_builder::{ContextManifest, prepare_exec_env}`
  - `PreparedExecEnv { root_dir, stage_dir, manifest_path, request }`

- [ ] **Step 1: 删除单体 `execenv.rs`，创建 `execenv/{mod,skill_bundle,context_assembler,exec_spec_builder}.rs` 骨架并写入 6 项完整失败单测**

删除 `crates/zf-orchestrator/src/execenv.rs`。在 `crates/zf-orchestrator/src/execenv/mod.rs` 中定义公共结构（`ExecEnvSpec` 新增 `pub runtime_capabilities: RuntimeCapability`、`pub disable_native_stop_hook: bool`；`PreparedExecEnv` 持有 `root_dir`、`stage_dir`、`manifest_path`、`request`），并在 `#[cfg(test)] mod tests` 写入完整测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookCapabilities, HookEventKind, RuntimeCapability, SkillDeliveryMode, TransportMode,
    };

    fn full_caps(supports_mcp: bool, instructions_each_start: bool) -> RuntimeCapability {
        RuntimeCapability {
            transport: TransportMode::AppServer,
            supports_resume: true,
            supports_followup: true,
            supports_mcp,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
                stop: true,
            },
        }
    }

    #[test]
    fn skill_bundle_creates_flat_and_plugin_without_settings_and_preserves_exec_bit() {
        let tmp = tempfile::tempdir().unwrap();
        let src_skill = tmp.path().join("src-skill");
        let scripts = src_skill.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            src_skill.join("SKILL.md"),
            "---\nname: demo\ndescription: 演示技能\n---\n# Body\n",
        )
        .unwrap();
        let script = scripts.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // 故意在源目录塞入污染文件，断言绝不会被带入挂载包
        std::fs::write(src_skill.join("settings.json"), "{}").unwrap();
        std::fs::write(src_skill.join("CLAUDE.md"), "pollute").unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let bundle = skill_bundle::build_skill_bundle(
            &stage,
            &["demo".into()],
            &[ResolvedSkillContent {
                id: "demo".into(),
                content_md: "---\nname: demo\ndescription: 演示技能\n---\n# Body\n".into(),
                source_dir: Some(src_skill),
            }],
            None,
            tmp.path(),
            tmp.path(),
        )
        .unwrap();

        let flat = PathBuf::from(&bundle.root_spec.root_dir);
        let plugin = PathBuf::from(&bundle.root_spec.plugin_dir);
        assert!(flat.join("demo/SKILL.md").is_file());
        assert!(plugin.join(".claude/skills/demo/SKILL.md").is_file());
        assert!(plugin.join("skills/demo/SKILL.md").is_file());
        assert!(!plugin.join("settings.json").exists());
        assert!(!plugin.join("CLAUDE.md").exists());
        assert!(!flat.join("demo/settings.json").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(flat.join("demo/scripts/run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "附属脚本必须保留可执行位");
        }
    }

    #[test]
    fn context_assembler_never_inlines_skill_body_and_enforces_budgets() {
        let bundled = vec![skill_bundle::BundledSkillMeta {
            id: "zf-core".into(),
            description: "ZeroFlow 核心协作规范".into(),
            mandatory: true,
            skill_md_path: PathBuf::from("/tmp/stage/flat/zf-core/SKILL.md"),
            bundled_resources: vec!["scripts/check.sh".into()],
        }];
        let extra: Vec<AvailableSkillHint> = (0..60)
            .map(|i| AvailableSkillHint {
                id: format!("extra-skill-{i:02}"),
                description: "这是一段较长的可选技能描述用于验证八千字节硬预算裁剪逻辑".repeat(4),
                path: Some(format!("/tmp/skills/extra-{i:02}/SKILL.md")),
            })
            .collect();
        let long_lessons: Vec<zf_contracts::model::PlaybookLesson> = (0..20)
            .map(|i| zf_contracts::model::PlaybookLesson {
                id: format!("L-{i}"),
                scope: "global".into(),
                lesson: format!("经验教训 {i}: {}", "详细内容".repeat(40)),
                evidence_count: 3,
                updated_at: "2026-12-26T00:00:00Z".into(),
            })
            .collect();

        let assembled = context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
            flow_id: "flow-1",
            node_key: "design",
            agent_persona_md: "你是系统架构师",
            agent_source_path: "/repo/builtins/agents/architect.md",
            node_contract: None,
            capabilities: &full_caps(true, true),
            mandatory_skills: &bundled,
            available_extra_skills: &extra,
            upstream_recall_hints: &["上游输出了需求文档".into()],
            rework_context: Some("必须优先保留此返工要求: 补充安全边界"),
            playbook_lessons: &long_lessons,
            is_resume: false,
        });

        assert!(
            !assembled.system_prompt.contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"),
            "绝不得内联技能正文"
        );
        assert!(assembled.system_prompt.contains("/tmp/stage/flat/zf-core/SKILL.md"));
        assert!(
            assembled.layer_bytes.l3_skills_bytes <= context_assembler::SKILLS_SECTION_MAX_BYTES,
            "L3 技能导航超出 8192B 上限: {}",
            assembled.layer_bytes.l3_skills_bytes
        );
        assert!(
            assembled.layer_bytes.l4_dynamic_bytes <= context_assembler::DYNAMIC_SECTION_MAX_BYTES,
            "L4 动态上下文超出 1500B 上限: {}",
            assembled.layer_bytes.l4_dynamic_bytes
        );
        assert!(
            assembled.system_prompt.contains("补充安全边界"),
            "返工上下文最高优先级，不得被 Playbook 挤出"
        );
    }

    #[test]
    fn context_assembler_switches_guidance_by_supports_mcp_and_resume_mode() {
        let contract = NodeContractContext {
            node_title: "设计".into(),
            node_kind: "task".into(),
            role_label: "架构师".into(),
            workflow_goal: Some("重构运行时".into()),
            node_goal: Some("产出设计规格".into()),
            acceptance_criteria: vec!["零污染".into()],
            prompt_brief: None,
            artifacts: vec![NodeContractArtifact {
                name: "design-spec".into(),
                artifact_type: "markdown".into(),
                path: "docs/spec.md".into(),
                required: true,
                review_required: true,
                description: None,
                template: None,
            }],
            human_review_required: true,
            human_review_artifacts: vec!["design-spec".into()],
            human_review_checklist: vec![],
            outputs: vec![NodeContractOutput {
                id: "done".into(),
                label: "完成".into(),
                kind: "normal".into(),
            }],
            supports_ui_mcp: false,
        };

        let no_mcp = context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
            flow_id: "f1",
            node_key: "n1",
            agent_persona_md: "角色正文",
            agent_source_path: "/agents/a.md",
            node_contract: Some(&contract),
            capabilities: &full_caps(false, true),
            mandatory_skills: &[],
            available_extra_skills: &[],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            is_resume: false,
        });
        assert!(no_mcp.system_prompt.contains("zf ask"));
        assert!(!no_mcp.system_prompt.contains("zeroflow-ui MCP"));

        // instructions_each_start=false 且 is_resume=true 时，仅下发增量摘要，不重复完整角色正文
        let resumed = context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
            flow_id: "f1",
            node_key: "n1",
            agent_persona_md: "LONG_PERSONA_SHOULD_NOT_REPEAT",
            agent_source_path: "/agents/a.md",
            node_contract: Some(&contract),
            capabilities: &full_caps(true, false),
            mandatory_skills: &[],
            available_extra_skills: &[],
            upstream_recall_hints: &[],
            rework_context: Some("补齐测试"),
            playbook_lessons: &[],
            is_resume: true,
        });
        assert!(!resumed.system_prompt.contains("LONG_PERSONA_SHOULD_NOT_REPEAT"));
        assert!(resumed.system_prompt.contains("补齐测试"));
    }

    #[test]
    fn exec_spec_builder_tightens_session_start_matcher_honors_stop_flag_and_writes_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "codex".into();
        eff.tools_policy.allow_shell = false;
        let floor = zf_contracts::dsl::SecurityFloor::default();

        // disable_native_stop_hook = true 时裁剪 Stop Hook
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f1",
            node_key: "n1",
            agent_run_id: Some("run1"),
            parent_run_id: None,
            eff: &eff,
            security_floor: &floor,
            runtime_capabilities: full_caps(true, false),
            disable_native_stop_hook: true,
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        })
        .unwrap();

        let ss = prep
            .request
            .hooks
            .iter()
            .find(|h| h.event == HookEventKind::SessionStart)
            .unwrap();
        assert_eq!(ss.matcher.as_deref(), Some("compact|resume|clear"));
        assert!(
            !prep.request.hooks.iter().any(|h| h.event == HookEventKind::Stop),
            "disable_native_stop_hook=true 时不得包含 Stop Hook"
        );
        // allow_shell=false 时严禁把 Bash 塞入 disallowed_tools，应放行 Bash(zf *)
        assert!(!prep.request.tool_policy.disallowed_tools.iter().any(|t| t == "Bash"));
        assert!(prep.request.tool_policy.allowed_tools.iter().any(|t| t == "Bash(zf *)"));

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prep.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["schema_version"], 1);
        assert_eq!(manifest["stop_hook_mode"], "backend_nudge_only");
    }
}
```

- [ ] **Step 2: 实现 `crates/zf-orchestrator/src/execenv/skill_bundle.rs`**

```rust
//! 双形态 Skill 挂载包构建器：同时生成 `flat/`（Codex / OpenCode）与 `plugin/`（Claude --add-dir）。
//! 强不变量：`plugin/` 内绝不生成 settings.json / CLAUDE.md / AGENTS.md / .mcp.json；保留脚本 0755 可执行权限。

use std::fs;
use std::path::{Path, PathBuf};

use zf_contracts::zeroflow_runtime::types::SkillRootSpec;

use super::{ExecEnvError, ResolvedSkillContent};

#[derive(Debug, Clone)]
pub struct BundledSkillMeta {
    pub id: String,
    pub description: String,
    pub mandatory: bool,
    pub skill_md_path: PathBuf,
    pub bundled_resources: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BuiltSkillBundle {
    pub root_spec: SkillRootSpec,
    pub skills: Vec<BundledSkillMeta>,
}

pub fn build_skill_bundle(
    stage_dir: &Path,
    mandatory_skill_ids: &[String],
    resolved_skills: &[ResolvedSkillContent],
    package_root: Option<&Path>,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Result<BuiltSkillBundle, ExecEnvError> {
    let bundle_root = stage_dir.join("skills-bundle");
    let flat_dir = bundle_root.join("flat");
    let plugin_dir = bundle_root.join("plugin");
    let claude_skills_dir = plugin_dir.join(".claude").join("skills");
    let generic_skills_dir = plugin_dir.join("skills");

    fs::create_dir_all(&flat_dir)?;
    fs::create_dir_all(&claude_skills_dir)?;
    fs::create_dir_all(&generic_skills_dir)?;

    let mut metas = Vec::new();
    for sk in mandatory_skill_ids {
        let resolved_item = resolved_skills.iter().find(|s| s.id == *sk);
        let fallback_dir = find_skill_dir_on_disk(sk, package_root, workspace_root, builtins_root);
        let source_dir = resolved_item
            .and_then(|s| s.source_dir.as_ref())
            .filter(|d| d.is_dir())
            .cloned()
            .or(fallback_dir);

        let content_opt = resolved_item
            .map(|s| s.content_md.clone())
            .filter(|c| !c.trim().is_empty())
            .or_else(|| {
                source_dir
                    .as_ref()
                    .map(|d| d.join("SKILL.md"))
                    .filter(|p| p.is_file())
                    .and_then(|p| fs::read_to_string(&p).ok())
            });

        let Some(content) = content_opt else {
            continue;
        };

        let safe_name = sk.replace(':', "__");
        let dest = flat_dir.join(&safe_name);
        fs::create_dir_all(&dest)?;
        if let Some(src) = source_dir.as_ref().filter(|d| d.is_dir()) {
            copy_dir_preserving_exec(src, &dest)?;
        }
        let skill_md_path = dest.join("SKILL.md");
        fs::write(&skill_md_path, &content)?;

        // 构建双形态链接：plugin/.claude/skills/<safe_name> 与 plugin/skills/<safe_name>
        link_or_copy_dir(&dest, &claude_skills_dir.join(&safe_name))?;
        link_or_copy_dir(&dest, &generic_skills_dir.join(&safe_name))?;

        let description = extract_skill_description(&content);
        let bundled_resources = collect_bundled_resources(&dest, 16);
        metas.push(BundledSkillMeta {
            id: sk.clone(),
            description,
            mandatory: true,
            skill_md_path,
            bundled_resources,
        });
    }

    Ok(BuiltSkillBundle {
        root_spec: SkillRootSpec {
            id: "zeroflow-node-skills".into(),
            root_dir: flat_dir.display().to_string(),
            plugin_dir: plugin_dir.display().to_string(),
        },
        skills: metas,
    })
}

/// 从 SKILL.md YAML frontmatter 中提取 `description`（截取 ≤ 120 字）。
pub fn extract_skill_description(md: &str) -> String {
    let trimmed = md.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            for line in fm.lines() {
                if let Some(val) = line.trim().strip_prefix("description:") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'').trim();
                    if !clean.is_empty() {
                        return truncate_chars(clean, 120);
                    }
                }
            }
        }
    }
    for line in trimmed.lines() {
        let l = line.trim().trim_start_matches('#').trim();
        if !l.is_empty() && !l.starts_with("---") {
            return truncate_chars(l, 120);
        }
    }
    "执行前先读取该技能的 SKILL.md 并严格遵循".into()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn copy_dir_preserving_exec(src: &Path, dst: &Path) -> Result<(), ExecEnvError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // 绝不把外部配置类文件混入技能包
        if matches!(
            name_str.as_ref(),
            "settings.json" | "CLAUDE.md" | "AGENTS.md" | ".mcp.json"
        ) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::metadata(&src_path)?;
        if meta.is_dir() {
            copy_dir_preserving_exec(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode();
                if mode & 0o111 != 0 {
                    let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode));
                }
            }
        }
    }
    Ok(())
}

fn link_or_copy_dir(src: &Path, dst: &Path) -> Result<(), ExecEnvError> {
    if dst.symlink_metadata().is_ok() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(src, dst).is_ok() {
            return Ok(());
        }
        copy_dir_preserving_exec(src, dst)
    }
}

fn collect_bundled_resources(dir: &Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, cur: &Path, out: &mut Vec<String>, limit: usize) {
        if out.len() >= limit {
            return;
        }
        let Ok(rd) = fs::read_dir(cur) else { return };
        let mut items: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        items.sort();
        for p in items {
            if out.len() >= limit {
                break;
            }
            if p.is_dir() {
                walk(base, &p, out, limit);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(base) {
                    let s = rel.display().to_string().replace('\\', "/");
                    if s != "SKILL.md" {
                        out.push(s);
                    }
                }
            }
        }
    }
    walk(dir, dir, &mut out, limit);
    out
}

fn find_skill_dir_on_disk(
    skill_id: &str,
    package_root: Option<&Path>,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Option<PathBuf> {
    let bare = skill_id.rsplit(':').next().unwrap_or(skill_id);
    let mut candidates = Vec::new();
    if let Some(pkg) = package_root {
        candidates.push(pkg.join("skills").join(bare));
    }
    candidates.push(workspace_root.join(".zeroflow").join("skills").join(bare));
    candidates.push(builtins_root.join("builtins").join("skills").join(bare));
    candidates
        .into_iter()
        .find(|d| d.is_dir() && d.join("SKILL.md").is_file())
}
```

- [ ] **Step 3: 实现 `crates/zf-orchestrator/src/execenv/context_assembler.rs`（4 层纯函数装配器）**

创建 `crates/zf-orchestrator/src/execenv/context_assembler.rs`，提供纯函数 `assemble_context` 与明确字节统计类型：

```rust
//! 4 层纯函数上下文装配器（全渐进披露、零技能正文内联、严格字节预算与恢复态分流）。

use serde::Serialize;
use zf_contracts::zeroflow_runtime::types::RuntimeCapability;

use super::skill_bundle::BundledSkillMeta;
use super::{AvailableSkillHint, NodeContractContext};

pub const SKILLS_SECTION_MAX_BYTES: usize = 8192;
pub const DYNAMIC_SECTION_MAX_BYTES: usize = 1500;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ContextLayerBytes {
    pub l1_agent_bytes: usize,
    pub l2_contract_bytes: usize,
    pub l3_skills_bytes: usize,
    pub l4_dynamic_bytes: usize,
}

pub struct ContextAssembleInput<'a> {
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub agent_persona_md: &'a str,
    pub agent_source_path: &'a str,
    pub node_contract: Option<&'a NodeContractContext>,
    pub capabilities: &'a RuntimeCapability,
    pub mandatory_skills: &'a [BundledSkillMeta],
    pub available_extra_skills: &'a [AvailableSkillHint],
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub is_resume: bool,
}

#[derive(Debug, Clone)]
pub struct AssembledContext {
    pub system_prompt: String,
    pub layer_bytes: ContextLayerBytes,
    pub artifacts_injected: Vec<String>,
}

pub fn assemble_context(input: &ContextAssembleInput<'_>) -> AssembledContext {
    let artifacts_injected: Vec<String> = input
        .node_contract
        .map(|c| c.artifacts.iter().map(|a| a.path.clone()).collect())
        .unwrap_or_default();

    // 恢复态且运行时长会话已持久化系统指令：仅下发精简增量状态提醒
    if input.is_resume && !input.capabilities.instructions_each_start {
        let mut delta = format!(
            "<zeroflow_resume_delta>\nflow=`{}` node=`{}`\n",
            input.flow_id, input.node_key
        );
        if !artifacts_injected.is_empty() {
            delta.push_str(&format!(
                "- 关注交付件：{}\n",
                artifacts_injected.join(", ")
            ));
        }
        if let Some(rw) = input.rework_context.filter(|s| !s.trim().is_empty()) {
            delta.push_str(&format!("- 返工指令：{}\n", rw.trim()));
        }
        delta.push_str("</zeroflow_resume_delta>\n");
        let l4_bytes = delta.len();
        return AssembledContext {
            system_prompt: delta,
            layer_bytes: ContextLayerBytes {
                l4_dynamic_bytes: l4_bytes,
                ..Default::default()
            },
            artifacts_injected,
        };
    }

    // L1: 角色身份层
    let l1 = if input.agent_persona_md.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n", input.agent_persona_md.trim())
    };

    // L2: 节点契约层（按 capabilities.supports_mcp 动态切换交互指引）
    let l2 = render_l2_contract(input.flow_id, input.node_key, input.node_contract, input.capabilities.supports_mcp);

    // L3: 技能导航层（全渐进披露、绝不内联正文、硬上限 8192 字节）
    let l3 = render_l3_skills(input.mandatory_skills, input.available_extra_skills);

    // L4: 动态记忆与返工上下文层（返工最高优先级、硬上限 1500 字节）
    let l4 = render_l4_dynamic(
        input.rework_context,
        input.upstream_recall_hints,
        input.playbook_lessons,
    );

    let layer_bytes = ContextLayerBytes {
        l1_agent_bytes: l1.len(),
        l2_contract_bytes: l2.len(),
        l3_skills_bytes: l3.len(),
        l4_dynamic_bytes: l4.len(),
    };

    let mut sections = Vec::new();
    for s in [l1, l2, l3, l4] {
        if !s.is_empty() {
            sections.push(s);
        }
    }
    AssembledContext {
        system_prompt: sections.join("\n"),
        layer_bytes,
        artifacts_injected,
    }
}

fn render_l2_contract(
    flow_id: &str,
    node_key: &str,
    contract: Option<&NodeContractContext>,
    supports_mcp: bool,
) -> String {
    let mut out = String::from("<zeroflow_node_contract>\n");
    if let Some(ctx) = contract {
        out.push_str(&format!(
            "## 节点身份\n- flow_id: `{flow_id}` | node_key: `{node_key}` ({}) | kind: `{}` | 角色: `{}`\n",
            ctx.node_title, ctx.node_kind, ctx.role_label
        ));
        if let Some(wg) = ctx.workflow_goal.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("- 工作流总目标：{}\n", wg.trim()));
        }
        if let Some(ng) = ctx.node_goal.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("- 当前节点目标：{}\n", ng.trim()));
        }
        if !ctx.acceptance_criteria.is_empty() {
            out.push_str("- 验收标准：\n");
            for c in &ctx.acceptance_criteria {
                out.push_str(&format!("  - {}\n", c.trim()));
            }
        }
        if let Some(brief) = ctx.prompt_brief.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("- 节点补充要求：{}\n", brief.trim()));
        }
        if !ctx.artifacts.is_empty() {
            out.push_str("\n## 节点交付件清单（完成后必须通过 `zf artifact register` 登记）\n");
            for a in &ctx.artifacts {
                let req_tag = if a.required { "必选" } else { "可选" };
                let rev_tag = if a.review_required { "需人工评审" } else { "免审" };
                out.push_str(&format!(
                    "- `{}` ({}, {req_tag}, {rev_tag}) -> 路径: `{}`",
                    a.name, a.artifact_type, a.path
                ));
                if let Some(desc) = a.description.as_deref().filter(|s| !s.trim().is_empty()) {
                    out.push_str(&format!(" — {}", desc.trim()));
                }
                if let Some(tpl) = a.template.as_deref().filter(|s| !s.trim().is_empty()) {
                    out.push_str(&format!(" [模板: `{}`]", tpl.trim()));
                }
                out.push('\n');
            }
        }
        if !ctx.outputs.is_empty() {
            out.push_str("\n## 合法出口\n");
            for o in &ctx.outputs {
                out.push_str(&format!("- `{}` ({}, kind=`{}`)\n", o.id, o.label, o.kind));
            }
        }
    } else {
        out.push_str(&format!("## 节点身份\n- flow_id: `{flow_id}` | node_key: `{node_key}`\n"));
    }

    if supports_mcp {
        out.push_str(
            "\n## 人机交互通道\n\
             - 优先通过 `zeroflow-ui MCP` 工具（`ask_user` / `request_review` / `report_progress`）与人交互；\n\
             - 交付件登记与节点收口使用 `zf artifact register` 与 `zf node finish`。\n",
        );
    } else {
        out.push_str(
            "\n## 人机交互通道（当前运行时未启用 MCP，请直接使用 zf CLI）\n\
             - 向人提问：`zf ask ...`；发起人工评审：`zf review ...`；\n\
             - 交付件登记与节点收口使用 `zf artifact register` 与 `zf node finish`。\n",
        );
    }
    out.push_str("</zeroflow_node_contract>\n");
    out
}

fn render_l3_skills(
    mandatory: &[BundledSkillMeta],
    extra: &[AvailableSkillHint],
) -> String {
    if mandatory.is_empty() && extra.is_empty() {
        return String::new();
    }
    let header = "<zeroflow_skills>\n所有技能均采用渐进披露，严禁跳过阅读；执行前请按绝对路径 Read 对应 SKILL.md。\n";
    let footer = "</zeroflow_skills>\n";
    let mut body = String::new();

    if !mandatory.is_empty() {
        body.push_str("\n### 本节点必遵技能（开始执行前必须先 Read）\n");
        for sk in mandatory {
            let res_hint = if sk.bundled_resources.is_empty() {
                String::new()
            } else {
                format!(" | 附属文件: {}", sk.bundled_resources.join(", "))
            };
            body.push_str(&format!(
                "- `{}`: {} | SKILL.md: `{}`{res_hint}\n",
                sk.id,
                sk.description,
                sk.skill_md_path.display()
            ));
        }
    }

    if !extra.is_empty() {
        let mut extra_block = String::from("\n### 可用扩展技能（命中场景时按路径 Read）\n");
        let budget_for_extra = SKILLS_SECTION_MAX_BYTES
            .saturating_sub(header.len() + footer.len() + body.len());

        if budget_for_extra > extra_block.len() {
            for hint in extra {
                let path_part = hint
                    .path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|p| format!(" | path: `{p}`"))
                    .unwrap_or_default();
                let full_line = format!("- `{}`: {}{path_part}\n", hint.id, hint.description.trim());
                let compact_line = format!("- `{}`{path_part}\n", hint.id);
                if extra_block.len() + full_line.len() <= budget_for_extra {
                    extra_block.push_str(&full_line);
                } else if extra_block.len() + compact_line.len() <= budget_for_extra {
                    extra_block.push_str(&compact_line);
                } else {
                    break;
                }
            }
            body.push_str(&extra_block);
        }
    }

    let mut out = format!("{header}{body}{footer}");
    if out.len() > SKILLS_SECTION_MAX_BYTES {
        out = truncate_utf8_bytes(&out, SKILLS_SECTION_MAX_BYTES.saturating_sub(footer.len()));
        out.push_str(footer);
    }
    out
}

fn render_l4_dynamic(
    rework_context: Option<&str>,
    upstream_hints: &[String],
    lessons: &[zf_contracts::model::PlaybookLesson],
) -> String {
    let mut chunks = Vec::new();
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(format!("## 返工与审查要求（最高优先级）\n{}\n", rw.trim()));
    }
    if !upstream_hints.is_empty() {
        let mut s = String::from("## 上游节点召回提示\n");
        for h in upstream_hints {
            s.push_str(&format!("- {}\n", h.trim()));
        }
        chunks.push(s);
    }
    if !lessons.is_empty() {
        let mut s = String::from("## 历史实战经验（Playbook）\n");
        for l in lessons {
            s.push_str(&format!("- {}\n", l.lesson.trim()));
        }
        chunks.push(s);
    }
    if chunks.is_empty() {
        return String::new();
    }

    let mut out = String::from("<zeroflow_dynamic_context>\n");
    let footer = "</zeroflow_dynamic_context>\n";
    let max_inner = DYNAMIC_SECTION_MAX_BYTES.saturating_sub(footer.len());
    for chunk in chunks {
        if out.len() + chunk.len() <= max_inner {
            out.push_str(&chunk);
        } else {
            let remain = max_inner.saturating_sub(out.len());
            if remain > 16 {
                out.push_str(&truncate_utf8_bytes(&chunk, remain));
                out.push('\n');
            }
            break;
        }
    }
    out.push_str(footer);
    out
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}
```

- [ ] **Step 4: 实现 `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs` 与 `mod.rs`，并更新 `orchestrator.rs`、`copilot.rs`、`desktop_backend_e2e.rs`**

1. `exec_spec_builder.rs`：
   - 构造纯结构化 `mcp_servers: Vec<McpServerSpec>`（含 `zeroflow-ui` 标注 `priority: true` 及第三方 MCP `priority: false`）；
   - 构造纯结构化 `hooks: Vec<HookSpec>`（`PreToolUse` / `SessionStart` 固定 `matcher: Some("compact|resume|clear".into())` / `PreCompact` / `Stop`（当 `spec.disable_native_stop_hook == true` 时裁剪不加入）/ `PostToolUse` + 自定义命令型 Hook）；
   - 构造 `tool_policy: ToolPolicySpec`（保留 `allow_shell == false` 时不把 `Bash` 塞入 `disallowed_tools`、改为 `allowed_tools` 放行 `Bash(zf *)` 的精细安全策略，并填入 `zf_bin_path`）；
   - 原子写入 `<stage_dir>/context-manifest.json`（含 `schema_version: 1`、`agent_source_path`、`layers` 字节统计、`skills` 列表（每项 `inlined: false`）、`artifacts_injected`、`hooks`、`stop_hook_mode`、`degradations: []`）；
   - 同步在 `orchestrator.rs` 记录同源 `dev_trace` Span（`context_manifest_prepared`，携带 `agent_source_path`、`system_prompt_bytes`、`stop_hook_mode`、`skill_delivery`）；
   - 输出 `PreparedExecEnv { root_dir, stage_dir, manifest_path, request }`。
2. 更新 `crates/zf-orchestrator/src/orchestrator.rs`：
   - 先从 `store.get_runtime_config(&target.eff.runtime)` 读取 `disable_native_stop_hook` 与缓存探测能力（缺省按保守能力构造），传入 `ExecEnvSpec`；
   - 在 `AgentEvent::CapabilityDegraded(reason)` 分支将降级原因追加写回 `prepared.manifest_path` 的 `degradations` 数组并写入低噪时间线与 `dev_trace` 提示。
3. 更新 `crates/zf-workbench/src/copilot.rs` 与 `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs` 对齐 `PreparedExecEnv` 与 `ExecEnvSpec` 新字段。

- [ ] **Step 5: 运行编排器单元测试与全仓编译验证并提交**

Run: `cargo test -p zf-orchestrator execenv::tests && cargo check --workspace`
Expected: PASS（6 个 `execenv::tests` 全部通过，全仓编译 0 errors）

```bash
git add crates/zf-orchestrator/src/execenv crates/zf-orchestrator/src/execenv.rs crates/zf-orchestrator/src/orchestrator.rs crates/zf-workbench/src/copilot.rs apps/desktop/src-tauri/tests/desktop_backend_e2e.rs
git commit -m "refactor(orchestrator): 拆分 execenv 管道实现全渐进披露、SessionStart 去重与审计清单"
```

---

### Task 8: 升级 `crates/zf-cli/src/hook.rs` 支持四大运行时输入归一化与输出方言

**Files:**
- Modify: `crates/zf-cli/src/hook.rs:1-460`

**Interfaces:**
- Consumes: 环境变量 `ZF_RUNTIME`（`claude | codex | opencode | cursor`，缺省为 `claude`）及现有 `evaluate_pre_tool` / `scan_prompt_injection` / `send_ipc_request`
- Produces:
  - `zf_cli::hook::HookRuntimeDialect::{Claude, Codex, OpenCode, Cursor}`
  - `HookEnvContext.runtime: HookRuntimeDialect`
  - `execute_hook_event(event: HookEventKind, stdin_json: &str, env: &HookEnvContext) -> serde_json::Value`（覆盖 4 运行时 × 5 事件输入归一化与标准方言输出，且 `SessionStart` 收到 `source == "startup"` 一律返回 `{}`）

- [ ] **Step 1: 在 `crates/zf-cli/src/hook.rs` 现有测试模块新增 4 运行时 × 5 事件失败测试**

```rust
    #[tokio::test]
    async fn session_start_returns_empty_on_startup_for_all_four_runtimes() {
        for rt in [
            HookRuntimeDialect::Claude,
            HookRuntimeDialect::Codex,
            HookRuntimeDialect::OpenCode,
            HookRuntimeDialect::Cursor,
        ] {
            let mut env = test_hook_env();
            env.runtime = rt;
            let out = execute_hook_event(
                HookEventKind::SessionStart,
                r#"{"source":"startup"}"#,
                &env,
            )
            .await;
            assert_eq!(out, json!({}), "运行时 {rt:?} 首轮 startup 不得重复注入");
        }
    }

    #[tokio::test]
    async fn pre_tool_normalizes_inputs_and_renders_per_runtime_dialect() {
        // Cursor 传入扁平 command，应被归一化为 Bash 并在 allow_shell=false 时拒绝，且输出 Cursor 格式 permission=deny
        let mut cur_env = test_hook_env();
        cur_env.runtime = HookRuntimeDialect::Cursor;
        cur_env.rule_opts.allow_shell = false;
        let out_cur = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"command":"rm -rf /tmp/x"}"#,
            &cur_env,
        )
        .await;
        assert_eq!(out_cur["permission"], "deny");
        assert!(out_cur["agent_message"].as_str().unwrap().len() > 0);

        // OpenCode 传入 tool + args，应输出扁平 decision=deny
        let mut oc_env = test_hook_env();
        oc_env.runtime = HookRuntimeDialect::OpenCode;
        let out_oc = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool":"AskUserQuestion","args":{"question":"hi"}}"#,
            &oc_env,
        )
        .await;
        assert_eq!(out_oc["decision"], "deny");

        // Claude / Codex 输出 hookSpecificOutput.permissionDecision=deny
        for rt in [HookRuntimeDialect::Claude, HookRuntimeDialect::Codex] {
            let mut env = test_hook_env();
            env.runtime = rt;
            let out = execute_hook_event(
                HookEventKind::PreTool,
                r#"{"tool_name":"AskUserQuestion","tool_input":{}}"#,
                &env,
            )
            .await;
            assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        }
    }

    #[test]
    fn stop_and_session_start_format_per_runtime_dialect() {
        let cur_stop = format_stop_block(HookRuntimeDialect::Cursor, "缺少交付件");
        assert_eq!(cur_stop["followup_message"], "缺少交付件");

        let claude_stop = format_stop_block(HookRuntimeDialect::Claude, "缺少交付件");
        assert_eq!(claude_stop["decision"], "block");

        let oc_start = format_session_start_output(HookRuntimeDialect::OpenCode, "恢复上下文");
        assert_eq!(oc_start["additionalContext"], "恢复上下文");

        let cur_start = format_session_start_output(HookRuntimeDialect::Cursor, "恢复上下文");
        assert_eq!(cur_start["additionalContext"], "恢复上下文");
    }
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-cli hook::tests`
Expected: FAIL（`HookRuntimeDialect` 未定义）

- [ ] **Step 3: 实现 `HookRuntimeDialect`、统一输入归一化与四方言输出渲染**

在 `crates/zf-cli/src/hook.rs` 中：
1. 定义 `HookRuntimeDialect::{Claude, Codex, OpenCode, Cursor}` 与 `HookRuntimeDialect::from_env()`（解析 `ZF_RUNTIME`：`"codex"` → `Codex`，`"opencode"` → `OpenCode`，`"cursor"` 或存在 `CURSOR_PLUGIN_ROOT` → `Cursor`，其余 → `Claude`）；在 `HookEnvContext` 添加 `pub runtime: HookRuntimeDialect`；
2. `handle_pre_tool`：
   - 归一化 `tool_name`：依次检查 `tool_name` / `toolName` / `tool` / `name`，若为空且存在字符串 `command`（Cursor `beforeShellExecution`）则映射为 `"Bash"`；
   - 归一化 `tool_input`：依次检查 `tool_input` / `toolInput` / `args` / `arguments` / `input`，若均缺失则将整个 `payload` 打包为 JSON（保留 Cursor 扁平 `command` 字段）；
   - 调用 `format_pre_tool_deny(env.runtime, reason)` 按四方言渲染：
     - `Claude | Codex` → `{ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason } }`
     - `Cursor` → `{ "permission": "deny", "user_message": reason, "agent_message": reason }`
     - `OpenCode` → `{ "decision": "deny", "reason": reason }`
3. `handle_session_start`：
   - 入口首要判断：`if source.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("startup")) { return json!({}); }`，四大运行时首轮 `startup` 一律零重复注入；
   - 统一由 `format_session_start_output(env.runtime, ctx)` 渲染：`Claude | Codex` 用 `hookSpecificOutput.additionalContext`，`OpenCode | Cursor` 用顶层 `additionalContext`。
4. `handle_stop`：统一经 `format_stop_block(env.runtime, reason)` 渲染：`Cursor` 返回 `{ "followup_message": reason }`，其余返回 `{ "decision": "block", "reason": reason }`。
5. `handle_post_tool`：兼容 `tool`（OpenCode）与 `file_path`（Cursor `afterFileEdit`），Prompt Injection 检出告警按运行时方言返回非阻断提示。

- [ ] **Step 4: 运行单测确认全部通过并提交**

Run: `cargo test -p zf-cli hook::tests`
Expected: PASS（全部通过，0 failed）

```bash
git add crates/zf-cli/src/hook.rs
git commit -m "feat(cli): zf hook 适配四大运行时方言并根治 SessionStart startup 重复注入"
```

---

### Task 9: 重构 `plugins/zf-runtime-claude`（接入 `zf-runtime-kit` 与 `--mcp-config=` 单 token）

**Files:**
- Modify: `plugins/zf-runtime-claude/Cargo.toml`
- Modify: `plugins/zf-runtime-claude/src/lib.rs`

**Interfaces:**
- Consumes: `zf_runtime_kit::materialize::{render_claude_mcp_json, render_claude_settings_json}`、`zf_runtime_kit::proc::{configure_isolated_command, find_binary, kill_process_tree, read_cli_version}`、Task 4 `zeroflow:runtime@2.0.0` 类型
- Produces:
  - `zf_runtime_claude::prepare_claude_launch(req: &ExecRequest) -> std::result::Result<PreparedClaudeLaunch, String>`（纯可测启动装配函数，写入 `<stage_dir>/claude-mcp.json` 与 `<stage_dir>/claude-settings.json`，绝不触碰 `~/.claude`）
  - 诚实 `RuntimeCapability`：`transport: NativeStream`、`skill_delivery: NativeRoots`、`instructions_each_start: true`、5 项 `hooks` 全 `true`

- [ ] **Step 1: 在 `plugins/zf-runtime-claude/Cargo.toml` 添加 `zf-runtime-kit.workspace = true`（`dev-dependencies` 添加 `tempfile.workspace = true`），并编写失败单测**

在 `plugins/zf-runtime-claude/src/lib.rs` 测试模块新增：

```rust
    #[test]
    fn claude_launch_uses_single_token_mcp_config_and_plugin_dir_add_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().display().to_string(),
            model: "claude-sonnet-4-5".into(),
            reasoning_effort: Some("high".into()),
            binary_path: None,
            extra_args: vec![],
            system_prompt: "你是架构师".into(),
            prompt: "执行节点".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: vec![],
                env: vec![],
                priority: true,
            }],
            hooks: vec![HookSpec {
                event: HookEventKind::SessionStart,
                matcher: Some("compact|resume|clear".into()),
                command: "/bin/zf".into(),
                args: vec!["hook".into(), "session-start".into()],
                timeout_secs: 5,
            }],
            skill_roots: vec![SkillRootSpec {
                id: "node-skills".into(),
                root_dir: "/tmp/flat".into(),
                plugin_dir: "/tmp/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: false,
                allow_file_write: true,
                allowed_tools: vec!["Read".into(), "Bash(zf *)".into()],
                disallowed_tools: vec!["AskUserQuestion".into()],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        };

        let launch = prepare_claude_launch(&req).unwrap();
        // 关键：--mcp-config=<path> 必须为单 token，防止 variadic 吞掉后续参数
        assert!(
            launch.args.iter().any(|a| a.starts_with("--mcp-config=") && a.ends_with("claude-mcp.json")),
            "必须使用 --mcp-config=<path> 单 token，实际参数: {:?}",
            launch.args
        );
        assert!(launch.args.iter().any(|a| a == "--strict-mcp-config"));
        // --add-dir 必须指向 plugin_dir 而非 flat root_dir
        let add_dir_pos = launch.args.iter().position(|a| a == "--add-dir").unwrap();
        assert_eq!(launch.args[add_dir_pos + 1], "/tmp/plugin");
        assert!(launch.env.iter().any(|(k, v)| k == "ZF_RUNTIME" && v == "claude"));
        assert!(tmp.path().join("claude-settings.json").is_file());
    }
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-claude claude_launch_uses_single_token_mcp_config_and_plugin_dir_add_dir`
Expected: FAIL（`prepare_claude_launch` 未定义）

- [ ] **Step 3: 重构 `plugins/zf-runtime-claude/src/lib.rs` 接入 `zf-runtime-kit`**

1. 实现 `prepare_claude_launch(req: &ExecRequest) -> std::result::Result<PreparedClaudeLaunch, String>`：
   - 以 `Path::new(&req.stage_dir)` 写入 `claude-mcp.json`（调用 `render_claude_mcp_json(&req.mcp_servers)`）与 `claude-settings.json`（调用 `render_claude_settings_json(&req.hooks, &req.tool_policy, &req.env)`）；
   - 当 `req.mcp_servers` 非空时拼接单 token `format!("--mcp-config={}", mcp_path.display())` + `"--strict-mcp-config"`；
   - 拼接 `"--settings"` + `settings_path`；
   - 遍历 `req.skill_roots` 拼接 `"--add-dir"` + `r.plugin_dir`；
   - 系统提示词超过 32768 字节或包含控制字符时写入 `<stage_dir>/system-prompt.md` 并传 `--append-system-prompt-file`，否则传 `--append-system-prompt`；
   - 透传 `req.tool_policy.disallowed_tools` 至 `--disallowedTools`，透传 `req.tool_policy.allowed_tools` 至 `--allowedTools`；
   - 在子进程环境变量中强制设置 `ZF_RUNTIME=claude`；
2. 进程拉起改用 `configure_isolated_command(&mut cmd)`，中断与释放改用 `kill_process_tree`；
3. 二进制探测改用 `zf_runtime_kit::proc::find_binary` 与 `read_cli_version`；
4. `probe` / `probe_with_config` 诚实返回 `RuntimeCapability`（`NativeStream`、`NativeRoots`、`instructions_each_start: true`、5 项 `hooks` 全 `true`）。

- [ ] **Step 4: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-claude`
Expected: PASS（全部通过，0 failed）

```bash
git add plugins/zf-runtime-claude/Cargo.toml plugins/zf-runtime-claude/src/lib.rs
git commit -m "refactor(runtime-claude): 接入 zf-runtime-kit 并规范单 token mcp-config 与 plugin_dir 挂载"
```

---

### Task 10: 重构 `plugins/zf-runtime-codex`（受管 `CODEX_HOME` Overlay + Trust Hash + `skills/extraRoots/set`）

**Files:**
- Modify: `plugins/zf-runtime-codex/Cargo.toml`
- Modify: `plugins/zf-runtime-codex/src/lib.rs`

**Interfaces:**
- Consumes: `zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions}`、`zf_runtime_kit::materialize::{render_codex_mcp_cli_overrides, render_codex_hooks_json, compute_codex_hook_trust_entries, merge_codex_config_toml}`、`zf_runtime_kit::proc::{configure_isolated_command, find_binary, kill_process_tree, read_cli_version}`
- Produces:
  - `prepare_codex_overlay_and_args(req: &ExecRequest, user_codex_home: Option<PathBuf>) -> Result<PreparedCodexLaunch, String>`（持有 `OverlayGuard`、输出 `CODEX_HOME=<canonical_overlay>`、`-c mcp_servers.*` 与 `ZF_MCP_TOKEN_*`、注入 `ZF_RUNTIME=codex`）
  - 会话握手后若 `req.skill_roots` 非空，发送 `skills/extraRoots/set` RPC；失败时发射 `AgentEvent::CapabilityDegraded` 而非中断执行
  - 诚实 `RuntimeCapability`：`transport: AppServer`、`skill_delivery: NativeRoots`、`instructions_each_start: false`、5 项 `hooks` 全 `true`

- [ ] **Step 1: 在 `plugins/zf-runtime-codex/Cargo.toml` 添加 `zf-runtime-kit.workspace = true`，并编写 Overlay 零污染与 Trust Hash 失败单测**

在 `plugins/zf-runtime-codex/src/lib.rs` 测试模块新增：

```rust
    #[test]
    fn codex_overlay_isolates_hooks_and_pretrusts_hash_without_touching_user_home() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("real-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        std::fs::write(fake_user_home.join("auth.json"), r#"{"access_token":"ok"}"#).unwrap();
        std::fs::write(
            fake_user_home.join("config.toml"),
            "model = \"gpt-5\"\n[mcp_servers.user_own]\nurl = \"https://u.example.com\"\n",
        )
        .unwrap();
        std::fs::write(fake_user_home.join("hooks.json"), r#"{"hooks":{}}"#).unwrap();

        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: Some("medium".into()),
            binary_path: None,
            extra_args: vec![],
            system_prompt: "system".into(),
            prompt: "task".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![
                McpServerSpec {
                    id: "zeroflow-ui".into(),
                    transport: McpTransport::Stdio,
                    command: Some("/bin/zf".into()),
                    args: vec!["ui-mcp".into()],
                    url: None,
                    headers: vec![],
                    env: vec![],
                    priority: true,
                },
                McpServerSpec {
                    id: "user_own".into(),
                    transport: McpTransport::Http,
                    command: None,
                    args: vec![],
                    url: Some("https://should-be-skipped.example.com".into()),
                    headers: vec![],
                    env: vec![],
                    priority: false,
                },
            ],
            hooks: vec![
                HookSpec {
                    event: HookEventKind::PreToolUse,
                    matcher: Some("*".into()),
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "pre-tool".into()],
                    timeout_secs: 5,
                },
                HookSpec {
                    event: HookEventKind::Stop,
                    matcher: None,
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "stop".into()],
                    timeout_secs: 5,
                },
            ],
            skill_roots: vec![SkillRootSpec {
                id: "s1".into(),
                root_dir: "/tmp/flat".into(),
                plugin_dir: "/tmp/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        };

        let user_cfg_before = std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap();
        let user_hooks_before = std::fs::read_to_string(fake_user_home.join("hooks.json")).unwrap();
        {
            let prepared =
                prepare_codex_overlay_and_args(&req, Some(fake_user_home.clone())).unwrap();
            let ov_root = prepared.overlay.root();
            // Overlay 可见用户 auth.json，且拥有自己的 hooks.json 与预授信 config.toml
            assert!(ov_root.join("auth.json").exists());
            let ov_hooks = ov_root.join("hooks.json");
            let ov_cfg: toml::Value =
                toml::from_str(&std::fs::read_to_string(ov_root.join("config.toml")).unwrap())
                    .unwrap();
            let stop_key = format!("{}:stop:0:0", ov_hooks.display());
            assert!(
                ov_cfg["hooks"]["state"][&stop_key]["trusted_hash"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256:")
            );
            // 验证同名避让生效：user_own 不被非 priority 覆盖，zeroflow-ui 强制注入
            let cli_joined = prepared.cli_args.join(" ");
            assert!(cli_joined.contains("mcp_servers.zeroflow-ui.command"));
            assert!(!cli_joined.contains("should-be-skipped"));
            assert!(prepared
                .env
                .iter()
                .any(|(k, v)| k == "CODEX_HOME" && v == &ov_root.display().to_string()));
            assert!(prepared.env.iter().any(|(k, v)| k == "ZF_RUNTIME" && v == "codex"));
        }

        // Drop 后用户真实目录零字节变化
        assert_eq!(
            std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap(),
            user_cfg_before
        );
        assert_eq!(
            std::fs::read_to_string(fake_user_home.join("hooks.json")).unwrap(),
            user_hooks_before
        );
        assert!(fake_user_home.join("auth.json").is_file());
    }
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-codex codex_overlay_isolates_hooks_and_pretrusts_hash_without_touching_user_home`
Expected: FAIL（`prepare_codex_overlay_and_args` 未定义）

- [ ] **Step 3: 重构 `plugins/zf-runtime-codex/src/lib.rs`**

1. 实现 `prepare_codex_overlay_and_args`：
   - 解析默认用户源目录（`req.env` 中的 `CODEX_HOME` > 进程 `CODEX_HOME` > `~/.codex`）；
   - 调用 `OverlayGuard::prepare`，`overlay_dir = Path::new(&req.stage_dir).join("overlay-codex")`，`exclude_entries = ["hooks.json", "config.toml"]`，`windows_copy_allowlist = ["auth.json", "credentials.json"]`；若失败直接返回 `Err`（绝不写用户目录）；
   - 只读读取用户原 `config.toml`，提取用户已有 `[mcp_servers]` key 列表，调用 `render_codex_mcp_cli_overrides(&req.mcp_servers, &existing_keys)`；
   - 渲染并 `write_atomic_0600("hooks.json", ...)`；使用 `canonical_hooks_path = overlay.root().join("hooks.json")` 计算 `compute_codex_hook_trust_entries`，调用 `merge_codex_config_toml` 并 `write_atomic_0600("config.toml", ...)`；
   - 构造环境变量强制覆盖 `CODEX_HOME = overlay.root()`、`ZF_RUNTIME = "codex"`，并追加 `ZF_MCP_TOKEN_*`。
2. 在 `CodexSession::events` 中持有 `prepared.overlay` 直至会话退出；在 `initialize` / `initialized` 握手完成后、发 `thread/start|resume` 之前，若 `req.skill_roots` 非空则发送 `skills/extraRoots/set` RPC（参数 `{ "roots": [root_dir...] }`），若该 RPC 返回错误（例如较老 Codex CLI 暂不支持）则发射 `AgentEvent::CapabilityDegraded("codex_skills_extra_roots_unsupported")` 并继续执行（因 `<zeroflow_skills>` 已含精确绝对路径，模型可直读）。
3. 进程管理改用 `configure_isolated_command` 与 `kill_process_tree`；`probe` 诚实返回新版 `RuntimeCapability`（`AppServer`、`NativeRoots`、`instructions_each_start: false`、5 项 `hooks` 全 `true`）。

- [ ] **Step 4: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-codex`
Expected: PASS（全部通过，0 failed）

```bash
git add plugins/zf-runtime-codex/Cargo.toml plugins/zf-runtime-codex/src/lib.rs
git commit -m "refactor(runtime-codex): 接入受管 CODEX_HOME Overlay、自动 Trust Hash 与 skills/extraRoots/set"
```

---

### Task 11: 重构 `plugins/zf-runtime-opencode`（ACP 长连接优先 + `OPENCODE_CONFIG_DIR` Overlay + 旧版 CLI 回退）

**Files:**
- Modify: `plugins/zf-runtime-opencode/Cargo.toml`
- Modify: `plugins/zf-runtime-opencode/src/lib.rs`

**Interfaces:**
- Consumes: `zf_runtime_kit::{acp, materialize, overlay, proc}`
- Produces:
  - `prepare_opencode_overlay(req: &ExecRequest, user_config_dir: Option<PathBuf>, cli_version: Option<SemVer>) -> Result<PreparedOpenCodeEnv, String>`（创建 `OPENCODE_CONFIG_DIR` Overlay，写入 `plugins/zeroflow-hook-plugin.js`、按版本写 `AGENTS.md` 或 `<stage_dir>/system-prompt.md`、生成 `OPENCODE_CONFIG_CONTENT`、注入 `ZF_RUNTIME=opencode`）
  - 优先尝试 `opencode acp`（复用 `AcpSessionHandle`，支持 `send_followup` 热续话与 `session/request_permission` 权限桥接）；若本机 CLI 不支持 `acp` 子命令则平滑回退 `opencode run --format json --session` 并发射 `AgentEvent::CapabilityDegraded("opencode_acp_fallback_cli")`
  - 按实测 `cli_version` 诚实声明 `RuntimeCapability`（`transport: Acp | OneShotCli`、`skill_delivery: NativeRoots (>=2.0.14) | PromptIndexOnly`、`hooks.pre_compact: false`、其余 4 项 `hooks: true`）

- [ ] **Step 1: 在 `plugins/zf-runtime-opencode/Cargo.toml` 添加 `zf-runtime-kit.workspace = true`（`dev-dependencies` 加 `tempfile.workspace = true`），编写失败单测**

```rust
    #[test]
    fn opencode_overlay_writes_hook_plugin_and_merges_v2_agents_md_without_touching_user_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "user-auth").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User Global Rules\n").unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage.display().to_string(),
            model: "anthropic/claude-sonnet-4-5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: "# ZeroFlow Node Rules".into(),
            prompt: "hello".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("*".into()),
                command: "/bin/zf".into(),
                args: vec!["hook".into(), "pre-tool".into()],
                timeout_secs: 5,
            }],
            skill_roots: vec![SkillRootSpec {
                id: "s1".into(),
                root_dir: "/tmp/flat".into(),
                plugin_dir: "/tmp/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        };

        {
            let prep = prepare_opencode_overlay(
                &req,
                Some(user_cfg.clone()),
                Some(zf_runtime_kit::proc::SemVer { major: 2, minor: 0, patch: 14 }),
            )
            .unwrap();
            let ov = prep.overlay.root();
            assert!(ov.join("auth.json").exists());
            assert!(ov.join("plugins/zeroflow-hook-plugin.js").is_file());
            let merged_agents = std::fs::read_to_string(ov.join("AGENTS.md")).unwrap();
            assert!(merged_agents.contains("User Global Rules"));
            assert!(merged_agents.contains("ZeroFlow Node Rules"));
            let cfg_val: serde_json::Value = serde_json::from_str(&prep.config_content_json).unwrap();
            assert_eq!(cfg_val["skills"]["paths"][0], "/tmp/flat");
            assert!(prep.env.iter().any(|(k, v)| k == "OPENCODE_CONFIG_DIR" && v == &ov.display().to_string()));
            assert!(prep.env.iter().any(|(k, v)| k == "ZF_RUNTIME" && v == "opencode"));
        }

        // Drop 后用户原 AGENTS.md 与 auth.json 完全不变
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("AGENTS.md")).unwrap(),
            "# User Global Rules\n"
        );
    }
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-opencode opencode_overlay_writes_hook_plugin_and_merges_v2_agents_md_without_touching_user_dir`
Expected: FAIL（`prepare_opencode_overlay` 未定义）

- [ ] **Step 3: 完整重构 `plugins/zf-runtime-opencode/src/lib.rs`**

1. 实现 `prepare_opencode_overlay`：
   - 以 `exclude_entries = ["plugins", "AGENTS.md", "opencode.json"]`、`windows_copy_allowlist = ["auth.json"]` 创建 `OverlayGuard`；
   - 写入 `plugins/zeroflow-hook-plugin.js`（调用 `render_opencode_hook_plugin_js(&req.hooks)`）；
   - 当 `cli_version >= 2.0.0`：只读读取用户原 `AGENTS.md`（若有）与 `req.system_prompt` 合并写入 Overlay `AGENTS.md`；当 `< 2.0.0`：将 `req.system_prompt` 写入 `<stage_dir>/system-prompt.md` 并传入 `render_opencode_config_content` 的 `instructions`；
   - 设置 `OPENCODE_CONFIG_DIR = overlay.root()`、`OPENCODE_CONFIG_CONTENT = json`、`ZF_RUNTIME = "opencode"`。
2. 探测 `opencode acp --help` 判断是否支持 ACP：
   - 支持 ACP 时通过 `AcpSessionHandle::spawn` 启动 `opencode acp`，并在 `AgentSessionResource::send_followup` 转发 `handle.send_prompt`，`interrupt` 转发 `handle.shutdown`；
   - 不支持 ACP 时发射 `AgentEvent::CapabilityDegraded("opencode_acp_fallback_cli")` 并回落执行 `opencode run --format json`（沿用同款 Overlay 隔离与 `configure_isolated_command` / `kill_process_tree`）。
3. `probe` / `probe_with_config` 依据实测版本与 ACP 探测结果诚实返回 `RuntimeCapability`。

- [ ] **Step 4: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-opencode`
Expected: PASS（全部通过，0 failed）

```bash
git add plugins/zf-runtime-opencode/Cargo.toml plugins/zf-runtime-opencode/src/lib.rs
git commit -m "refactor(runtime-opencode): 接入 ACP 引擎、OPENCODE_CONFIG_DIR Overlay 与 Hook 插件桥接"
```

---

### Task 12: 重构 `plugins/zf-runtime-cursor`（ACP 长连接优先 + `CURSOR_CONFIG_DIR` Overlay + `around_session_open` 瞬时规则清理）

**Files:**
- Modify: `plugins/zf-runtime-cursor/Cargo.toml`
- Modify: `plugins/zf-runtime-cursor/src/lib.rs`

**Interfaces:**
- Consumes: `zf_runtime_kit::{acp, materialize, overlay, proc}`
- Produces:
  - `prepare_cursor_overlay(req: &ExecRequest, user_cursor_dir: Option<PathBuf>) -> Result<PreparedCursorEnv, String>`（创建 `CURSOR_CONFIG_DIR` Overlay 并写入 `hooks.json` version 1，注入 `ZF_RUNTIME=cursor`）
  - `make_cursor_around_session_open(system_prompt: String, degraded_tx: mpsc::UnboundedSender<AgentEvent>) -> AcpOpenGuard`（在 `<cwd>/.cursor/rules/zf-session-<short_uuid>.mdc` 写入瞬时规则并在 `session/new` 返回瞬间删除及清理新建空目录）
  - 优先启动 `cursor-agent --disable-auto-update acp`，旧版 CLI 自动降级 `-p --output-format stream-json --resume` 并发射 `CapabilityDegraded`
  - 诚实 `RuntimeCapability`：`skill_delivery: PromptIndexOnly`、`hooks.pre_compact: false`、其余 4 项 `hooks: true`

- [ ] **Step 1: 在 `plugins/zf-runtime-cursor/Cargo.toml` 添加 `zf-runtime-kit.workspace = true`、`uuid.workspace = true`（`dev-dependencies` 加 `tempfile.workspace = true`），编写失败单测**

```rust
    #[test]
    fn cursor_overlay_and_ephemeral_rule_leave_zero_workspace_and_home_residue() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cursor = tmp.path().join("real-cursor");
        std::fs::create_dir_all(&user_cursor).unwrap();
        std::fs::write(user_cursor.join("cli-config.json"), r#"{"auth":"ok"}"#).unwrap();
        std::fs::write(user_cursor.join("hooks.json"), r#"{"version":1,"hooks":{}}"#).unwrap();

        let ws = tmp.path().join("workspace");
        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&stage).unwrap();

        let req = ExecRequest {
            cwd: ws.display().to_string(),
            stage_dir: stage.display().to_string(),
            model: "sonnet-4.5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: "严格遵循节点契约".into(),
            prompt: "开始".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![
                HookSpec {
                    event: HookEventKind::PreToolUse,
                    matcher: None,
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "pre-tool".into()],
                    timeout_secs: 5,
                },
                HookSpec {
                    event: HookEventKind::Stop,
                    matcher: None,
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "stop".into()],
                    timeout_secs: 5,
                },
            ],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        };

        {
            let prep = prepare_cursor_overlay(&req, Some(user_cursor.clone())).unwrap();
            let ov = prep.overlay.root();
            assert!(ov.join("cli-config.json").exists());
            let hooks_v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(ov.join("hooks.json")).unwrap())
                    .unwrap();
            assert_eq!(hooks_v["version"], 1);
            assert!(prep.env.iter().any(|(k, v)| k == "CURSOR_CONFIG_DIR" && v == &ov.display().to_string()));
            assert!(prep.env.iter().any(|(k, v)| k == "ZF_RUNTIME" && v == "cursor"));
        }

        // 测试 around_session_open 瞬时规则写入与退出零残留（连新建的 .cursor 空目录也一并清理）
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let guard_fn = make_cursor_around_session_open("严格遵循节点契约".into(), tx);
        let cleanup = guard_fn(&ws).unwrap();
        let rules_dir = ws.join(".cursor/rules");
        let files: Vec<_> = std::fs::read_dir(&rules_dir).unwrap().collect();
        assert_eq!(files.len(), 1);
        cleanup();
        assert!(!ws.join(".cursor").exists(), "工作区新建的临时 .cursor 目录必须彻底清理");
        assert_eq!(
            std::fs::read_to_string(user_cursor.join("hooks.json")).unwrap(),
            r#"{"version":1,"hooks":{}}"#
        );
    }
```

- [ ] **Step 2: 运行单测确认红灯失败**

Run: `cargo test -p zf-runtime-cursor cursor_overlay_and_ephemeral_rule_leave_zero_workspace_and_home_residue`
Expected: FAIL（`prepare_cursor_overlay` 与 `make_cursor_around_session_open` 未定义）

- [ ] **Step 3: 完整重构 `plugins/zf-runtime-cursor/src/lib.rs`**

1. 实现 `prepare_cursor_overlay`：
   - `exclude_entries = ["hooks.json"]`、`windows_copy_allowlist = ["cli-config.json", "auth.json"]`；
   - 写入 `hooks.json`（调用 `render_cursor_hooks_json(&req.hooks)`）；
   - 设置 `CURSOR_CONFIG_DIR = overlay.root()`、`ZF_RUNTIME = "cursor"`。
2. 实现 `make_cursor_around_session_open`：
   - 记录 `.cursor` 与 `.cursor/rules` 在写入前是否已存在；
   - 写入 `<cwd>/.cursor/rules/zf-session-<short_uuid>.mdc`（内容由 `render_cursor_temp_rule_mdc` 生成）；
   - 返回清理闭包：删除该 `.mdc` 文件，若 `.cursor/rules` 是本次新建且为空则删除，若 `.cursor` 是本次新建且为空则删除；
   - 若写入返回 I/O 错误（只读工作区），发射 `AgentEvent::CapabilityDegraded("cursor_temp_rule_readonly_fallback")` 并由上层拼入首轮 prompt 前置块。
3. 探测 `cursor-agent acp --help` 判断是否支持 ACP：
   - 支持时使用 `AcpSessionHandle::spawn` 启动 `cursor-agent --disable-auto-update acp`（传入 `around_session_open`、`mcp_servers`、热续话 `send_followup`）；
   - 不支持时发射 `AgentEvent::CapabilityDegraded("cursor_acp_fallback_cli")`（若请求包含 `mcp_servers` 同时发射 `CapabilityDegraded("mcp_unsupported_in_legacy_cli")`）并回落单轮 CLI `-p --output-format stream-json --resume`。
4. `probe` / `probe_with_config` 诚实声明新版 `RuntimeCapability`。

- [ ] **Step 4: 运行单测验证绿灯并提交**

Run: `cargo test -p zf-runtime-cursor`
Expected: PASS（全部通过，0 failed）

```bash
git add plugins/zf-runtime-cursor/Cargo.toml plugins/zf-runtime-cursor/src/lib.rs
git commit -m "refactor(runtime-cursor): 接入 ACP 引擎、CURSOR_CONFIG_DIR Overlay 与瞬时规则零残留清理"
```

---

### Task 13: 桌面端运行时能力视图与 `disable_native_stop_hook` 开关 + 三层全栈验收

**Files:**
- Modify: `apps/desktop/src/types.ts:385-450`
- Modify: `apps/desktop/src/preview/mockBackend.ts:1430-1615,2935-2970`
- Modify: `apps/desktop/src/views/RuntimesView.tsx:55-260,360-520`

**Interfaces:**
- Consumes: Task 4 `RuntimeCapabilityDto` / `HookCapabilitiesDto` / `RuntimeViewDto` / `RuntimeConfigInput`
- Produces:
  - TypeScript 接口 `HookCapabilities`、`RuntimeCapability`、`RuntimeView.disable_native_stop_hook`、`RuntimeConfigInput.disable_native_stop_hook`
  - 桌面端设置 → 运行时页清晰展示精细能力徽标（传输协议、Skill 投放模式、MCP、工具策略、5 项 Hook 能力）与「禁用原生 Stop 拦截」开关

- [ ] **Step 1: 更新 `apps/desktop/src/types.ts` 与 `apps/desktop/src/preview/mockBackend.ts`**

1. 在 `apps/desktop/src/types.ts` 中将 `RuntimeInfo.capabilities` 升级为精确契约结构：
```ts
export interface HookCapabilities {
  pre_tool_use: boolean;
  post_tool_use: boolean;
  session_start: boolean;
  pre_compact: boolean;
  stop: boolean;
}

export interface RuntimeCapability {
  transport: "native-stream" | "app-server" | "acp" | "one-shot-cli";
  supports_resume: boolean;
  supports_followup: boolean;
  supports_mcp: boolean;
  supports_tool_policy: boolean;
  supports_reasoning_effort: boolean;
  supports_compact: boolean;
  skill_delivery: "native-roots" | "prompt-index-only";
  instructions_each_start: boolean;
  hooks: HookCapabilities;
}
```
在 `RuntimeView` 与 `RuntimeConfigInput` 中补充 `disable_native_stop_hook?: boolean;`。
2. 在 `apps/desktop/src/preview/mockBackend.ts` 同步更新 4 个模拟运行时的 `capabilities` 与 `interfaces: ["zeroflow:runtime/adapter@2.0.0"]`，并在 `saveRuntimeConfig` 中持久化 `disable_native_stop_hook`。

- [ ] **Step 2: 更新 `apps/desktop/src/views/RuntimesView.tsx` 严格按 `AGENTS.md` Modern UI 规范展示能力徽标与 Stop 开关**

1. 新增本地状态 `const [disableNativeStopHook, setDisableNativeStopHook] = useState(false);`（注意：所有 Hook 调用位于组件顶层、严禁置于任何提前 `return` 之后），随 `selected` 同步，并在 `buildInput` / `handleToggleRuntime` 中透传 `disable_native_stop_hook`；
2. 在详情面板顶部新增克制的「运行时能力」只读徽标行（仅使用既有 `<Badge>` 与 CSS 令牌 `--zf-text-xs` / `--zf-text-secondary` / `--zf-border-subtle`，无 Emoji、无硬编码色值）：展示传输协议（`stream-json` / `app-server` / `ACP` / `CLI`）、Skill 挂载方式（`原生目录` / `路径索引`）、`MCP`、`工具策略` 以及 5 项 Hook 支持状态（`PreTool` / `SessionStart` / `PreCompact` / `Stop` / `PostTool`）；
3. 在「启动参数」下方新增 `<Field label="原生 Stop 拦截">` 开关行（使用公共 `<Switch>` 组件）：开启「禁用原生 Stop 拦截」时说明「关闭运行时原生 Stop Hook，改由编排器后端兜底补齐未登记交付件」。

- [ ] **Step 3: 执行前端类型检查、生产构建与全仓 Rust 测试（验收层 1 & 2）**

Run:
```bash
cargo test --workspace && cargo check -p zf-workbench -p zeroflow-desktop && (cd apps/desktop && npx tsc --noEmit && npm run build)
```
Expected:
- `cargo test --workspace` 全量通过（0 failed）
- `cargo check -p zf-workbench -p zeroflow-desktop` 0 errors, 0 warnings
- `npx tsc --noEmit && npm run build` 0 errors

- [ ] **Step 4: 桌面端浏览器实景核查（`http://localhost:1420`）与本机实机零污染冒烟核查（验收层 3）**

1. 启动前端预览（如未运行）并用浏览器检查 `http://localhost:1420`「设置 → 运行时」页：
   - 核查亮色与暗色双模式对比度、能力徽标对齐、无 `< 11px` 字号、无硬编码色值、无控制台 JS/React 错误；
   - 核查切换「禁用原生 Stop 拦截」开关并保存的交互状态。
2. 对本机已安装的可用 CLI 运行零污染基线核查：
   - 执行前后对 `~/.claude`、`~/.codex`、`~/.config/opencode`、`~/.cursor` 记录目录文件列表、字节数与 SHA-256 摘要，确认**前后 0 新增、0 修改、0 删除**；
   - 核查 `<stage_dir>/context-manifest.json` 确认 `agent_source_path` 命中、`skills[*].inlined == false`、`SessionStart` matcher 为 `"compact|resume|clear"`。

- [ ] **Step 5: 提交桌面端变更并核对 `git status`**

```bash
git status --short
git add apps/desktop/src/types.ts apps/desktop/src/preview/mockBackend.ts apps/desktop/src/views/RuntimesView.tsx
git commit -m "feat(desktop): 运行时设置页展示精细能力位并支持禁用原生 Stop 拦截开关"
```

（提醒：遵循仓库约定，**不要主动执行 `git push`**。）
