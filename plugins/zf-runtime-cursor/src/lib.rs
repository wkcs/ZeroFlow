//! Cursor Agent CLI Runtime 适配器（ACP 长连接优先 + `CURSOR_CONFIG_DIR` 受管 Overlay + `around_session_open` 瞬时规则零残留清理）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TransportMode,
};
use zf_runtime_kit::acp::{AcpLaunchConfig, AcpOpenGuard, AcpSessionHandle};
use zf_runtime_kit::materialize::{render_cursor_hooks_json, render_cursor_temp_rule_mdc};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{configure_isolated_command, find_binary, kill_process_tree};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// 当调用方未提供 `stage_dir` 时创建的 `0o700` 兜底临时目录守卫，会话结束或装配失败时自动回收。
struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Cursor 单次会话的可测启动装配结果：
/// 通过受管 `CURSOR_CONFIG_DIR` Overlay 隔离 `hooks.json`，符号链接继承用户认证与设置，绝不污染用户真实 `~/.cursor` 目录。
pub struct PreparedCursorEnv {
    /// 隔离后的受管 `CURSOR_CONFIG_DIR` Overlay 守卫（声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删父目录）
    pub overlay: OverlayGuard,
    /// 注入到子进程的环境变量列表（大小写无关去重，含 `CURSOR_CONFIG_DIR`、`ZF_RUNTIME=cursor` 及按需补齐的 `ZF_BIN` / `ZF_ALLOW_SHELL`）
    pub env: Vec<(String, String)>,
    /// 仅当 `req.stage_dir` 为空时由内部创建的 `0o700` 兜底临时目录守卫
    _fallback_stage: FallbackStageGuard,
}

/// 按实测 ACP 探测结果生成诚实的 Cursor `RuntimeCapability` 声明。
pub fn cursor_capabilities(supports_acp: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: if supports_acp {
            TransportMode::Acp
        } else {
            TransportMode::OneShotCli
        },
        supports_resume: true,
        supports_followup: supports_acp,
        supports_mcp: supports_acp,
        supports_tool_policy: true,
        supports_reasoning_effort: false,
        supports_compact: false,
        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: false,
            stop: true,
        },
    }
}

/// 大小写无关地写入或覆盖环境变量键值对，防止跨平台大小写重复导致子进程读取旧值。
fn upsert_env_case_insensitive(env: &mut Vec<(String, String)>, key: String, value: String) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

/// 判断环境变量列表中是否已存在非空的指定键（大小写无关）。
fn has_non_empty_env_case_insensitive(env: &[(String, String)], key: &str) -> bool {
    env.iter()
        .any(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
}

/// 将 `EnvPair` 切片转换为大小写无关去重后的 `(String, String)` 列表。
fn dedup_env_pairs(pairs: &[EnvPair]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(pairs.len());
    for kv in pairs {
        upsert_env_case_insensitive(&mut out, kv.key.clone(), kv.value.clone());
    }
    out
}

/// 解析用户真实 Cursor 配置目录（仅作只读继承源，绝不写入）：
/// 显式参数 > `req.env` 中的 `CURSOR_CONFIG_DIR` > 进程 `CURSOR_CONFIG_DIR` > `~/.cursor`。
fn resolve_user_cursor_config_dir(
    req_env: &[EnvPair],
    explicit_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(p) = explicit_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Some(p);
    }
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| {
            kv.key.eq_ignore_ascii_case("CURSOR_CONFIG_DIR") && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    default_cursor_config_dir()
}

/// 读取进程默认 Cursor 配置目录（`CURSOR_CONFIG_DIR` > `~/.cursor`）。
fn default_cursor_config_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("CURSOR_CONFIG_DIR") {
        let p = PathBuf::from(v);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".cursor"))
}

/// 准备 Cursor 受管 `CURSOR_CONFIG_DIR` Overlay、`hooks.json` version 1 与子进程环境变量。
/// 任何步骤失败均直接返回 `Err`，绝不退化修改用户真实 `CURSOR_CONFIG_DIR` / `~/.cursor`。
pub fn prepare_cursor_overlay(
    req: &ExecRequest,
    user_cursor_dir: Option<PathBuf>,
) -> std::result::Result<PreparedCursorEnv, String> {
    let source_dir = resolve_user_cursor_config_dir(&req.env, user_cursor_dir);

    let raw_stage = req.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Cursor stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-cursor-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|e| format!("创建 Cursor 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir(&dir)
                .map_err(|e| format!("创建 Cursor 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        }
        // 立即交由 RAII 守卫托管，确保后续装配失败提前返回时自动清理临时目录
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(
                |e| {
                    format!(
                        "设置 Cursor 兜底临时目录 `{}` 权限 0700 失败: {e}",
                        dir.display()
                    )
                },
            )?;
        }
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-cursor");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir,
        overlay_dir,
        exclude_entries: vec!["hooks.json".into()],
        windows_copy_allowlist: vec!["cli-config.json".into(), "auth.json".into()],
    })
    .map_err(|e| format!("准备 Cursor 受管 Overlay 目录失败: {e}"))?;

    // 写入受管 hooks.json（version 1，0600 原子写入，绝不触碰用户原 hooks.json）
    let hooks_val = render_cursor_hooks_json(&req.hooks);
    let hooks_bytes = serde_json::to_vec_pretty(&hooks_val)
        .map_err(|e| format!("序列化 Cursor hooks.json 失败: {e}"))?;
    overlay
        .write_atomic_0600("hooks.json", &hooks_bytes)
        .map_err(|e| format!("写入 Cursor Overlay hooks.json 失败: {e}"))?;

    // 环境变量大小写无关去重，并注入受管配置与策略对齐变量
    let mut env = Vec::with_capacity(req.env.len() + 4);
    for kv in &req.env {
        upsert_env_case_insensitive(&mut env, kv.key.clone(), kv.value.clone());
    }
    upsert_env_case_insensitive(
        &mut env,
        "CURSOR_CONFIG_DIR".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "cursor".into());

    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    // 策略禁用 Shell 时始终强制覆写 ZF_ALLOW_SHELL=0 防上游 env 绕过；允许且缺省时补齐 ZF_ALLOW_SHELL=1
    if !req.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !has_non_empty_env_case_insensitive(&env, "ZF_ALLOW_SHELL") {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }

    Ok(PreparedCursorEnv {
        overlay,
        env,
        _fallback_stage: fallback_guard,
    })
}

/// 将系统提示词作为前置指令块拼入用户首轮 prompt（用于只读工作区降级或旧版 CLI 回退）。
fn prepend_system_prompt(system_prompt: &str, prompt: &str) -> String {
    format!(
        "[System Instructions]\n{}\n\n[User Task]\n{}",
        system_prompt.trim(),
        prompt
    )
}

#[cfg(unix)]
extern "C" {
    #[link_name = "access"]
    fn libc_access(path: *const std::ffi::c_char, amode: std::ffi::c_int) -> std::ffi::c_int;
}

/// 无磁盘写入检查单个目录是否具备写权限（兼顾只读权限位、只读挂载文件系统与 POSIX ACL）。
fn is_dir_writable(dir: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    // 显式检查 readonly 位，确保在 root 容器下对 0555 只读目录同样准确识别
    if meta.permissions().readonly() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        const W_OK: std::ffi::c_int = 2;
        let Ok(c_path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
            return false;
        };
        unsafe { libc_access(c_path.as_ptr(), W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 无符号链接跟随地检查路径是否为真实目录（符号链接或非目录一律返回 `false`，防止越界穿透）。
fn is_real_dir_no_follow(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.is_dir(),
        Err(_) => false,
    }
}

/// 无污染预检工作区 `<cwd>/.cursor/rules` 路径链最深已存在目录是否安全可写；
/// 一旦 `.cursor` 或 `.cursor/rules` 为符号链接或非目录，一律返回 `false` 拒绝穿透。
fn is_cursor_rules_writable(cwd: &Path) -> bool {
    let dot_cursor = cwd.join(".cursor");
    let rules_dir = dot_cursor.join("rules");

    match std::fs::symlink_metadata(&dot_cursor) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return false;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return is_dir_writable(cwd);
        }
        Err(_) => return false,
    }

    match std::fs::symlink_metadata(&rules_dir) {
        Ok(rules_meta) => {
            if rules_meta.file_type().is_symlink() || !rules_meta.is_dir() {
                return false;
            }
            is_dir_writable(&rules_dir)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => is_dir_writable(&dot_cursor),
        Err(_) => false,
    }
}

/// 无跟随校验并按需创建受管子目录：
/// - `Ok(true)` 表示本次新建（退出清理时若为空则删除）；
/// - `Ok(false)` 表示目标已存在且为非符号链接的真实目录（含并发会话同时建目录场景，退出清理时保留）；
/// - `Err(())` 表示目标为符号链接/非目录或创建失败（应触发只读降级）。
fn ensure_real_subdir(dir: &Path) -> std::result::Result<bool, ()> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(());
            }
            return Ok(false);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(()),
    }

    match std::fs::create_dir(dir) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // 并发会话抢先创建了同名路径：无跟随二次核验其为真实目录，若是则继续写入且不误删
            if is_real_dir_no_follow(dir) {
                Ok(false)
            } else {
                Err(())
            }
        }
        Err(_) => Err(()),
    }
}

/// 以 `0o600` 权限创建并写入新建瞬时规则文件（Unix 下通过 `create_new` + `mode(0o600)` + 基于 fd 的 `file.set_permissions` 彻底消除路径 TOCTOU 与 umask 放宽）。
fn write_ephemeral_rule_0600(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        opts.mode(0o600);
        let mut file = opts.open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(content)?;
    }
    #[cfg(not(unix))]
    {
        let mut file = opts.open(path)?;
        file.write_all(content)?;
    }
    Ok(())
}

/// 严格写入 Cursor 瞬时规则 `.mdc` 并返回零残留清理闭包；
/// 任何符号链接越界、只读目录或运行期 I/O 错误均自动回滚本次新建空目录并返回 `Err(())`，由上层执行降级闭环。
fn prepare_cursor_ephemeral_rule_strict(
    cwd: &Path,
    system_prompt: &str,
) -> std::result::Result<Box<dyn FnOnce() + Send>, ()> {
    let trimmed = system_prompt.trim();
    if trimmed.is_empty() {
        return Ok(Box::new(|| {}));
    }

    if !is_cursor_rules_writable(cwd) {
        return Err(());
    }

    let dot_cursor = cwd.join(".cursor");
    let rules_dir = dot_cursor.join("rules");

    let created_dot_cursor = ensure_real_subdir(&dot_cursor)?;
    let created_rules_dir = match ensure_real_subdir(&rules_dir) {
        Ok(created) => created,
        Err(()) => {
            if created_dot_cursor {
                let _ = std::fs::remove_dir(&dot_cursor);
            }
            return Err(());
        }
    };

    // 写入前再次无跟随核验目录链，阻止中间窗口替换为符号链接
    if !is_real_dir_no_follow(&dot_cursor) || !is_real_dir_no_follow(&rules_dir) {
        if created_rules_dir {
            let _ = std::fs::remove_dir(&rules_dir);
        }
        if created_dot_cursor {
            let _ = std::fs::remove_dir(&dot_cursor);
        }
        return Err(());
    }

    let short_uuid = &uuid::Uuid::new_v4().simple().to_string()[..12];
    let rule_path = rules_dir.join(format!("zf-session-{short_uuid}.mdc"));
    let mdc_content = render_cursor_temp_rule_mdc(trimmed);

    if write_ephemeral_rule_0600(&rule_path, mdc_content.as_bytes()).is_err() {
        let _ = std::fs::remove_file(&rule_path);
        if created_rules_dir {
            let _ = std::fs::remove_dir(&rules_dir);
        }
        if created_dot_cursor {
            let _ = std::fs::remove_dir(&dot_cursor);
        }
        return Err(());
    }

    Ok(Box::new(move || {
        let _ = std::fs::remove_file(&rule_path);
        if created_rules_dir {
            // `remove_dir` 仅在目录为空时生效，绝不误删用户并发写入的任何文件
            let _ = std::fs::remove_dir(&rules_dir);
        }
        if created_dot_cursor {
            // `remove_dir` 仅在目录为空时生效，绝不误删用户并发写入的任何文件或子目录
            let _ = std::fs::remove_dir(&dot_cursor);
        }
    }))
}

/// 构造 Cursor `around_session_open` 瞬时规则写入与退出零残留清理守卫：
/// - `system_prompt` 为空时不触碰文件系统；
/// - 无跟随校验 `.cursor` 与 `.cursor/rules` 拒绝符号链接越界穿透，并妥善处理并发建目录；
/// - 以 `0o600` 写入 `<cwd>/.cursor/rules/zf-session-<short_uuid>.mdc`，清理闭包删除该文件及本次新建的空目录；
/// - 若工作区只读或不可写导致无法落盘，自动回滚本次新建空目录、发射 `CapabilityDegraded("cursor_temp_rule_readonly_fallback")` 并返回空清理闭包。
pub fn make_cursor_around_session_open(
    system_prompt: String,
    degraded_tx: mpsc::UnboundedSender<AgentEvent>,
) -> AcpOpenGuard {
    Box::new(move |cwd: &Path| {
        match prepare_cursor_ephemeral_rule_strict(cwd, &system_prompt) {
            Ok(cleanup) => Ok(cleanup),
            Err(()) => {
                let _ = degraded_tx.send(AgentEvent::CapabilityDegraded(
                    "cursor_temp_rule_readonly_fallback".into(),
                ));
                Ok(Box::new(|| {}))
            }
        }
    })
}

/// 内部 ACP 会话专用严格 `around_session_open` 守卫：
/// 运行期若因真实 I/O 失败或符号链接拦截无法落盘 `.mdc`，置位 `fallback_triggered` 并返回错误中断首次 `session/new`，
/// 让 `run_acp_session` 安全回收首个进程后发射降级事件并以拼接 `system_prompt` 的首轮 prompt 重试，绝不静默丢失系统指令。
fn make_strict_cursor_around_session_open(
    system_prompt: String,
    fallback_triggered: Arc<AtomicBool>,
) -> AcpOpenGuard {
    Box::new(move |cwd: &Path| {
        match prepare_cursor_ephemeral_rule_strict(cwd, &system_prompt) {
            Ok(cleanup) => Ok(cleanup),
            Err(()) => {
                fallback_triggered.store(true, Ordering::SeqCst);
                Err("cursor_temp_rule_readonly_fallback".to_string())
            }
        }
    })
}

/// 有限读取异步流前 `limit` 字节，同时继续排空剩余字节以防子进程写满管道缓冲卡死。
async fn read_capped_and_drain<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let remain = limit - buf.len();
            buf.extend_from_slice(&chunk[..n.min(remain)]);
        }
    }
    buf
}

/// 在短超时窗口内等待读取任务完成，超时则立刻 `abort()` 避免后台读管道任务泄漏。
async fn join_or_abort_reader(
    task: Option<tokio::task::JoinHandle<Vec<u8>>>,
    wait: Duration,
) -> Vec<u8> {
    let Some(mut handle) = task else {
        return Vec::new();
    };
    match tokio::time::timeout(wait, &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            handle.abort();
            Vec::new()
        }
    }
}

/// 取消或超时退出时立即中止未完成的管道读取任务。
fn abort_reader_task(task: Option<tokio::task::JoinHandle<Vec<u8>>>) {
    if let Some(handle) = task {
        handle.abort();
    }
}

/// 在隔离进程组下运行带短超时与可选取消信号的探测命令；超时或取消即整树回收子进程，避免残留孤儿。
async fn run_isolated_probe_command(
    bin: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
    cancel: Option<(&AtomicBool, &Notify)>,
) -> Option<(std::process::ExitStatus, String, String)> {
    if let Some((flag, _)) = cancel {
        if flag.load(Ordering::SeqCst) {
            return None;
        }
    }

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout_task = child
        .stdout
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 65_536)));
    let stderr_task = child
        .stderr
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 16_384)));

    let wait_res = if let Some((flag, notify)) = cancel {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if flag.load(Ordering::SeqCst) {
            kill_process_tree(&mut child).await;
            abort_reader_task(stdout_task);
            abort_reader_task(stderr_task);
            return None;
        }
        tokio::select! {
            biased;
            _ = &mut notified => {
                kill_process_tree(&mut child).await;
                abort_reader_task(stdout_task);
                abort_reader_task(stderr_task);
                return None;
            }
            res = tokio::time::timeout(timeout, child.wait()) => res,
        }
    } else {
        tokio::time::timeout(timeout, child.wait()).await
    };

    match wait_res {
        Ok(Ok(status)) => {
            let stdout_bytes = join_or_abort_reader(stdout_task, Duration::from_millis(200)).await;
            let stderr_bytes = join_or_abort_reader(stderr_task, Duration::from_millis(200)).await;
            Some((
                status,
                String::from_utf8_lossy(&stdout_bytes).into_owned(),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ))
        }
        Ok(Err(_)) | Err(_) => {
            kill_process_tree(&mut child).await;
            abort_reader_task(stdout_task);
            abort_reader_task(stderr_task);
            None
        }
    }
}

/// 带进程隔离与短超时探测 `cursor-agent acp --help`，判定本机 Cursor CLI 是否支持 ACP 长连接。
pub async fn probe_acp_support(bin: &Path, env: &[(String, String)], timeout: Duration) -> bool {
    probe_acp_support_cancellable(bin, env, timeout, None).await
}

async fn probe_acp_support_cancellable(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
    cancel: Option<(&AtomicBool, &Notify)>,
) -> bool {
    let Some((status, stdout, stderr)) =
        run_isolated_probe_command(bin, &["acp", "--help"], env, timeout, cancel).await
    else {
        return false;
    };
    if !status.success() {
        return false;
    }
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    let has_unsupported_err = combined.contains("unknown command")
        || combined.contains("unrecognized subcommand")
        || combined.contains("unexpected argument")
        || combined.contains("unknown option");
    // 确认帮助文本实际提及 `acp` 且不含未知子命令错误，避免旧版 CLI 兜底打印主帮助误判
    !has_unsupported_err && combined.contains("acp")
}

/// 异步读取 `cursor-agent --version` 原始输出（带进程隔离与超时回收）。
async fn read_cursor_version(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Option<String> {
    let (status, stdout, stderr) =
        run_isolated_probe_command(bin, &["--version"], env, timeout, None).await?;
    if !status.success() {
        return None;
    }
    let raw_out = stdout.trim();
    let raw = if !raw_out.is_empty() {
        raw_out.to_string()
    } else {
        stderr.trim().to_string()
    };
    if raw.is_empty() { None } else { Some(raw) }
}

/// 异步读取 `cursor-agent models --json` 模型列表（带进程隔离与超时回收）。
async fn read_cursor_models(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Vec<ModelDescriptor> {
    let Some((status, stdout, _)) =
        run_isolated_probe_command(bin, &["models", "--json"], env, timeout, None).await
    else {
        return Vec::new();
    };
    if !status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&stdout) else {
        return Vec::new();
    };
    let Some(arr) = val
        .as_array()
        .or_else(|| val.get("models").and_then(|m| m.as_array()))
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|m| {
            let id = m
                .get("id")
                .or_else(|| m.get("name"))
                .and_then(|v| v.as_str())?;
            let display_name = m
                .get("displayName")
                .or_else(|| m.get("label"))
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_string();
            Some(ModelDescriptor {
                id: id.to_string(),
                display_name,
                context_window: 0,
                description: None,
                is_default: false,
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            })
        })
        .collect()
}

/// 统一事件出口抽象：生产使用 ZPF `TypedSender`，单测可直接接入 `mpsc::UnboundedSender` 端到端验证。
enum EventSink {
    Typed(TypedSender<AgentEvent>),
    #[cfg(test)]
    Channel(mpsc::UnboundedSender<AgentEvent>),
}

impl EventSink {
    async fn send(&self, ev: &AgentEvent) -> bool {
        match self {
            Self::Typed(out) => out.send(ev).await.is_ok(),
            #[cfg(test)]
            Self::Channel(tx) => tx.send(ev.clone()).is_ok(),
        }
    }

    fn end(&self) {
        match self {
            Self::Typed(out) => {
                let _ = out.end();
            }
            #[cfg(test)]
            Self::Channel(_) => {}
        }
    }
}

/// ACP 长连接回合与关闭状态机：由单一同步互斥锁保护，彻底消除 `send_followup` 与 `Completed` 间的并发竞态。
struct AcpTurnState {
    pending_turns: usize,
    closing: bool,
    deferred_completed: Option<AgentEvent>,
    handle: Option<Arc<AcpSessionHandle>>,
}

impl AcpTurnState {
    fn new() -> Self {
        Self {
            pending_turns: 0,
            closing: false,
            deferred_completed: None,
            handle: None,
        }
    }
}

/// 检查是否存在因 `send_prompt` 失败回滚而就绪的延后 `Completed` 事件；若就绪则在同一临界区关闭会话并返回该事件。
fn take_ready_deferred_completed(acp_state: &std::sync::Mutex<AcpTurnState>) -> Option<AgentEvent> {
    let mut st = acp_state.lock().unwrap_or_else(|e| e.into_inner());
    if st.pending_turns == 0 && st.deferred_completed.is_some() {
        st.closing = true;
        st.handle = None;
        return st.deferred_completed.take();
    }
    None
}

/// 在单一临界区内处理 ACP 收到的 `Completed` 事件：
/// - 减为 0 时立刻置 `closing = true`、`handle = None` 并返回 `Some(ev)` 供下游发射后退出；
/// - 仍 > 0 时缓存至 `deferred_completed` 并返回 `None` 继续等待后续回合。
fn handle_acp_completed_event(
    acp_state: &std::sync::Mutex<AcpTurnState>,
    ev: AgentEvent,
) -> Option<AgentEvent> {
    let mut st = acp_state.lock().unwrap_or_else(|e| e.into_inner());
    st.pending_turns = st.pending_turns.saturating_sub(1);
    if st.pending_turns == 0 {
        st.closing = true;
        st.handle = None;
        st.deferred_completed = None;
        Some(ev)
    } else {
        st.deferred_completed = Some(ev);
        None
    }
}

/// `send_prompt` 失败时在单一临界区回滚 `pending_turns`；若归零且存在被延后的 `Completed`，
/// 立刻关闭会话并返回 `true` 通知调用方唤醒 `run_acp_session` 避免挂死。
fn rollback_failed_followup(acp_state: &std::sync::Mutex<AcpTurnState>) -> bool {
    let mut st = acp_state.lock().unwrap_or_else(|e| e.into_inner());
    st.pending_turns = st.pending_turns.saturating_sub(1);
    if st.pending_turns == 0 && st.deferred_completed.is_some() {
        st.closing = true;
        st.handle = None;
        return true;
    }
    false
}

struct CursorSession {
    req: ExecRequest,
    binary: PathBuf,
    /// 受单一同步锁保护的 ACP 回合与句柄状态机
    acp_state: Arc<std::sync::Mutex<AcpTurnState>>,
    /// 当 `send_followup` 回滚导致延后 `Completed` 就绪时唤醒 `run_acp_session`
    state_notify: Arc<Notify>,
    /// 串行化 ACP 子进程树关闭，确保 `run_events` 在 `interrupt` 触发的 `shutdown` 彻底完成后再释放 Overlay
    acp_reap_gate: Arc<AsyncMutex<()>>,
    /// 中断/释放标记与即时唤醒通道（`interrupt` / `on_release` 绝不抢先释放 Overlay）
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl CursorSession {
    fn new(req: ExecRequest, binary: PathBuf) -> Self {
        Self {
            req,
            binary,
            acp_state: Arc::new(std::sync::Mutex::new(AcpTurnState::new())),
            state_notify: Arc::new(Notify::new()),
            acp_reap_gate: Arc::new(AsyncMutex::new(())),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    /// 串行化回收 ACP 子进程，保证无论是事件循环正常退出还是外部 `interrupt` 并发触发，子进程均已完全退出。
    async fn reap_acp_handle(&self, fallback_handle: Option<Arc<AcpSessionHandle>>) {
        let _gate = self.acp_reap_gate.lock().await;
        let handle = {
            let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            st.closing = true;
            st.pending_turns = 0;
            st.deferred_completed = None;
            st.handle.take()
        }
        .or(fallback_handle);
        if let Some(h) = handle {
            h.shutdown().await;
        }
    }

    /// 在单一临界区内为 `send_followup` 预留回合计数并获取当前活跃 ACP 句柄。
    fn reserve_acp_followup(&self) -> std::result::Result<Arc<AcpSessionHandle>, String> {
        let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closing || st.pending_turns == 0 {
            return Err(
                "Cursor 会话已结束或未处于活跃 ACP 模式，请通过 `--resume` 恢复".into(),
            );
        }
        let Some(handle) = st.handle.clone() else {
            return Err(
                "Cursor 当前处于单轮 CLI 模式或尚未就绪，请通过 `--resume` 恢复".into(),
            );
        };
        st.pending_turns += 1;
        Ok(handle)
    }

    /// `send_prompt` 失败后的回滚与唤醒封装。
    fn on_acp_followup_failed(&self) {
        if rollback_failed_followup(&self.acp_state) {
            self.state_notify.notify_waiters();
        }
    }

    /// 核心会话执行流程：取消早退 -> ACP 探测 -> 栈上独占持有 Overlay -> ACP 优先或 CLI 回退 -> 子进程彻底回收后释放 Overlay。
    async fn run_events(&self, sink: EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            sink.end();
            return;
        }

        let probe_env = dedup_env_pairs(&self.req.env);
        let cancel_pair = (self.cancelled.as_ref(), self.cancel_notify.as_ref());

        let supports_acp = probe_acp_support_cancellable(
            &self.binary,
            &probe_env,
            Duration::from_secs(3),
            Some(cancel_pair),
        )
        .await;
        if self.cancelled.load(Ordering::SeqCst) {
            sink.end();
            return;
        }

        // `prepared` 仅在 `run_events` 栈上独占持有，确保任何并发 `interrupt`/`on_release` 均不会在子进程退出前提前清理 Overlay
        let prepared = match prepare_cursor_overlay(&self.req, None) {
            Ok(p) => p,
            Err(e) => {
                let _ = sink
                    .send(&AgentEvent::Failed(format!(
                        "准备 Cursor 受管环境失败: {e}"
                    )))
                    .await;
                sink.end();
                return;
            }
        };
        let child_env = prepared.env.clone();

        if supports_acp {
            self.run_acp_session(child_env, &sink).await;
        } else {
            let _ = sink
                .send(&AgentEvent::CapabilityDegraded(
                    "cursor_acp_fallback_cli".into(),
                ))
                .await;
            if !self.req.mcp_servers.is_empty() {
                let _ = sink
                    .send(&AgentEvent::CapabilityDegraded(
                        "mcp_unsupported_in_legacy_cli".into(),
                    ))
                    .await;
            }
            self.run_cli_fallback_session(child_env, &sink).await;
        }

        // 此时 ACP / CLI 子进程均已 100% 退出，安全销毁受管 Overlay 与兜底临时目录
        drop(prepared);
        sink.end();
    }

    /// ACP 长连接主路径：启动 `cursor-agent --disable-auto-update acp`，支持瞬时规则注入、只读工作区降级、MCP 透传、权限桥接与热续话。
    async fn run_acp_session(&self, child_env: Vec<(String, String)>, sink: &EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }

        let mut args = vec!["--disable-auto-update".to_string(), "acp".to_string()];
        for arg in &self.req.extra_args {
            if !arg.trim().is_empty() {
                args.push(arg.clone());
            }
        }
        let model = {
            let m = self.req.model.trim();
            if !m.is_empty() && m != "default" {
                Some(m.to_string())
            } else {
                None
            }
        };
        let resume_session_id = self
            .req
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let cwd = PathBuf::from(&self.req.cwd);
        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args,
            cwd: cwd.clone(),
            env: child_env,
            runtime_name: "cursor".into(),
            mcp_servers: self.req.mcp_servers.clone(),
            tool_policy: self.req.tool_policy.clone(),
            resume_session_id,
            model,
        };

        // 系统提示词注入与只读工作区降级闭环：
        // 1. 预检确认工作区不可写或 `.cursor` / `.cursor/rules` 为符号链接时，直接发射降级事件并将 `system_prompt` 前置拼入首轮 prompt；
        // 2. 预检通过但运行期 `around_session_open` 仍因真实 I/O（如 NTFS ACL 只读或 Unix TOCTOU）失败时，
        //    首次 `AcpSessionHandle::spawn` 在 `session/new` 前安全 `shutdown()`，随后在此发射降级事件并以拼接后的首轮 prompt 自动重试，绝不静默丢失指令。
        let is_slash = self.req.prompt.trim_start().starts_with('/');
        let has_sys_prompt = !self.req.system_prompt.trim().is_empty();
        let (handle, mut ev_rx) = if has_sys_prompt && !is_slash {
            if is_cursor_rules_writable(&cwd) {
                let fallback_triggered = Arc::new(AtomicBool::new(false));
                let (ev_tx, ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
                let open_guard = make_strict_cursor_around_session_open(
                    self.req.system_prompt.clone(),
                    Arc::clone(&fallback_triggered),
                );
                match AcpSessionHandle::spawn(
                    cfg.clone(),
                    Some(open_guard),
                    self.req.prompt.clone(),
                    self.req.attachments.clone(),
                    ev_tx,
                )
                .await
                {
                    Ok(h) => (Arc::new(h), ev_rx),
                    Err(_) if fallback_triggered.load(Ordering::SeqCst) => {
                        if self.cancelled.load(Ordering::SeqCst) {
                            return;
                        }
                        let _ = sink
                            .send(&AgentEvent::CapabilityDegraded(
                                "cursor_temp_rule_readonly_fallback".into(),
                            ))
                            .await;
                        let (retry_tx, retry_rx) = mpsc::unbounded_channel::<AgentEvent>();
                        let fallback_prompt =
                            prepend_system_prompt(&self.req.system_prompt, &self.req.prompt);
                        match AcpSessionHandle::spawn(
                            cfg,
                            None,
                            fallback_prompt,
                            self.req.attachments.clone(),
                            retry_tx,
                        )
                        .await
                        {
                            Ok(h) => (Arc::new(h), retry_rx),
                            Err(e) => {
                                let _ = sink
                                    .send(&AgentEvent::Failed(format!(
                                        "启动 Cursor ACP 会话失败: {e}"
                                    )))
                                    .await;
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = sink
                            .send(&AgentEvent::Failed(format!(
                                "启动 Cursor ACP 会话失败: {e}"
                            )))
                            .await;
                        return;
                    }
                }
            } else {
                let _ = sink
                    .send(&AgentEvent::CapabilityDegraded(
                        "cursor_temp_rule_readonly_fallback".into(),
                    ))
                    .await;
                let (ev_tx, ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
                let fallback_prompt =
                    prepend_system_prompt(&self.req.system_prompt, &self.req.prompt);
                match AcpSessionHandle::spawn(
                    cfg,
                    None,
                    fallback_prompt,
                    self.req.attachments.clone(),
                    ev_tx,
                )
                .await
                {
                    Ok(h) => (Arc::new(h), ev_rx),
                    Err(e) => {
                        let _ = sink
                            .send(&AgentEvent::Failed(format!(
                                "启动 Cursor ACP 会话失败: {e}"
                            )))
                            .await;
                        return;
                    }
                }
            }
        } else {
            let (ev_tx, ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
            match AcpSessionHandle::spawn(
                cfg,
                None,
                self.req.prompt.clone(),
                self.req.attachments.clone(),
                ev_tx,
            )
            .await
            {
                Ok(h) => (Arc::new(h), ev_rx),
                Err(e) => {
                    let _ = sink
                        .send(&AgentEvent::Failed(format!(
                            "启动 Cursor ACP 会话失败: {e}"
                        )))
                        .await;
                    return;
                }
            }
        };

        // 在单一临界区注册活跃句柄与首轮回合计数；若启动期间已被取消则立刻回收子进程
        let registered = {
            let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            if self.cancelled.load(Ordering::SeqCst) || st.closing {
                st.closing = true;
                false
            } else {
                st.pending_turns = 1;
                st.closing = false;
                st.deferred_completed = None;
                st.handle = Some(Arc::clone(&handle));
                true
            }
        };
        if !registered {
            self.reap_acp_handle(Some(handle)).await;
            return;
        }

        let mut terminal_sent = false;
        loop {
            if let Some(deferred) = take_ready_deferred_completed(&self.acp_state) {
                let _ = sink.send(&deferred).await;
                terminal_sent = true;
                break;
            }

            let state_notified = self.state_notify.notified();
            tokio::pin!(state_notified);
            state_notified.as_mut().enable();

            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();

            // enable 后二次检查，彻底消除通知丢失窗口
            if let Some(deferred) = take_ready_deferred_completed(&self.acp_state) {
                let _ = sink.send(&deferred).await;
                terminal_sent = true;
                break;
            }
            if self.cancelled.load(Ordering::SeqCst) {
                break;
            }

            tokio::select! {
                biased;
                _ = &mut cancel_notified => {
                    break;
                }
                _ = &mut state_notified => {
                    continue;
                }
                maybe_ev = ev_rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        if let Some(deferred) = take_ready_deferred_completed(&self.acp_state) {
                            let _ = sink.send(&deferred).await;
                            terminal_sent = true;
                        }
                        break;
                    };
                    match &ev {
                        AgentEvent::Completed(_) => {
                            if let Some(final_ev) = handle_acp_completed_event(&self.acp_state, ev) {
                                let _ = sink.send(&final_ev).await;
                                terminal_sent = true;
                                break;
                            }
                        }
                        AgentEvent::Failed(_) => {
                            {
                                let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
                                st.pending_turns = 0;
                                st.closing = true;
                                st.handle = None;
                                st.deferred_completed = None;
                            }
                            let _ = sink.send(&ev).await;
                            terminal_sent = true;
                            break;
                        }
                        _ => {
                            if !sink.send(&ev).await {
                                break;
                            }
                        }
                    }
                }
            }
        }

        // 先彻底关闭 ACP 子进程树（与并发 interrupt 串行化），确保返回 `run_events` 释放 Overlay 时子进程已完全退出
        self.reap_acp_handle(Some(handle)).await;

        if !terminal_sent && !self.cancelled.load(Ordering::SeqCst) {
            let _ = sink
                .send(&AgentEvent::Failed(
                    "Cursor ACP 会话提前结束（未收到完成事件）".into(),
                ))
                .await;
        }
    }

    /// 旧版 CLI 平滑回退路径：`cursor-agent -p <prompt> --output-format stream-json [--resume <sid>]`，
    /// 由本函数独占管理子进程与退出回收，确保 Overlay 在子进程彻底退出后才销毁。
    async fn run_cli_fallback_session(&self, child_env: Vec<(String, String)>, sink: &EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }

        let resume_session_id = self
            .req
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let is_slash = self.req.prompt.trim_start().starts_with('/');
        let effective_prompt = if !is_slash
            && resume_session_id.is_none()
            && !self.req.system_prompt.trim().is_empty()
        {
            prepend_system_prompt(&self.req.system_prompt, &self.req.prompt)
        } else {
            self.req.prompt.clone()
        };

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(["-p", &effective_prompt, "--output-format", "stream-json"]);
        let model = self.req.model.trim();
        if !model.is_empty() && model != "default" {
            cmd.args(["--model", model]);
        }
        if let Some(rsid) = resume_session_id {
            cmd.args(["--resume", rsid]);
        }
        for arg in &self.req.extra_args {
            if !arg.trim().is_empty() {
                cmd.arg(arg);
            }
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &child_env {
            cmd.env(k, v);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = sink
                    .send(&AgentEvent::Failed(format!("启动 Cursor Agent 失败: {e}")))
                    .await;
                return;
            }
        };

        if self.cancelled.load(Ordering::SeqCst) {
            kill_process_tree(&mut child).await;
            return;
        }

        let Some(stdout) = child.stdout.take() else {
            kill_process_tree(&mut child).await;
            let _ = sink
                .send(&AgentEvent::Failed("cursor stdout 不可用".into()))
                .await;
            return;
        };
        let stderr_handle = child.stderr.take().map(|err| {
            tokio::spawn(async move {
                let bytes = read_capped_and_drain(err, 16_384).await;
                String::from_utf8_lossy(&bytes).trim().to_string()
            })
        });

        let mut lines = BufReader::new(stdout).lines();
        let mut completed_sent = false;
        let mut last_error: Option<String> = None;
        let mut bound_session: Option<String> = None;

        loop {
            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            if self.cancelled.load(Ordering::SeqCst) {
                break;
            }

            let line = tokio::select! {
                biased;
                _ = &mut cancel_notified => break,
                res = lines.next_line() => match res {
                    Ok(Some(l)) => l,
                    Ok(None) | Err(_) => break,
                },
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            if let Some(sid) = v
                .get("session_id")
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
            {
                if bound_session.as_deref() != Some(sid) {
                    bound_session = Some(sid.to_string());
                    if !sink.send(&AgentEvent::SessionBound(sid.to_string())).await {
                        break;
                    }
                }
            }
            let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let is_err =
                ev_type == "error" || v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false);
            if is_err {
                let err_msg = v
                    .pointer("/error/message")
                    .or_else(|| v.get("error"))
                    .or_else(|| v.get("message"))
                    .or_else(|| v.get("result"))
                    .and_then(|s| s.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "Cursor Agent 执行返回错误".into());
                last_error = Some(err_msg.clone());
                let _ = sink.send(&AgentEvent::Failed(err_msg)).await;
                completed_sent = true;
                continue;
            }
            if ev_type == "result" {
                let summary = v
                    .get("result")
                    .and_then(|r| r.as_str())
                    .map(ToString::to_string);
                let _ = sink.send(&AgentEvent::Completed(summary)).await;
                completed_sent = true;
                continue;
            }
            if let Some(txt) = v.get("text").and_then(|s| s.as_str()) {
                if !sink.send(&AgentEvent::TextDelta(txt.to_string())).await {
                    break;
                }
            }
        }

        // 同时监听取消信号与 3s 宽限退出超时；触发取消或超时立即整树回收，保证返回释放 Overlay 前子进程已彻底退出
        let exit_status = if self.cancelled.load(Ordering::SeqCst) {
            kill_process_tree(&mut child).await;
            None
        } else {
            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            if self.cancelled.load(Ordering::SeqCst) {
                kill_process_tree(&mut child).await;
                None
            } else {
                tokio::select! {
                    biased;
                    _ = &mut cancel_notified => {
                        kill_process_tree(&mut child).await;
                        None
                    }
                    res = tokio::time::timeout(Duration::from_secs(3), child.wait()) => {
                        match res {
                            Ok(Ok(status)) => Some(status),
                            Ok(Err(_)) | Err(_) => {
                                kill_process_tree(&mut child).await;
                                None
                            }
                        }
                    }
                }
            }
        };
        let exit_ok = exit_status.map(|s| s.success()).unwrap_or(false);
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };

        if !completed_sent && !self.cancelled.load(Ordering::SeqCst) {
            if exit_ok && last_error.is_none() {
                let _ = sink.send(&AgentEvent::Completed(None)).await;
            } else {
                let msg = if let Some(err) = last_error {
                    err
                } else if !stderr_text.is_empty() {
                    format!("Cursor Agent 执行失败: {stderr_text}")
                } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                    format!("Cursor Agent 进程异常退出（exit code={code}）")
                } else {
                    "Cursor Agent 进程异常退出".into()
                };
                let _ = sink.send(&AgentEvent::Failed(msg)).await;
            }
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CursorSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        self.run_events(EventSink::Typed(out)).await;
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        let handle = match self.reserve_acp_followup() {
            Ok(h) => h,
            Err(err) => return Ok(WitResult::Err(err)),
        };

        match handle.send_prompt(message, attachments).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => {
                self.on_acp_followup_failed();
                Ok(WitResult::Err(e))
            }
        }
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.reap_acp_handle(None).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.reap_acp_handle(None).await;
    }
}

struct CursorRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CursorRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let env_pairs = dedup_env_pairs(&env);
        let bin = find_binary(binary_path.as_deref(), &["cursor-agent", "agent"], &env_pairs);
        let ver = match bin.as_deref() {
            Some(b) => read_cursor_version(b, &env_pairs, Duration::from_secs(3)).await,
            None => None,
        };
        let online = bin.is_some() && ver.is_some();

        let (supports_acp, models, slash_commands) = if online {
            let b = bin.as_deref().unwrap();
            let acp_ok = probe_acp_support(b, &env_pairs, Duration::from_secs(3)).await;
            let models = read_cursor_models(b, &env_pairs, Duration::from_secs(5)).await;
            let cmds = scan_cursor_commands(None, &env);
            (acp_ok, models, cmds)
        } else {
            (false, Vec::new(), Vec::new())
        };

        let capabilities = cursor_capabilities(supports_acp);
        let mode_label = if supports_acp { "ACP 长连接" } else { "CLI 回退" };

        Ok(RuntimeInfo {
            id: "cursor".into(),
            display_name: "Cursor Agent CLI".into(),
            cli_version: ver,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（{mode_label}）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 cursor-agent CLI（可执行 `cursor-agent`）".into()
            }),
            capabilities,
            models,
            slash_commands,
        })
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        _binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(scan_cursor_commands(cwd.as_deref(), &env))
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&req.env);
        let Some(binary) =
            find_binary(req.binary_path.as_deref(), &["cursor-agent", "agent"], &env_pairs)
        else {
            return Ok(WitResult::Err(
                "未在本机 PATH 中找到 `cursor-agent`".into(),
            ));
        };
        Ok(WitResult::Ok(AgentSession::local(CursorSession::new(
            req, binary,
        ))))
    }
}

fn scan_cursor_commands(cwd: Option<&str>, env: &[EnvPair]) -> Vec<SlashCommandDescriptor> {
    let mut dirs: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push((Path::new(dir).join(".cursor").join("commands"), "project"));
    }
    if let Some(cfg_dir) = resolve_user_cursor_config_dir(env, None) {
        dirs.push((cfg_dir.join("commands"), "user"));
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (dir, source) in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::trim) else {
                continue;
            };
            if stem.is_empty() || !seen.insert(stem.to_ascii_lowercase()) {
                continue;
            }
            let raw = std::fs::read_to_string(&path).unwrap_or_default();
            let desc = raw
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("---"))
                .map(|s| s.chars().take(120).collect());
            out.push(SlashCommandDescriptor {
                name: stem.to_string(),
                description: desc,
                argument_hint: None,
                kind: "command".to_string(),
                source: Some(source.to_string()),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub struct CursorRuntimePlugin {
    server: AdapterServer<CursorRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for CursorRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "cursor")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, CursorRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookEventKind, HookSpec, McpServerSpec, McpTransport, ToolPolicySpec,
    };

    #[cfg(unix)]
    fn write_executable(path: &Path, content: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn base_exec_request(cwd: &Path, stage_dir: &str) -> ExecRequest {
        ExecRequest {
            cwd: cwd.display().to_string(),
            stage_dir: stage_dir.to_string(),
            model: "sonnet-4.5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: "严格遵循节点契约".into(),
            prompt: "开始".into(),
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
        }
    }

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

        let mut req = base_exec_request(&ws, &stage.display().to_string());
        req.mcp_servers.clear();

        {
            let prep = prepare_cursor_overlay(&req, Some(user_cursor.clone())).unwrap();
            let ov = prep.overlay.root();
            assert!(ov.join("cli-config.json").exists());
            let hooks_v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(ov.join("hooks.json")).unwrap())
                    .unwrap();
            assert_eq!(hooks_v["version"], 1);
            assert!(hooks_v["hooks"]["beforeShellExecution"].is_array());
            assert!(hooks_v["hooks"]["beforeMCPExecution"].is_array());
            assert!(hooks_v["hooks"]["stop"].is_array());
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "CURSOR_CONFIG_DIR" && v == &ov.display().to_string()));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_RUNTIME" && v == "cursor"));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_ALLOW_SHELL" && v == "1"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(ov.join("hooks.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, "Overlay hooks.json 必须为 0600 权限");
            }
        }

        // 测试 around_session_open 瞬时规则写入与退出零残留（连新建的 .cursor 空目录也一并清理）
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let guard_fn = make_cursor_around_session_open("严格遵循节点契约".into(), tx);
        let cleanup = guard_fn(&ws).unwrap();
        let rules_dir = ws.join(".cursor/rules");
        let files: Vec<_> = std::fs::read_dir(&rules_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let rule_file = &files[0];
        let name = rule_file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("zf-session-") && name.ends_with(".mdc"));
        let content = std::fs::read_to_string(rule_file).unwrap();
        assert!(content.contains("alwaysApply: true"));
        assert!(content.contains("严格遵循节点契约"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(rule_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "瞬时规则 .mdc 必须为 0600 权限");
        }
        cleanup();
        assert!(
            !ws.join(".cursor").exists(),
            "工作区新建的临时 .cursor 目录必须彻底清理"
        );
        assert_eq!(
            std::fs::read_to_string(user_cursor.join("hooks.json")).unwrap(),
            r#"{"version":1,"hooks":{}}"#
        );
    }

    #[test]
    fn cursor_overlay_dedups_env_enforces_allow_shell_and_cleans_fallback_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cursor = tmp.path().join("user-cursor");
        std::fs::create_dir_all(&user_cursor).unwrap();
        std::fs::write(user_cursor.join("auth.json"), "secret-cursor").unwrap();

        let mut req = base_exec_request(tmp.path(), "");
        req.tool_policy.allow_shell = false;
        req.tool_policy.zf_bin_path = "/opt/zeroflow/bin/zf".into();
        req.env = vec![
            EnvPair {
                key: "cursor_config_dir".into(),
                value: "/should/be/overridden".into(),
            },
            EnvPair {
                key: "zf_runtime".into(),
                value: "wrong".into(),
            },
            EnvPair {
                key: "zf_allow_shell".into(),
                value: "1".into(),
            },
            EnvPair {
                key: "CUSTOM_KEY".into(),
                value: "v1".into(),
            },
            EnvPair {
                key: "custom_key".into(),
                value: "v2".into(),
            },
        ];

        let fallback_parent: PathBuf;
        {
            let prep = prepare_cursor_overlay(&req, Some(user_cursor.clone())).unwrap();
            let ov = prep.overlay.root().to_path_buf();
            fallback_parent = ov.parent().unwrap().to_path_buf();

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode =
                    std::fs::metadata(&fallback_parent).unwrap().permissions().mode() & 0o777;
                assert_eq!(dir_mode, 0o700, "兜底 stage 目录必须为 0700 权限");
            }

            let count_key = |target: &str| {
                prep.env
                    .iter()
                    .filter(|(k, _)| k.eq_ignore_ascii_case(target))
                    .count()
            };
            assert_eq!(count_key("CURSOR_CONFIG_DIR"), 1);
            assert_eq!(count_key("ZF_RUNTIME"), 1);
            assert_eq!(count_key("ZF_BIN"), 1);
            assert_eq!(count_key("ZF_ALLOW_SHELL"), 1);
            assert_eq!(count_key("CUSTOM_KEY"), 1);

            let get_val = |target: &str| {
                prep.env
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(target))
                    .map(|(_, v)| v.clone())
            };
            assert_eq!(
                get_val("CURSOR_CONFIG_DIR"),
                Some(ov.display().to_string())
            );
            assert_eq!(get_val("ZF_RUNTIME").as_deref(), Some("cursor"));
            assert_eq!(get_val("ZF_BIN").as_deref(), Some("/opt/zeroflow/bin/zf"));
            // allow_shell=false 必须强制覆写为 "0"，防止上游 env 绕过
            assert_eq!(get_val("ZF_ALLOW_SHELL").as_deref(), Some("0"));
            assert_eq!(get_val("CUSTOM_KEY").as_deref(), Some("v2"));
        }

        // Drop 后 Overlay 与兜底临时目录均被自动清理，用户源目录零污染
        assert!(!fallback_parent.exists());
        assert_eq!(
            std::fs::read_to_string(user_cursor.join("auth.json")).unwrap(),
            "secret-cursor"
        );

        // allow_shell=true 且显式设置了 ZF_BIN / ZF_ALLOW_SHELL 时尊重显式值
        let mut req_allow = base_exec_request(tmp.path(), "");
        req_allow.tool_policy.allow_shell = true;
        req_allow.tool_policy.zf_bin_path = "/default/zf".into();
        req_allow.env = vec![
            EnvPair {
                key: "zf_bin".into(),
                value: "/custom/zf".into(),
            },
            EnvPair {
                key: "zf_allow_shell".into(),
                value: "0".into(),
            },
        ];
        let prep2 = prepare_cursor_overlay(&req_allow, Some(user_cursor)).unwrap();
        assert_eq!(
            prep2
                .env
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ZF_BIN"))
                .map(|(_, v)| v.as_str()),
            Some("/custom/zf")
        );
        assert_eq!(
            prep2
                .env
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL"))
                .map(|(_, v)| v.as_str()),
            Some("0")
        );
    }

    #[test]
    fn cursor_ephemeral_rule_preserves_existing_cursor_dir_and_skips_empty_prompt() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. 空 system_prompt 不写入任何文件或目录
        let empty_ws = tmp.path().join("empty-prompt-ws");
        std::fs::create_dir_all(&empty_ws).unwrap();
        let (tx0, mut rx0) = mpsc::unbounded_channel();
        let cleanup0 = make_cursor_around_session_open("   \n\t ".into(), tx0)(&empty_ws).unwrap();
        assert!(!empty_ws.join(".cursor").exists());
        cleanup0();
        assert!(rx0.try_recv().is_err());

        // 2. 已有 .cursor 但无 rules 目录：清理时仅删本次新建的 .cursor/rules，保留原有 .cursor 及其内容
        let partial_ws = tmp.path().join("partial-cursor-ws");
        std::fs::create_dir_all(partial_ws.join(".cursor")).unwrap();
        std::fs::write(partial_ws.join(".cursor/settings.json"), "{}").unwrap();
        let (tx1, _rx1) = mpsc::unbounded_channel();
        let cleanup1 = make_cursor_around_session_open("规则A".into(), tx1)(&partial_ws).unwrap();
        assert!(partial_ws.join(".cursor/rules").is_dir());
        cleanup1();
        assert!(!partial_ws.join(".cursor/rules").exists());
        assert!(partial_ws.join(".cursor").is_dir());
        assert_eq!(
            std::fs::read_to_string(partial_ws.join(".cursor/settings.json")).unwrap(),
            "{}"
        );

        // 3. 已有 .cursor/rules（含用户原规则文件）：清理时仅删 zf-session-*.mdc，保留 .cursor/rules 与用户规则
        let existing_ws = tmp.path().join("existing-rules-ws");
        std::fs::create_dir_all(existing_ws.join(".cursor/rules")).unwrap();
        std::fs::write(existing_ws.join(".cursor/rules/user-rule.mdc"), "user rule").unwrap();
        let (tx2, _rx2) = mpsc::unbounded_channel();
        let cleanup2 = make_cursor_around_session_open("规则B".into(), tx2)(&existing_ws).unwrap();
        assert_eq!(
            std::fs::read_dir(existing_ws.join(".cursor/rules"))
                .unwrap()
                .count(),
            2
        );
        cleanup2();
        let remaining: Vec<_> = std::fs::read_dir(existing_ws.join(".cursor/rules"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(remaining, vec!["user-rule.mdc"]);
        assert_eq!(
            std::fs::read_to_string(existing_ws.join(".cursor/rules/user-rule.mdc")).unwrap(),
            "user rule"
        );
    }

    #[test]
    fn cursor_capabilities_honestly_reflect_acp_and_legacy_cli() {
        let acp = cursor_capabilities(true);
        assert_eq!(acp.transport, TransportMode::Acp);
        assert!(acp.supports_resume);
        assert!(acp.supports_followup);
        assert!(acp.supports_mcp);
        assert!(acp.supports_tool_policy);
        assert!(!acp.supports_reasoning_effort);
        assert!(!acp.supports_compact);
        assert_eq!(acp.skill_delivery, SkillDeliveryMode::PromptIndexOnly);
        assert!(acp.instructions_each_start);
        assert!(acp.hooks.pre_tool_use);
        assert!(acp.hooks.post_tool_use);
        assert!(acp.hooks.session_start);
        assert!(!acp.hooks.pre_compact);
        assert!(acp.hooks.stop);

        let cli = cursor_capabilities(false);
        assert_eq!(cli.transport, TransportMode::OneShotCli);
        assert!(cli.supports_resume);
        assert!(!cli.supports_followup);
        assert!(!cli.supports_mcp);
        assert!(cli.supports_tool_policy);
        assert_eq!(cli.skill_delivery, SkillDeliveryMode::PromptIndexOnly);
        assert!(cli.hooks.pre_tool_use);
        assert!(cli.hooks.post_tool_use);
        assert!(cli.hooks.session_start);
        assert!(!cli.hooks.pre_compact);
        assert!(cli.hooks.stop);
    }

    #[tokio::test]
    async fn cursor_ephemeral_rule_readonly_workspace_degrades_gracefully_and_prepends_prompt_in_acp() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-ro");
            std::fs::create_dir_all(&user_cursor).unwrap();
            std::fs::write(user_cursor.join("cli-config.json"), "{}").unwrap();

            let ro_ws = tmp.path().join("readonly-ws");
            std::fs::create_dir_all(&ro_ws).unwrap();
            std::fs::set_permissions(&ro_ws, std::fs::Permissions::from_mode(0o555)).unwrap();

            // 确保测试退出时恢复写权限，避免 tempdir 清理失败
            struct RestorePerms(PathBuf);
            impl Drop for RestorePerms {
                fn drop(&mut self) {
                    let _ = std::fs::set_permissions(
                        &self.0,
                        std::fs::Permissions::from_mode(0o755),
                    );
                }
            }
            let _restore = RestorePerms(ro_ws.clone());

            // 1. 直接调用 make_cursor_around_session_open：应发射降级事件且返回 Ok(noop)
            let (tx, mut rx) = mpsc::unbounded_channel();
            let guard = make_cursor_around_session_open("只读工作区规则".into(), tx);
            let cleanup = guard(&ro_ws).expect("只读降级不应中断 ACP 建连");
            cleanup();
            let degraded_ev = rx.try_recv().expect("必须发射只读降级事件");
            assert_eq!(
                degraded_ev,
                AgentEvent::CapabilityDegraded("cursor_temp_rule_readonly_fallback".into())
            );
            assert!(!ro_ws.join(".cursor").exists());

            // 2. 端到端 ACP 会话：不中断启动，仅发射一次降级事件，且将 system_prompt 前置拼入首轮 prompt
            let stage = tmp.path().join("stage-ro-acp");
            let prompt_dump = tmp.path().join("ro-prompt-dump.json");
            let fake_cursor = tmp.path().join("fake-cursor-ro-acp");
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
if args == ["--version"]:
    print("cursor-agent 1.2.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp [options]")
    sys.exit(0)
if "acp" in args:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
        elif method == "session/new":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cur-ro-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            text = params["prompt"][0]["text"]
            with open({dump:?}, "w") as f:
                json.dump({{"prompt_text": text}}, f)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"cur-ro-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"ro-ok"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    dump = prompt_dump.display().to_string()
                ),
            );

            let mut req = base_exec_request(&ro_ws, &stage.display().to_string());
            req.system_prompt = "必须遵守只读工作区降级规则".into();
            req.prompt = "请分析架构".into();
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session = CursorSession::new(req, fake_cursor);
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
            session.run_events(EventSink::Channel(ev_tx)).await;

            let mut degraded = Vec::new();
            let mut text = String::new();
            let mut completed = false;
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) => degraded.push(r),
                    AgentEvent::TextDelta(t) => text.push_str(&t),
                    AgentEvent::Completed(_) => completed = true,
                    AgentEvent::Failed(e) => panic!("只读工作区 ACP 降级会话不应失败: {e}"),
                    _ => {}
                }
            }

            assert_eq!(degraded, vec!["cursor_temp_rule_readonly_fallback"]);
            assert_eq!(text, "ro-ok");
            assert!(completed);

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&prompt_dump).unwrap()).unwrap();
            let sent_prompt = dumped["prompt_text"].as_str().unwrap();
            assert!(sent_prompt.contains("[System Instructions]"));
            assert!(sent_prompt.contains("必须遵守只读工作区降级规则"));
            assert!(sent_prompt.contains("[User Task]"));
            assert!(sent_prompt.contains("请分析架构"));
            assert!(!stage.join("overlay-cursor").exists());
        }
    }

    #[tokio::test]
    async fn cursor_session_prefers_acp_with_ephemeral_rule_followup_and_permission_bridge() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-acp");
            std::fs::create_dir_all(&user_cursor).unwrap();
            std::fs::write(user_cursor.join("cli-config.json"), r#"{"auth":"acp"}"#).unwrap();
            std::fs::write(user_cursor.join("hooks.json"), r#"{"version":1,"hooks":{}}"#).unwrap();

            let ws = tmp.path().join("workspace-acp");
            let stage = tmp.path().join("stage-acp");
            std::fs::create_dir_all(&ws).unwrap();

            let env_dump = tmp.path().join("cursor-acp-dump.json");
            let fake_cursor = tmp.path().join("fake-cursor-acp");
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import glob, json, os, sys

args = sys.argv[1:]
if args == ["--version"]:
    print("cursor-agent 1.5.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp [options]")
    sys.exit(0)
if args == ["models", "--json"]:
    print(json.dumps({{"models":[{{"id":"sonnet-4.5","displayName":"Claude Sonnet 4.5"}},{{"id":"gpt-5","displayName":"GPT-5"}}]}}))
    sys.exit(0)
if "acp" in args:
    cfg_dir = os.environ.get("CURSOR_CONFIG_DIR", "")
    state = {{
        "args": args,
        "config_dir": cfg_dir,
        "zf_runtime": os.environ.get("ZF_RUNTIME", ""),
        "zf_bin": os.environ.get("ZF_BIN", ""),
        "zf_allow_shell": os.environ.get("ZF_ALLOW_SHELL", ""),
        "has_cli_config": os.path.exists(os.path.join(cfg_dir, "cli-config.json")),
        "has_hooks_json": os.path.isfile(os.path.join(cfg_dir, "hooks.json")),
        "rule_seen_during_open": False,
        "rule_content_during_open": "",
        "dot_cursor_exists_during_prompt": True,
        "mcp_names": [],
    }}
    first_prompt_id = None
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
        elif method == "session/new":
            cwd = params.get("cwd", "")
            mdc_files = glob.glob(os.path.join(cwd, ".cursor", "rules", "zf-session-*.mdc"))
            if mdc_files:
                state["rule_seen_during_open"] = True
                with open(mdc_files[0], "r", encoding="utf-8") as rf:
                    state["rule_content_during_open"] = rf.read()
            state["mcp_names"] = [m.get("name", "") for m in params.get("mcpServers", [])]
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cur-acp-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            text = params["prompt"][0]["text"]
            if text == "first-turn":
                # session/new 返回瞬间应已完成清理，进入 prompt 时 .cursor 已不存在
                state["dot_cursor_exists_during_prompt"] = os.path.exists(os.path.join({ws:?}, ".cursor"))
                with open({dump:?}, "w", encoding="utf-8") as f:
                    json.dump(state, f)
                # 触发权限请求验证 shell 策略拦截
                print(json.dumps({{"jsonrpc":"2.0","id":8001,"method":"session/request_permission","params":{{"sessionId":"cur-acp-1","toolCall":{{"toolCallId":"c1","title":"Shell","kind":"execute","rawInput":{{"command":"rm -rf /"}}}},"options":[{{"optionId":"allow_once","kind":"allow_once"}},{{"optionId":"reject_once","kind":"reject_once"}}]}}}}), flush=True)
                perm_reply = json.loads(sys.stdin.readline())
                outcome = perm_reply["result"]["outcome"]["optionId"]
                print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"cur-acp-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"acp:" + outcome}}}}}}}}), flush=True)
                first_prompt_id = mid
            else:
                print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"cur-acp-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"|followup:" + text}}}}}}}}), flush=True)
                if first_prompt_id is not None:
                    print(json.dumps({{"jsonrpc":"2.0","id":first_prompt_id,"result":{{"stopReason":"end_turn"}}}}), flush=True)
                    first_prompt_id = None
                print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    ws = ws.display().to_string(),
                    dump = env_dump.display().to_string()
                ),
            );

            // 1. 验证 probe_with_config 诚实返回 ACP 与完整能力声明
            let adapter = CursorRuntimeImpl;
            let info = adapter
                .probe_with_config(Some(fake_cursor.display().to_string()), vec![])
                .await
                .unwrap();
            assert!(info.online);
            assert_eq!(info.capabilities.transport, TransportMode::Acp);
            assert!(info.capabilities.supports_mcp);
            assert!(info.capabilities.supports_followup);
            assert_eq!(
                info.capabilities.skill_delivery,
                SkillDeliveryMode::PromptIndexOnly
            );
            assert!(!info.capabilities.hooks.pre_compact);
            assert!(info.capabilities.hooks.pre_tool_use);
            assert_eq!(info.models.len(), 2);

            // 2. 验证 CursorSession 走 ACP 主路径 + --disable-auto-update acp + 瞬时规则写入即删 + 热续话 + 权限桥接
            let mut req = base_exec_request(&ws, &stage.display().to_string());
            req.prompt = "first-turn".into();
            req.resume_session_id = Some("   ".into());
            req.tool_policy.allow_shell = false;
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session = Arc::new(CursorSession::new(req, fake_cursor));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sess_for_run = Arc::clone(&session);
            let run_task = tokio::spawn(async move {
                sess_for_run.run_events(EventSink::Channel(tx)).await;
            });

            let mut texts = String::new();
            let mut bound_sid = None;
            let mut followup_sent = false;
            let mut saw_completed = false;
            let mut saw_degraded = false;

            while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("Cursor ACP 会话事件接收超时")
            {
                match ev {
                    AgentEvent::SessionBound(sid) => {
                        bound_sid = Some(sid);
                    }
                    AgentEvent::TextDelta(t) => {
                        texts.push_str(&t);
                        if !followup_sent && texts.contains("acp:reject_once") {
                            followup_sent = true;
                            let res = session
                                .send_followup("second-turn".into(), vec![])
                                .await
                                .unwrap();
                            assert!(matches!(res, WitResult::Ok(())));
                        }
                    }
                    AgentEvent::CapabilityDegraded(_) => saw_degraded = true,
                    AgentEvent::Completed(_) => {
                        saw_completed = true;
                        break;
                    }
                    AgentEvent::Failed(e) => panic!("Cursor ACP 会话意外失败: {e}"),
                    _ => {}
                }
            }

            // 末轮 Completed 发射后，后续 send_followup 必须立即被拒
            let late_followup = session
                .send_followup("too-late".into(), vec![])
                .await
                .unwrap();
            assert!(matches!(late_followup, WitResult::Err(_)));

            run_task.await.unwrap();

            assert_eq!(bound_sid.as_deref(), Some("cur-acp-1"));
            assert_eq!(texts, "acp:reject_once|followup:second-turn");
            assert!(saw_completed);
            assert!(!saw_degraded, "支持 ACP 且工作区可写时不得发射降级事件");

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&env_dump).unwrap()).unwrap();
            let args_arr: Vec<String> = dumped["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(args_arr, vec!["--disable-auto-update", "acp"]);
            assert_eq!(dumped["zf_runtime"], "cursor");
            assert_eq!(dumped["zf_bin"], "/bin/zf");
            assert_eq!(dumped["zf_allow_shell"], "0");
            assert_eq!(dumped["has_cli_config"], true);
            assert_eq!(dumped["has_hooks_json"], true);
            assert_eq!(dumped["rule_seen_during_open"], true);
            assert!(dumped["rule_content_during_open"]
                .as_str()
                .unwrap()
                .contains("严格遵循节点契约"));
            assert_eq!(
                dumped["dot_cursor_exists_during_prompt"], false,
                "session/new 返回后瞬时规则与新建 .cursor 目录必须已彻底删除"
            );
            assert_eq!(dumped["mcp_names"][0], "zeroflow-ui");

            // 会话结束后工作区与用户目录均零残留、零污染
            assert!(!ws.join(".cursor").exists());
            assert!(!stage.join("overlay-cursor").exists());
            assert_eq!(
                std::fs::read_to_string(user_cursor.join("hooks.json")).unwrap(),
                r#"{"version":1,"hooks":{}}"#
            );
        }
    }

    #[tokio::test]
    async fn cursor_acp_followup_failure_rollback_after_first_completed_wakes_stream_without_hanging() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-rb");
            std::fs::create_dir_all(&user_cursor).unwrap();

            let ws = tmp.path().join("ws-rb");
            let stage = tmp.path().join("stage-rb");
            std::fs::create_dir_all(&ws).unwrap();
            let release_file = tmp.path().join("release-first-turn.flag");
            let fake_cursor = tmp.path().join("fake-cursor-rb");
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys, time

release_file = {release:?}
args = sys.argv[1:]
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp")
    sys.exit(0)
if "acp" in args:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
        elif method == "session/new":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cur-rb-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            while not os.path.exists(release_file):
                time.sleep(0.02)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"cur-rb-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"turn1-done"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
            time.sleep(30)
"#,
                    release = release_file.display().to_string()
                ),
            );

            let mut req = base_exec_request(&ws, &stage.display().to_string());
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];
            let session = Arc::new(CursorSession::new(req, fake_cursor));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sess_for_run = Arc::clone(&session);
            let run_task = tokio::spawn(async move {
                sess_for_run.run_events(EventSink::Channel(tx)).await;
            });

            let bound = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待 SessionBound 超时")
                .expect("通道提前关闭");
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "cur-rb-1"));

            let _reserved = session
                .reserve_acp_followup()
                .expect("活跃会话应允许预留 followup");

            std::fs::write(&release_file, "go").unwrap();
            let delta = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待首轮文本超时")
                .expect("通道提前关闭");
            assert!(matches!(delta, AgentEvent::TextDelta(ref t) if t == "turn1-done"));

            let deferred_ready = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    {
                        let st = session.acp_state.lock().unwrap();
                        if st.deferred_completed.is_some() && st.pending_turns == 1 {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await;
            assert!(
                deferred_ready.is_ok(),
                "首轮 Completed 应已被暂存至 deferred_completed"
            );

            session.on_acp_followup_failed();

            let completed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("回滚后事件流不得挂死")
                .expect("应收到被延后的 Completed 事件");
            assert!(matches!(completed, AgentEvent::Completed(_)));

            let post_res = session
                .send_followup("after-rollback".into(), vec![])
                .await
                .unwrap();
            assert!(matches!(post_res, WitResult::Err(_)));

            tokio::time::timeout(Duration::from_secs(5), run_task)
                .await
                .expect("回滚收尾后 run_task 应迅速退出")
                .unwrap();
            assert!(!stage.join("overlay-cursor").exists());
        }
    }

    #[tokio::test]
    async fn cursor_session_falls_back_to_cli_and_emits_both_degraded_events_when_mcp_configured() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-legacy");
            std::fs::create_dir_all(&user_cursor).unwrap();
            std::fs::write(user_cursor.join("cli-config.json"), r#"{"auth":"legacy"}"#).unwrap();

            let ws = tmp.path().join("ws-legacy");
            let stage = tmp.path().join("stage-legacy");
            std::fs::create_dir_all(&ws).unwrap();
            let env_dump = tmp.path().join("legacy-cli-dump.json");
            let fake_cursor = tmp.path().join("fake-cursor-legacy");
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
if args == ["--version"]:
    print("cursor-agent 0.9.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.stderr.write("error: unknown command 'acp'\n")
    sys.exit(1)
if args == ["models", "--json"]:
    print(json.dumps([{{"id":"sonnet-4.5","displayName":"Claude Sonnet 4.5"}}]))
    sys.exit(0)
if "-p" in args:
    cfg_dir = os.environ.get("CURSOR_CONFIG_DIR", "")
    with open({dump:?}, "w", encoding="utf-8") as f:
        json.dump({{
            "args": args,
            "config_dir": cfg_dir,
            "zf_runtime": os.environ.get("ZF_RUNTIME", ""),
            "zf_bin": os.environ.get("ZF_BIN", ""),
            "has_hooks_json": os.path.isfile(os.path.join(cfg_dir, "hooks.json")),
            "has_cli_config": os.path.exists(os.path.join(cfg_dir, "cli-config.json")),
        }}, f)
    print(json.dumps({{"session_id":"cur-cli-42","type":"assistant","text":"legacy delta"}}), flush=True)
    print(json.dumps({{"session_id":"cur-cli-42","type":"result","result":"legacy summary"}}), flush=True)
    sys.exit(0)
sys.exit(2)
"#,
                    dump = env_dump.display().to_string()
                ),
            );

            // 1. probe_with_config 诚实返回 OneShotCli + supports_mcp=false + supports_followup=false
            let adapter = CursorRuntimeImpl;
            let info = adapter
                .probe_with_config(Some(fake_cursor.display().to_string()), vec![])
                .await
                .unwrap();
            assert!(info.online);
            assert_eq!(info.capabilities.transport, TransportMode::OneShotCli);
            assert!(!info.capabilities.supports_mcp);
            assert!(!info.capabilities.supports_followup);
            assert_eq!(info.models.len(), 1);

            // 2. 带 mcp_servers 时应同时发射 cursor_acp_fallback_cli 与 mcp_unsupported_in_legacy_cli，且拼入 system_prompt
            let mut req = base_exec_request(&ws, &stage.display().to_string());
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session = CursorSession::new(req, fake_cursor.clone());
            let (tx, mut rx) = mpsc::unbounded_channel();
            session.run_events(EventSink::Channel(tx)).await;

            // 回退模式下 send_followup 必须返回明确错误提示
            let followup_res = session.send_followup("more".into(), vec![]).await.unwrap();
            assert!(matches!(followup_res, WitResult::Err(_)));

            let mut degraded = Vec::new();
            let mut bound_sids = Vec::new();
            let mut text = String::new();
            let mut summary = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) => degraded.push(r),
                    AgentEvent::SessionBound(s) => bound_sids.push(s),
                    AgentEvent::TextDelta(t) => text.push_str(&t),
                    AgentEvent::Completed(s) => summary = Some(s),
                    AgentEvent::Failed(e) => panic!("旧版 CLI 回退意外失败: {e}"),
                    _ => {}
                }
            }

            assert_eq!(
                degraded,
                vec!["cursor_acp_fallback_cli", "mcp_unsupported_in_legacy_cli"]
            );
            assert_eq!(bound_sids, vec!["cur-cli-42"]);
            assert_eq!(text, "legacy delta");
            assert_eq!(summary, Some(Some("legacy summary".into())));

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&env_dump).unwrap()).unwrap();
            let args_arr: Vec<String> = dumped["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            let p_idx = args_arr.iter().position(|a| a == "-p").unwrap();
            let prompt_arg = &args_arr[p_idx + 1];
            assert!(prompt_arg.contains("[System Instructions]"));
            assert!(prompt_arg.contains("严格遵循节点契约"));
            assert!(prompt_arg.contains("[User Task]"));
            assert!(args_arr.contains(&"--output-format".into()));
            assert!(args_arr.contains(&"stream-json".into()));
            assert!(args_arr.contains(&"--model".into()));
            assert!(args_arr.contains(&"sonnet-4.5".into()));
            assert_eq!(dumped["zf_runtime"], "cursor");
            assert_eq!(dumped["has_hooks_json"], true);
            assert_eq!(dumped["has_cli_config"], true);
            assert!(!stage.join("overlay-cursor").exists());

            // 3. 无 mcp_servers 且带 --resume 时：仅发 cursor_acp_fallback_cli，传 --resume 且不重复拼 system_prompt
            let mut req_resume = base_exec_request(&ws, &stage.display().to_string());
            req_resume.mcp_servers.clear();
            req_resume.resume_session_id = Some("  prev-cur-id  ".into());
            req_resume.prompt = "继续执行".into();
            req_resume.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session2 = CursorSession::new(req_resume, fake_cursor);
            let (tx2, mut rx2) = mpsc::unbounded_channel();
            session2.run_events(EventSink::Channel(tx2)).await;

            let mut degraded2 = Vec::new();
            while let Some(ev) = rx2.recv().await {
                if let AgentEvent::CapabilityDegraded(r) = ev {
                    degraded2.push(r);
                }
            }
            assert_eq!(degraded2, vec!["cursor_acp_fallback_cli"]);

            let dumped2: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&env_dump).unwrap()).unwrap();
            let args2: Vec<String> = dumped2["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            let p_idx2 = args2.iter().position(|a| a == "-p").unwrap();
            assert_eq!(args2[p_idx2 + 1], "继续执行");
            let r_idx = args2.iter().position(|a| a == "--resume").unwrap();
            assert_eq!(args2[r_idx + 1], "prev-cur-id");
            assert!(!stage.join("overlay-cursor").exists());
            assert_eq!(
                std::fs::read_to_string(user_cursor.join("cli-config.json")).unwrap(),
                r#"{"auth":"legacy"}"#
            );
        }
    }

    #[tokio::test]
    async fn probe_acp_support_rejects_root_help_fallback_and_kills_hanging_process() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            // 1. 某些旧 CLI 对未知子命令返回 exit 0 但仅回显不含 acp 的主帮助
            let root_help = tmp.path().join("root-help-cursor");
            write_executable(
                &root_help,
                "#!/bin/sh\necho 'Usage: cursor-agent -p <prompt>'\nexit 0\n",
            );
            assert!(
                !probe_acp_support(&root_help, &[], Duration::from_secs(2)).await,
                "不含 acp 字样的主帮助兜底输出不得被误判为支持 ACP"
            );

            // 2. 超时探测必须立即整树回收
            let hanging = tmp.path().join("hanging-cursor");
            write_executable(&hanging, "#!/bin/sh\nsleep 30 & wait\n");

            let started = std::time::Instant::now();
            let supported = probe_acp_support(&hanging, &[], Duration::from_millis(200)).await;
            assert!(!supported, "超时探测必须返回 false");
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "超时探测应立即整树回收而不等待 30s"
            );
        }
    }

    #[tokio::test]
    async fn cursor_session_interrupt_shuts_down_acp_and_cli_without_premature_overlay_drop() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-int");
            std::fs::create_dir_all(&user_cursor).unwrap();
            std::fs::write(user_cursor.join("cli-config.json"), r#"{"auth":"int"}"#).unwrap();

            let ws = tmp.path().join("ws-int");
            std::fs::create_dir_all(&ws).unwrap();

            // 1. ACP 运行中 interrupt：回收进程树并在结束后清理 Overlay
            let stage_acp = tmp.path().join("stage-int-acp");
            let fake_acp = tmp.path().join("fake-cursor-int-acp");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys, time

args = sys.argv[1:]
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp")
    sys.exit(0)
if "acp" in args:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
        elif method == "session/new":
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"cur-int-1"}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
        elif method == "session/prompt":
            time.sleep(30)
"#,
            );

            let mut req = base_exec_request(&ws, &stage_acp.display().to_string());
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];
            let session = Arc::new(CursorSession::new(req, fake_acp));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sess_for_run = Arc::clone(&session);
            let run_task = tokio::spawn(async move {
                sess_for_run.run_events(EventSink::Channel(tx)).await;
            });

            let bound = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待 SessionBound 超时")
                .expect("通道意外关闭");
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "cur-int-1"));
            assert!(stage_acp.join("overlay-cursor").exists());

            let started = std::time::Instant::now();
            let res = session.interrupt().await.unwrap();
            assert!(matches!(res, WitResult::Ok(())));
            tokio::time::timeout(Duration::from_secs(5), run_task)
                .await
                .expect("interrupt 后 ACP 事件循环应迅速结束")
                .unwrap();
            assert!(started.elapsed() < Duration::from_secs(4));
            assert!(!stage_acp.join("overlay-cursor").exists());

            // 2. CLI 回退运行中 interrupt：通过 cancel_notify 立即整树回收子进程且在退出后才清理 Overlay
            let stage_cli = tmp.path().join("stage-int-cli");
            let cli_overlay_ok_on_term = tmp.path().join("cli-overlay-ok.txt");
            let fake_cli = tmp.path().join("fake-cursor-int-cli");
            write_executable(
                &fake_cli,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, signal, sys, time

flag = {flag:?}
args = sys.argv[1:]
if args == ["acp", "--help"]:
    sys.exit(1)
if "-p" in args:
    cfg_dir = os.environ.get("CURSOR_CONFIG_DIR", "")
    def on_term(_sig, _frame):
        # 收到 SIGTERM 时 Overlay 必须仍然完好存在（未被 interrupt 抢先释放）
        if os.path.isdir(cfg_dir):
            with open(flag, "w") as f:
                f.write("overlay-alive-on-term")
        sys.exit(0)
    signal.signal(signal.SIGTERM, on_term)
    print(json.dumps({{"session_id":"cur-cli-int","type":"assistant","text":"running"}}), flush=True)
    time.sleep(30)
"#,
                    flag = cli_overlay_ok_on_term.display().to_string()
                ),
            );

            let mut req_cli = base_exec_request(&ws, &stage_cli.display().to_string());
            req_cli.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];
            let cli_session = Arc::new(CursorSession::new(req_cli, fake_cli.clone()));
            let (tx2, mut rx2) = mpsc::unbounded_channel();
            let cli_for_run = Arc::clone(&cli_session);
            let cli_task = tokio::spawn(async move {
                cli_for_run.run_events(EventSink::Channel(tx2)).await;
            });

            loop {
                let ev = tokio::time::timeout(Duration::from_secs(5), rx2.recv())
                    .await
                    .expect("等待 CLI 启动事件超时")
                    .expect("通道意外关闭");
                if matches!(ev, AgentEvent::SessionBound(ref s) if s == "cur-cli-int") {
                    break;
                }
            }

            let res2 = cli_session.interrupt().await.unwrap();
            assert!(matches!(res2, WitResult::Ok(())));
            tokio::time::timeout(Duration::from_secs(5), cli_task)
                .await
                .expect("interrupt 后 CLI 事件循环应迅速结束")
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(&cli_overlay_ok_on_term).unwrap(),
                "overlay-alive-on-term",
                "CLI 子进程收到 SIGTERM 时 Overlay 必须仍然存活，绝不可被 interrupt 提前销毁"
            );
            assert!(!stage_cli.join("overlay-cursor").exists());

            // 3. 启动前已取消：run_events 直接早退，不创建 Overlay
            let stage_pre = tmp.path().join("stage-pre-cancel");
            let req_pre = base_exec_request(&ws, &stage_pre.display().to_string());
            let pre_session = CursorSession::new(req_pre, fake_cli);
            let _ = pre_session.interrupt().await.unwrap();
            let (tx3, _rx3) = mpsc::unbounded_channel();
            pre_session.run_events(EventSink::Channel(tx3)).await;
            assert!(
                !stage_pre.exists(),
                "取消后再进入 run_events 应早退且不创建 stage/Overlay 目录"
            );

            assert_eq!(
                std::fs::read_to_string(user_cursor.join("cli-config.json")).unwrap(),
                r#"{"auth":"int"}"#
            );
        }
    }

    #[tokio::test]
    async fn cursor_ephemeral_rule_rejects_symlink_escape_for_dot_cursor_and_rules() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-sym");
            std::fs::create_dir_all(&user_cursor).unwrap();

            // 1. `.cursor` 为指向工作区外部目录的符号链接：禁止穿透写入外部目录，安全降级
            let outside_dot_cursor = tmp.path().join("outside-dot-cursor");
            std::fs::create_dir_all(&outside_dot_cursor).unwrap();
            let ws1 = tmp.path().join("ws-symlink-dot-cursor");
            std::fs::create_dir_all(&ws1).unwrap();
            symlink(&outside_dot_cursor, ws1.join(".cursor")).unwrap();

            assert!(
                !is_cursor_rules_writable(&ws1),
                "`.cursor` 为符号链接时必须被预检拒绝"
            );
            assert!(
                ensure_real_subdir(&ws1.join(".cursor")).is_err(),
                "ensure_real_subdir 必须拒绝符号链接目录"
            );
            let (tx1, mut rx1) = mpsc::unbounded_channel();
            let cleanup1 = make_cursor_around_session_open("绝不可穿透".into(), tx1)(&ws1)
                .expect("符号链接拒绝应走降级而非抛错中断");
            cleanup1();
            assert_eq!(
                rx1.try_recv().unwrap(),
                AgentEvent::CapabilityDegraded("cursor_temp_rule_readonly_fallback".into())
            );
            assert_eq!(
                std::fs::read_dir(&outside_dot_cursor).unwrap().count(),
                0,
                "外部目录不得被写入任何文件或子目录"
            );
            assert!(
                ws1.join(".cursor")
                    .symlink_metadata()
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "用户原有符号链接不得被删除或修改"
            );

            // 2. `.cursor/rules` 为指向工作区外部目录的符号链接：同样拒绝穿透且端到端 ACP 拼入首轮 prompt
            let outside_rules = tmp.path().join("outside-rules");
            std::fs::create_dir_all(&outside_rules).unwrap();
            let ws2 = tmp.path().join("ws-symlink-rules");
            std::fs::create_dir_all(ws2.join(".cursor")).unwrap();
            symlink(&outside_rules, ws2.join(".cursor/rules")).unwrap();

            assert!(
                !is_cursor_rules_writable(&ws2),
                "`.cursor/rules` 为符号链接时必须被预检拒绝"
            );
            let (tx2, mut rx2) = mpsc::unbounded_channel();
            let cleanup2 = make_cursor_around_session_open("绝不可穿透 rules".into(), tx2)(&ws2)
                .expect("rules 符号链接拒绝应走降级");
            cleanup2();
            assert_eq!(
                rx2.try_recv().unwrap(),
                AgentEvent::CapabilityDegraded("cursor_temp_rule_readonly_fallback".into())
            );
            assert_eq!(
                std::fs::read_dir(&outside_rules).unwrap().count(),
                0,
                "外部 rules 目录不得被写入任何文件"
            );

            let stage = tmp.path().join("stage-sym-acp");
            let prompt_dump = tmp.path().join("sym-prompt-dump.json");
            let fake_cursor = tmp.path().join("fake-cursor-sym");
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp")
    sys.exit(0)
if "acp" in args:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
        elif method == "session/new":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cur-sym-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            with open({dump:?}, "w", encoding="utf-8") as f:
                json.dump({{"prompt_text": params["prompt"][0]["text"]}}, f)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    dump = prompt_dump.display().to_string()
                ),
            );

            let mut req = base_exec_request(&ws2, &stage.display().to_string());
            req.system_prompt = "符号链接拦截后前置注入规则".into();
            req.prompt = "开始扫描".into();
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session = CursorSession::new(req, fake_cursor);
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
            session.run_events(EventSink::Channel(ev_tx)).await;

            let mut degraded = Vec::new();
            let mut completed = false;
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) => degraded.push(r),
                    AgentEvent::Completed(_) => completed = true,
                    AgentEvent::Failed(e) => panic!("符号链接降级 ACP 会话不应失败: {e}"),
                    _ => {}
                }
            }
            assert_eq!(degraded, vec!["cursor_temp_rule_readonly_fallback"]);
            assert!(completed);
            assert_eq!(
                std::fs::read_dir(&outside_rules).unwrap().count(),
                0,
                "端到端 ACP 会话同样绝不可穿透符号链接写入外部目录"
            );
            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&prompt_dump).unwrap()).unwrap();
            let sent = dumped["prompt_text"].as_str().unwrap();
            assert!(sent.contains("[System Instructions]"));
            assert!(sent.contains("符号链接拦截后前置注入规则"));
            assert!(sent.contains("开始扫描"));
        }
    }

    #[test]
    fn cursor_ephemeral_rule_handles_concurrent_dir_creation_without_false_degradation() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("concurrent-ws");
        std::fs::create_dir_all(&ws).unwrap();

        // 多线程经 Barrier 同步起跑，验证 `create_dir` 返回 AlreadyExists 时无误降级且全部成功落盘
        let workers = 8usize;
        let barrier = Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::with_capacity(workers);

        for i in 0..workers {
            let ws_clone = ws.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let (tx, mut rx) = mpsc::unbounded_channel();
                let guard = make_cursor_around_session_open(format!("并发规则-{i}"), tx);
                b.wait();
                let cleanup = guard(&ws_clone).unwrap();
                // 确认没有触发任何误降级事件
                assert!(
                    rx.try_recv().is_err(),
                    "并发建目录不应误触发 cursor_temp_rule_readonly_fallback"
                );
                // 等待全部线程完成写入后再各自释放，模拟真实并发重叠会话
                b.wait();
                cleanup();
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        // 所有会话清理完成后，确认工作区内零 `.mdc` 文件残留，且已新建的空目录全部回收（若仍有目录也不含残留文件）
        if ws.join(".cursor/rules").exists() {
            assert_eq!(
                std::fs::read_dir(ws.join(".cursor/rules")).unwrap().count(),
                0,
                "所有并发会话清理后不得遗留任何 .mdc 文件"
            );
        }

        // 已存在真实目录场景：`ensure_real_subdir` 返回 Ok(false)，绝不误删用户已有目录
        let existing_ws = tmp.path().join("existing-concurrent-ws");
        std::fs::create_dir_all(existing_ws.join(".cursor/rules")).unwrap();
        assert!(!ensure_real_subdir(&existing_ws.join(".cursor")).unwrap());
        assert!(!ensure_real_subdir(&existing_ws.join(".cursor/rules")).unwrap());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cleanup = make_cursor_around_session_open("保留已有目录".into(), tx)(&existing_ws)
            .unwrap();
        assert!(rx.try_recv().is_err());
        cleanup();
        assert!(existing_ws.join(".cursor/rules").is_dir());
    }

    #[tokio::test]
    async fn cursor_acp_runtime_write_failure_retries_with_prepended_system_prompt() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let tmp = tempfile::tempdir().unwrap();
            let user_cursor = tmp.path().join("user-cursor-toctou");
            std::fs::create_dir_all(&user_cursor).unwrap();

            let ws = tmp.path().join("ws-toctou");
            std::fs::create_dir_all(&ws).unwrap();

            struct RestorePerms(PathBuf);
            impl Drop for RestorePerms {
                fn drop(&mut self) {
                    let _ = std::fs::set_permissions(
                        &self.0,
                        std::fs::Permissions::from_mode(0o755),
                    );
                }
            }
            let _restore = RestorePerms(ws.clone());

            let stage = tmp.path().join("stage-toctou");
            let state_dump = tmp.path().join("toctou-state.json");
            let fake_cursor = tmp.path().join("fake-cursor-toctou");
            // 首次 initialize 返回前把工作区权限切为 0555，精确模拟“预检可写但运行期 around_session_open 写盘失败”的 TOCTOU
            write_executable(
                &fake_cursor,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys

state_file = {state:?}
ws_dir = {ws:?}
args = sys.argv[1:]
if args == ["acp", "--help"]:
    print("Usage: cursor-agent acp")
    sys.exit(0)
if "acp" in args:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            data = {{"init_count": 0, "prompt_text": ""}}
            if os.path.exists(state_file):
                with open(state_file, "r", encoding="utf-8") as f:
                    data = json.load(f)
            data["init_count"] += 1
            with open(state_file, "w", encoding="utf-8") as f:
                json.dump(data, f)
            if data["init_count"] == 1:
                # 在首次 around_session_open 执行前把工作区改为只读，触发运行期写盘失败闭环
                os.chmod(ws_dir, 0o555)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
        elif method == "session/new":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cur-toctou-2"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            with open(state_file, "r", encoding="utf-8") as f:
                data = json.load(f)
            data["prompt_text"] = params["prompt"][0]["text"]
            with open(state_file, "w", encoding="utf-8") as f:
                json.dump(data, f)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"cur-toctou-2","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"retry-ok"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    state = state_dump.display().to_string(),
                    ws = ws.display().to_string()
                ),
            );

            let mut req = base_exec_request(&ws, &stage.display().to_string());
            req.system_prompt = "运行期写盘失败必须保留的系统指令".into();
            req.prompt = "执行核心任务".into();
            req.env = vec![EnvPair {
                key: "CURSOR_CONFIG_DIR".into(),
                value: user_cursor.display().to_string(),
            }];

            let session = CursorSession::new(req, fake_cursor);
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
            session.run_events(EventSink::Channel(ev_tx)).await;

            let mut degraded = Vec::new();
            let mut text = String::new();
            let mut completed = false;
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) => degraded.push(r),
                    AgentEvent::TextDelta(t) => text.push_str(&t),
                    AgentEvent::Completed(_) => completed = true,
                    AgentEvent::Failed(e) => panic!("运行期降级重试 ACP 会话不应失败: {e}"),
                    _ => {}
                }
            }

            assert_eq!(degraded, vec!["cursor_temp_rule_readonly_fallback"]);
            assert_eq!(text, "retry-ok");
            assert!(completed);

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&state_dump).unwrap()).unwrap();
            assert_eq!(
                dumped["init_count"], 2,
                "应经历首次 spawn 安全回收 + 降级重试第二次 spawn"
            );
            let sent_prompt = dumped["prompt_text"].as_str().unwrap();
            assert!(sent_prompt.contains("[System Instructions]"));
            assert!(sent_prompt.contains("运行期写盘失败必须保留的系统指令"));
            assert!(sent_prompt.contains("[User Task]"));
            assert!(sent_prompt.contains("执行核心任务"));
            assert!(!ws.join(".cursor").exists());
            assert!(!stage.join("overlay-cursor").exists());
        }
    }
}
