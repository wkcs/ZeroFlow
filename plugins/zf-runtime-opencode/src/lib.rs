//! OpenCode CLI Runtime 适配器（ACP 长连接优先 + `OPENCODE_CONFIG_DIR` 受管 Overlay + 旧版 CLI 平滑回退）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage,
    TransportMode,
};
use zf_runtime_kit::acp::{AcpLaunchConfig, AcpSessionHandle, AcpSteerOutcome};
mod materialize;

use crate::materialize::{render_opencode_config_content, render_opencode_hook_plugin_js};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary_with_extra_dirs, kill_process_tree, SemVer,
};

fn opencode_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".opencode/bin")])
        .unwrap_or_default()
}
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

/// OpenCode 单次会话的可测启动装配结果：
/// 通过受管 `OPENCODE_CONFIG_DIR` Overlay 隔离 `plugins/`、`AGENTS.md` 与 `opencode.json`，绝不污染用户真实配置目录。
pub struct PreparedOpenCodeEnv {
    /// 隔离后的受管 `OPENCODE_CONFIG_DIR` Overlay 守卫（声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删父目录）
    pub overlay: OverlayGuard,
    /// 渲染好的 `OPENCODE_CONFIG_CONTENT` JSON 文本
    pub config_content_json: String,
    /// 1.x 版本落盘于 `<stage_dir>/system-prompt.md` 的路径（2.x 版本通过 Overlay `AGENTS.md` 注入，此处为 `None`）
    pub system_prompt_file: Option<PathBuf>,
    /// 注入到子进程的环境变量列表（大小写无关去重，含 `OPENCODE_CONFIG_DIR`、`OPENCODE_CONFIG_CONTENT`、`ZF_RUNTIME=opencode` 及按需补齐的 `ZF_BIN` / `ZF_ALLOW_SHELL`）
    pub env: Vec<(String, String)>,
    /// 仅当 `req.stage_dir` 为空时由内部创建的 `0o700` 兜底临时目录守卫
    _fallback_stage: FallbackStageGuard,
}

/// 按实测 OpenCode 版本、ACP 探测结果与模型思考等级支持情况生成诚实的 `RuntimeCapability` 声明。
pub fn opencode_capabilities(
    cli_version: Option<SemVer>,
    supports_acp: bool,
    supports_reasoning_effort: bool,
) -> RuntimeCapability {
    let skill_delivery = if cli_version.is_some_and(|v| v.at_least(2, 0, 14)) {
        SkillDeliveryMode::NativeRoots
    } else {
        SkillDeliveryMode::PromptIndexOnly
    };
    RuntimeCapability {
        transport: if supports_acp {
            TransportMode::Acp
        } else {
            TransportMode::OneShotCli
        },
        supports_resume: true,
        supports_followup: supports_acp,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: false,
        skill_delivery,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: false,
        },
    }
}

/// 在隔离的真实 `overlay/plugins` 目录中以只读符号链接继承用户原有插件（跳过受管同名文件），
/// 确保如 `magpie-models.js` 等动态供应商/模型插件在受管会话中照常生效，同时绝不污染用户真实目录。
fn link_user_opencode_plugins(
    source_dir: Option<&Path>,
    overlay_root: &Path,
) -> std::result::Result<(), String> {
    let Some(src_root) = source_dir else {
        return Ok(());
    };
    let src_plugins = src_root.join("plugins");
    let entries = match std::fs::read_dir(&src_plugins) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!(
                "只读读取用户 OpenCode plugins 目录 `{}` 失败: {e}",
                src_plugins.display()
            ));
        }
    };

    let dst_plugins = overlay_root.join("plugins");
    if let Ok(meta) = std::fs::symlink_metadata(&dst_plugins) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "Overlay plugins 目标路径不是独立目录: {}",
                dst_plugins.display()
            ));
        }
    } else {
        std::fs::create_dir_all(&dst_plugins).map_err(|e| {
            format!(
                "创建 OpenCode Overlay plugins 目录 `{}` 失败: {e}",
                dst_plugins.display()
            )
        })?;
    }

    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历用户 OpenCode plugins 失败: {e}"))?;
        let file_name = entry.file_name();
        if file_name.to_string_lossy() == "zeroflow-hook-plugin.js" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst_plugins.join(&file_name);
        if dst_path.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&src_path, &dst_path).map_err(|e| {
                format!(
                    "链接用户 OpenCode 插件 `{}` 到 Overlay 失败: {e}",
                    src_path.display()
                )
            })?;
        }
        #[cfg(windows)]
        {
            let is_dir = std::fs::metadata(&src_path)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            let _ = if is_dir {
                std::os::windows::fs::symlink_dir(&src_path, &dst_path)
            } else {
                std::os::windows::fs::symlink_file(&src_path, &dst_path)
            };
        }
    }
    Ok(())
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

/// 将运行期敏感文件以 `0o600` 权限安全写入目标路径（Unix 下消除 umask 影响）。
fn write_stage_file_0600(path: &Path, content: &[u8]) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("打开文件 `{}` 失败: {e}", path.display()))?;
        file.write_all(content)
            .map_err(|e| format!("写入文件 `{}` 失败: {e}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置文件 `{}` 权限 0600 失败: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
            .map_err(|e| format!("写入文件 `{}` 失败: {e}", path.display()))?;
    }
    Ok(())
}

/// 解析用户真实 OpenCode 配置目录（仅作只读继承源，绝不写入）：
/// 显式参数 > `req.env` 中的 `OPENCODE_CONFIG_DIR` > `req.env` 中的 `XDG_CONFIG_HOME/opencode`
/// > 进程 `OPENCODE_CONFIG_DIR` > 进程 `XDG_CONFIG_HOME/opencode` > `~/.config/opencode`。
fn resolve_user_opencode_config_dir(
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
            kv.key.eq_ignore_ascii_case("OPENCODE_CONFIG_DIR") && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(xdg) = req_env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("XDG_CONFIG_HOME") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(xdg.join("opencode"));
    }
    default_opencode_config_dir()
}

/// 读取进程默认 OpenCode 配置目录（`OPENCODE_CONFIG_DIR` > `XDG_CONFIG_HOME/opencode` > `~/.config/opencode`）。
fn default_opencode_config_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("OPENCODE_CONFIG_DIR") {
        let p = PathBuf::from(v);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return Some(p.join("opencode"));
        }
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".config").join("opencode"))
}

/// 准备 OpenCode 受管 `OPENCODE_CONFIG_DIR` Overlay、JS Hook 插件、版本化系统提示词与环境变量。
/// 任何步骤失败直接返回 `Err`，绝不退化修改用户真实 `OPENCODE_CONFIG_DIR` / `~/.config/opencode`。
pub fn prepare_opencode_overlay(
    req: &ExecRequest,
    user_config_dir: Option<PathBuf>,
    cli_version: Option<SemVer>,
) -> std::result::Result<PreparedOpenCodeEnv, String> {
    let source_dir = resolve_user_opencode_config_dir(&req.env, user_config_dir);

    let raw_stage = req.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 OpenCode stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-opencode-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 OpenCode 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        // 立即由 RAII 守卫托管，确保后续装配失败提前返回时自动清理临时目录
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(
                |e| {
                    format!(
                        "设置 OpenCode 兜底临时目录 `{}` 权限 0700 失败: {e}",
                        dir.display()
                    )
                },
            )?;
        }
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-opencode");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec![
            "plugins".into(),
            "AGENTS.md".into(),
            "opencode.json".into(),
        ],
        windows_copy_allowlist: vec!["auth.json".into()],
    })
    .map_err(|e| format!("准备 OpenCode 受管 Overlay 目录失败: {e}"))?;

    // 1. 在独立真实 `plugins/` 目录中继承用户原有非同名插件（如动态供应商插件 `magpie-models.js`），
    //    再写入受管 JS Hook 桥接插件（0600 原子写入，绝不触碰用户原 plugins 目录）。
    link_user_opencode_plugins(source_dir.as_deref(), overlay.root())?;
    let hook_plugin_js = render_opencode_hook_plugin_js(&req.hooks);
    overlay
        .write_atomic_0600("plugins/zeroflow-hook-plugin.js", hook_plugin_js.as_bytes())
        .map_err(|e| format!("写入 OpenCode Overlay Hook 插件失败: {e}"))?;

    // 2. 按版本投放系统提示词：
    //    - 2.x（>= 2.0.0）：只读合并用户原 AGENTS.md 与 req.system_prompt 写入 Overlay AGENTS.md；
    //    - 1.x 或版本未知：将 req.system_prompt 以 0600 权限写入 <stage_dir>/system-prompt.md 并传入 instructions。
    let is_v2 = cli_version.is_some_and(|v| v.major >= 2);
    let mut system_prompt_file: Option<PathBuf> = None;

    if is_v2 {
        let user_agents_raw = if let Some(src) = source_dir.as_ref() {
            let agents_path = src.join("AGENTS.md");
            match std::fs::read_to_string(&agents_path) {
                Ok(content) => Some(content),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(format!(
                        "只读读取用户 OpenCode AGENTS.md `{}` 失败: {e}",
                        agents_path.display()
                    ));
                }
            }
        } else {
            None
        };

        let user_part = user_agents_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sys_part = (!req.system_prompt.trim().is_empty()).then_some(req.system_prompt.trim());
        let merged_agents = match (user_part, sys_part) {
            (Some(u), Some(s)) => Some(format!("{u}\n\n{s}\n")),
            (Some(u), None) => Some(format!("{u}\n")),
            (None, Some(s)) => Some(format!("{s}\n")),
            (None, None) => None,
        };
        if let Some(content) = merged_agents {
            overlay
                .write_atomic_0600("AGENTS.md", content.as_bytes())
                .map_err(|e| format!("写入 OpenCode Overlay AGENTS.md 失败: {e}"))?;
        }
    } else if !req.system_prompt.trim().is_empty() {
        let prompt_path = stage_dir.join("system-prompt.md");
        write_stage_file_0600(&prompt_path, req.system_prompt.as_bytes())
            .map_err(|e| format!("写入 OpenCode 1.x 系统提示词文件失败: {e}"))?;
        system_prompt_file = Some(prompt_path);
    }

    // 3. 渲染受管 OPENCODE_CONFIG_CONTENT JSON
    let cfg_val = render_opencode_config_content(
        &req.mcp_servers,
        &req.skill_roots,
        cli_version,
        system_prompt_file.as_deref(),
    );
    let config_content_json = serde_json::to_string(&cfg_val)
        .map_err(|e| format!("序列化 OpenCode OPENCODE_CONFIG_CONTENT 失败: {e}"))?;

    // 4. 环境变量大小写无关去重，并强制注入受管配置与 Hook 运行时对齐变量
    let mut env = Vec::with_capacity(req.env.len() + 5);
    for kv in &req.env {
        upsert_env_case_insensitive(&mut env, kv.key.clone(), kv.value.clone());
    }
    upsert_env_case_insensitive(
        &mut env,
        "OPENCODE_CONFIG_DIR".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(
        &mut env,
        "OPENCODE_CONFIG_CONTENT".into(),
        config_content_json.clone(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "opencode".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "flat".into());

    // 与 materialize::render_opencode_hook_plugin_js 对齐：若未显式设置非空 ZF_BIN 且策略提供路径则自动补齐
    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    // 策略强制禁用 Shell 时始终覆写 ZF_ALLOW_SHELL=0 防上游绕过；允许 Shell 且未显式设置时补齐 ZF_ALLOW_SHELL=1
    if !req.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !has_non_empty_env_case_insensitive(&env, "ZF_ALLOW_SHELL") {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }

    Ok(PreparedOpenCodeEnv {
        overlay,
        config_content_json,
        system_prompt_file,
        env,
        _fallback_stage: fallback_guard,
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
            return None;
        }
        tokio::select! {
            biased;
            _ = &mut notified => {
                kill_process_tree(&mut child).await;
                return None;
            }
            res = tokio::time::timeout(timeout, child.wait()) => res,
        }
    } else {
        tokio::time::timeout(timeout, child.wait()).await
    };

    match wait_res {
        Ok(Ok(status)) => {
            let stdout_bytes = match stdout_task {
                Some(h) => tokio::time::timeout(Duration::from_millis(200), h)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            let stderr_bytes = match stderr_task {
                Some(h) => tokio::time::timeout(Duration::from_millis(200), h)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            Some((
                status,
                String::from_utf8_lossy(&stdout_bytes).into_owned(),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ))
        }
        Ok(Err(_)) | Err(_) => {
            kill_process_tree(&mut child).await;
            None
        }
    }
}

/// 带进程隔离与短超时探测 `opencode acp --help`，判定本机 OpenCode CLI 是否支持 ACP 长连接。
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
        || combined.contains("unexpected argument");
    // 确认帮助文本实际提及 `acp` 且不含未知子命令错误，避免旧版 CLI 兜底打印主帮助误判
    !has_unsupported_err && combined.contains("acp")
}

/// 异步读取 `opencode --version` 原始输出并尝试解析 `SemVer`。
async fn read_opencode_version(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
    cancel: Option<(&AtomicBool, &Notify)>,
) -> Option<(String, Option<SemVer>)> {
    let (status, stdout, stderr) =
        run_isolated_probe_command(bin, &["--version"], env, timeout, cancel).await?;
    if !status.success() {
        return None;
    }
    let raw_out = stdout.trim();
    let raw = if !raw_out.is_empty() {
        raw_out.to_string()
    } else {
        stderr.trim().to_string()
    };
    if raw.is_empty() {
        return None;
    }
    let semver = SemVer::parse(&raw);
    Some((raw, semver))
}

/// 异步读取 `opencode models` 模型列表（带进程隔离与超时回收）。
async fn read_opencode_models(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Vec<ModelDescriptor> {
    let Some((status, stdout, _)) =
        run_isolated_probe_command(bin, &["models"], env, timeout, None).await
    else {
        return Vec::new();
    };
    if !status.success() {
        return Vec::new();
    }
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.contains('/'))
        .map(|id| ModelDescriptor {
            id: id.to_string(),
            display_name: id.to_string(),
            context_window: 0,
            description: None,
            is_default: false,
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
        })
        .collect()
}

/// 规范化 OpenCode ACP 返回的模型展示名：
/// 当 `name` 形如 `"magpie / DeepSeek-Flash · Qoder"` 且前缀与模型 ID 的供应商段一致时，
/// 去除重复前缀得到 `"DeepSeek-Flash · Qoder"`，与 OpenCode CLI 展示保持一致。
fn normalize_opencode_model_display_name(model_id: &str, raw_name: Option<&str>) -> String {
    let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return model_id.to_string();
    };
    if let (Some((provider, _)), Some((prefix, rest))) =
        (model_id.split_once('/'), name.split_once(" / "))
    {
        let trimmed_rest = rest.trim();
        if !trimmed_rest.is_empty() && prefix.trim().eq_ignore_ascii_case(provider.trim()) {
            return trimmed_rest.to_string();
        }
    }
    name.to_string()
}

/// 递归展开 ACP `configOptions[].options`（兼容扁平选项与分组选项）。
fn collect_acp_model_options(
    items: &[serde_json::Value],
    current_value: Option<&str>,
    out: &mut Vec<ModelDescriptor>,
) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(serde_json::Value::as_array) {
            collect_acp_model_options(nested, current_value, out);
            continue;
        }
        let Some(id) = item
            .get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_name = item.get("name").and_then(serde_json::Value::as_str);
        let display_name = normalize_opencode_model_display_name(id, raw_name);
        let description = item
            .get("description")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window: 0,
            description,
            is_default: current_value == Some(id),
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
        });
    }
}

/// 从 ACP `configOptions` 中提取模型思考等级（`category == "thought_level"` 或 `id == "effort"`）的可选值与默认值。
fn parse_opencode_effort_from_config_options(
    result: &serde_json::Value,
) -> (Option<String>, Vec<String>) {
    let Some(cfg_opts) = result
        .get("configOptions")
        .and_then(serde_json::Value::as_array)
    else {
        return (None, Vec::new());
    };
    let Some(effort_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(serde_json::Value::as_str) == Some("thought_level"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(serde_json::Value::as_str) == Some("effort"))
        })
    else {
        return (None, Vec::new());
    };
    let default_effort = effort_opt
        .get("currentValue")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut supported = Vec::new();
    if let Some(options) = effort_opt
        .get("options")
        .and_then(serde_json::Value::as_array)
    {
        for item in options {
            if let Some(val) = item
                .get("value")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !supported.iter().any(|existing: &String| existing == val) {
                    supported.push(val.to_string());
                }
            }
        }
    }
    (default_effort, supported)
}

/// 从 ACP `session/new` 响应的 `configOptions` 中解析模型配置项 ID、当前模型与模型列表。
fn parse_opencode_models_from_session_new(
    result: &serde_json::Value,
) -> (Option<String>, Option<String>, Vec<ModelDescriptor>) {
    let Some(cfg_opts) = result
        .get("configOptions")
        .and_then(serde_json::Value::as_array)
    else {
        return (None, None, Vec::new());
    };
    let Some(model_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(serde_json::Value::as_str) == Some("model"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(serde_json::Value::as_str) == Some("model"))
        })
    else {
        return (None, None, Vec::new());
    };
    let model_config_id = model_opt
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let current_value = model_opt
        .get("currentValue")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let Some(options) = model_opt
        .get("options")
        .and_then(serde_json::Value::as_array)
    else {
        return (model_config_id, current_value, Vec::new());
    };
    let mut out = Vec::new();
    collect_acp_model_options(options, current_value.as_deref(), &mut out);
    (model_config_id, current_value, out)
}

/// 在轻量 ACP 模型探测连接上发送一条 JSON-RPC 请求并等待对应 `id` 的响应。
async fn acp_probe_rpc_call(
    stdin: &mut tokio::process::ChildStdin,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Option<serde_json::Value> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let mut buf = serde_json::to_vec(&payload).ok()?;
    buf.push(b'\n');
    stdin.write_all(&buf).await.ok()?;
    stdin.flush().await.ok()?;
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if val.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            if val.get("error").is_some_and(|e| !e.is_null()) {
                return None;
            }
            return Some(
                val.get("result")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
        }
    }
    None
}

/// 通过轻量 ACP 握手（`initialize` -> `session/new` -> `session/delete`）读取带友好展示名与默认标记的模型列表。
/// 探测完成后立即删除临时会话并回收子进程树，失败或无 `configOptions` 时返回空列表交由调用方回退 `opencode models`。
async fn read_opencode_models_via_acp(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Vec<ModelDescriptor> {
    let mut cmd = Command::new(bin);
    cmd.arg("acp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        kill_process_tree(&mut child).await;
        return Vec::new();
    };

    let mut lines = BufReader::new(stdout).lines();
    let cwd = std::env::temp_dir().display().to_string();

    let probe_fut = async {
        let init_res = acp_probe_rpc_call(
            &mut stdin,
            &mut lines,
            1,
            "initialize",
            serde_json::json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
        )
        .await?;
        let can_delete = init_res
            .pointer("/agentCapabilities/sessionCapabilities/delete")
            .is_some();

        let sess_res = acp_probe_rpc_call(
            &mut stdin,
            &mut lines,
            2,
            "session/new",
            serde_json::json!({
                "cwd": cwd,
                "mcpServers": [],
            }),
        )
        .await?;
        let (model_cfg_id, current_model, mut models) =
            parse_opencode_models_from_session_new(&sess_res);
        let session_id = sess_res
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty());

        // 扫描每个模型动态暴露的 thought_level / effort 选项（实测 49 个模型仅 ~88ms）
        let mut next_rpc_id = 3u64;
        if let (Some(sid), Some(cfg_id)) = (session_id, model_cfg_id.as_deref()) {
            let (init_def, init_sup) = parse_opencode_effort_from_config_options(&sess_res);
            if !init_sup.is_empty() {
                if let Some(cur_id) = current_model.as_deref() {
                    if let Some(m) = models.iter_mut().find(|m| m.id == cur_id) {
                        m.default_reasoning_effort = init_def;
                        m.supported_reasoning_efforts = init_sup;
                    }
                }
            }
            if models.len() <= 128 {
                for m in &mut models {
                    if current_model.as_deref() == Some(m.id.as_str()) {
                        continue;
                    }
                    let req_id = next_rpc_id;
                    next_rpc_id += 1;
                    if let Ok(Some(res)) = tokio::time::timeout(
                        Duration::from_millis(500),
                        acp_probe_rpc_call(
                            &mut stdin,
                            &mut lines,
                            req_id,
                            "session/set_config_option",
                            serde_json::json!({
                                "sessionId": sid,
                                "configId": cfg_id,
                                "value": m.id,
                            }),
                        ),
                    )
                    .await
                    {
                        let (def_eff, sup_eff) = parse_opencode_effort_from_config_options(&res);
                        if !sup_eff.is_empty() {
                            m.default_reasoning_effort = def_eff;
                            m.supported_reasoning_efforts = sup_eff;
                        }
                    }
                }
            }
        }

        // 若服务端支持 session/delete，立即清理探测产生的临时会话，避免污染用户会话历史
        if can_delete {
            if let Some(sid) = session_id {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    acp_probe_rpc_call(
                        &mut stdin,
                        &mut lines,
                        next_rpc_id,
                        "session/delete",
                        serde_json::json!({ "sessionId": sid }),
                    ),
                )
                .await;
            }
        }
        Some(models)
    };

    let models = tokio::time::timeout(timeout, probe_fut)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    drop(stdin);
    kill_process_tree(&mut child).await;
    models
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

struct OpenCodeSession {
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

impl OpenCodeSession {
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
                "OpenCode 会话已结束或未处于活跃 ACP 模式，请通过 `--session` 恢复".into(),
            );
        }
        let Some(handle) = st.handle.clone() else {
            return Err("OpenCode 当前处于单轮 CLI 模式或尚未就绪，请通过 `--session` 恢复".into());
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

    /// 核心会话执行流程：取消早退 -> 版本与 ACP 探测 -> 栈上独占持有 Overlay -> ACP 优先或 CLI 回退 -> 子进程彻底回收后释放 Overlay。
    async fn run_events(&self, sink: EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            sink.end();
            return;
        }

        let probe_env = dedup_env_pairs(&self.req.env);
        let cancel_pair = (self.cancelled.as_ref(), self.cancel_notify.as_ref());

        let cli_ver = read_opencode_version(
            &self.binary,
            &probe_env,
            Duration::from_secs(3),
            Some(cancel_pair),
        )
        .await
        .and_then(|(_, sv)| sv);
        if self.cancelled.load(Ordering::SeqCst) {
            sink.end();
            return;
        }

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
        let prepared = match prepare_opencode_overlay(&self.req, None, cli_ver) {
            Ok(p) => p,
            Err(e) => {
                let _ = sink
                    .send(&AgentEvent::Failed(format!(
                        "准备 OpenCode 受管环境失败: {e}"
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
                    "opencode_acp_fallback_cli".into(),
                ))
                .await;
            self.run_cli_fallback_session(child_env, &sink).await;
        }

        // 此时 ACP / CLI 子进程均已 100% 退出，安全销毁受管 Overlay 与兜底临时目录
        drop(prepared);
        sink.end();
    }

    /// ACP 长连接主路径：通过 `AcpSessionHandle::spawn` 启动 `opencode acp`，支持热续话与权限桥接。
    async fn run_acp_session(&self, child_env: Vec<(String, String)>, sink: &EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }

        let mut args = vec!["acp".to_string()];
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
        let reasoning_effort = self
            .req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
            .map(ToString::to_string);
        let resume_session_id = self
            .req
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args,
            cwd: PathBuf::from(&self.req.cwd),
            env: child_env,
            runtime_name: "opencode".into(),
            mcp_servers: self.req.mcp_servers.clone(),
            tool_policy: self.req.tool_policy.clone(),
            resume_session_id,
            model,
            reasoning_effort,
        };

        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let handle = match AcpSessionHandle::spawn(
            cfg,
            None,
            self.req.prompt.clone(),
            self.req.attachments.clone(),
            ev_tx,
        )
        .await
        {
            Ok(h) => Arc::new(h),
            Err(e) => {
                let _ = sink
                    .send(&AgentEvent::Failed(format!(
                        "启动 OpenCode ACP 会话失败: {e}"
                    )))
                    .await;
                return;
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
                    "OpenCode ACP 会话提前结束（未收到完成事件）".into(),
                ))
                .await;
        }
    }

    /// 旧版 CLI 平滑回退路径：`opencode run --format json`，由本函数独占管理子进程与退出回收，确保 Overlay 在子进程退出后才销毁。
    async fn run_cli_fallback_session(&self, child_env: Vec<(String, String)>, sink: &EventSink) {
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(["run", "--format", "json"]);
        let model = self.req.model.trim();
        let effort = self
            .req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"));
        if !model.is_empty() && model != "default" {
            // OpenCode CLI `run --model` 支持 `provider/model#variant` 语法指定思考等级
            let model_arg = match effort {
                Some(eff) if !model.contains('#') => format!("{model}#{eff}"),
                _ => model.to_string(),
            };
            cmd.args(["--model", &model_arg]);
        }
        for att in &self.req.attachments {
            if Path::new(&att.path).is_file() {
                cmd.args(["--file", &att.path]);
            }
        }
        if let Some(rsid) = self
            .req
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cmd.args(["--session", rsid]);
        }
        for arg in &self.req.extra_args {
            if !arg.trim().is_empty() {
                cmd.arg(arg);
            }
        }
        cmd.arg(&self.req.prompt)
            .stdin(Stdio::null())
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
                    .send(&AgentEvent::Failed(format!("启动 `opencode` 失败: {e}")))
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
                .send(&AgentEvent::Failed("opencode stdout 不可用".into()))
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
                .get("sessionID")
                .or_else(|| v.get("sessionId"))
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
            if ev_type == "error" || v.get("error").is_some_and(|e| !e.is_null()) {
                let err_msg = v
                    .pointer("/error/data/message")
                    .or_else(|| v.pointer("/error/message"))
                    .or_else(|| v.get("error"))
                    .or_else(|| v.get("message"))
                    .and_then(|s| s.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "OpenCode 执行返回错误".into());
                last_error = Some(err_msg.clone());
                let _ = sink.send(&AgentEvent::Failed(err_msg)).await;
                completed_sent = true;
                continue;
            }
            if let Some(txt) = v.pointer("/part/text").and_then(|s| s.as_str()) {
                let part_type = v.pointer("/part/type").and_then(|t| t.as_str()).unwrap_or("");
                let ev = if part_type == "reasoning" {
                    AgentEvent::ThinkingDelta(txt.to_string())
                } else {
                    AgentEvent::TextDelta(txt.to_string())
                };
                if !sink.send(&ev).await {
                    break;
                }
            }
            if let Some(tokens) = v.pointer("/part/tokens").or_else(|| v.get("tokens")) {
                let input_tokens = tokens.get("input").and_then(|n| n.as_u64()).unwrap_or(0);
                let output_tokens = tokens.get("output").and_then(|n| n.as_u64()).unwrap_or(0);
                let cache_read_tokens = tokens
                    .pointer("/cache/read")
                    .or_else(|| tokens.get("cache_read"))
                    .and_then(|n| n.as_u64())
                    .unwrap_or(0);
                if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                    let _ = sink
                        .send(&AgentEvent::Usage(TokenUsage {
                            input_tokens,
                            output_tokens,
                            cache_read_tokens,
                        }))
                        .await;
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
                    format!("OpenCode 执行失败: {stderr_text}")
                } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                    format!("OpenCode 进程异常退出（exit code={code}）")
                } else {
                    "OpenCode 进程异常退出".into()
                };
                let _ = sink.send(&AgentEvent::Failed(msg)).await;
            }
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for OpenCodeSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        self.run_events(EventSink::Typed(out)).await;
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        // 服务端支持回合内 steering 时优先通过 `_session/steering` 注入：
        // 同一会话并发 `session/prompt` 会被 OpenCode 拒绝，且注入不会产生新的 `Completed`，
        // 因此命中 `Injected` 时绝不增加 `pending_turns`，避免 `run_events` 永久等待结束事件
        let steer_handle = {
            let st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.closing && st.pending_turns > 0 {
                st.handle.clone().filter(|h| h.supports_steering())
            } else {
                None
            }
        };
        if let Some(handle) = steer_handle {
            match handle
                .steer_prompt(message.clone(), attachments.clone())
                .await
            {
                Ok(AcpSteerOutcome::Injected) => return Ok(WitResult::Ok(())),
                Ok(AcpSteerOutcome::PromptRequired) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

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

struct OpenCodeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for OpenCodeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let env_pairs = dedup_env_pairs(&env);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            &["opencode"],
            &env_pairs,
            &opencode_extra_bin_dirs(),
        );
        let ver_info = match bin.as_deref() {
            Some(b) => read_opencode_version(b, &env_pairs, Duration::from_secs(3), None).await,
            None => None,
        };
        let (cli_version_raw, semver) = match ver_info {
            Some((raw, sv)) => (Some(raw), sv),
            None => (None, None),
        };
        let online = bin.is_some() && cli_version_raw.is_some();

        let (supports_acp, models, slash_commands) = if online {
            let b = bin.as_deref().unwrap();
            let acp_ok = probe_acp_support(b, &env_pairs, Duration::from_secs(3)).await;
            // 优先通过 ACP session/new 获取带友好展示名与默认标记的模型列表，失败再回退 `opencode models`
            let acp_models = if acp_ok {
                read_opencode_models_via_acp(b, &env_pairs, Duration::from_secs(8)).await
            } else {
                Vec::new()
            };
            let models = if !acp_models.is_empty() {
                acp_models
            } else {
                read_opencode_models(b, &env_pairs, Duration::from_secs(5)).await
            };
            let cmds = scan_opencode_commands(None);
            (acp_ok, models, cmds)
        } else {
            (false, Vec::new(), Vec::new())
        };

        let supports_reasoning_effort = models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());
        let capabilities = opencode_capabilities(semver, supports_acp, supports_reasoning_effort);
        let mode_label = if supports_acp { "ACP 长连接" } else { "CLI 回退" };

        Ok(RuntimeInfo {
            id: "opencode".into(),
            display_name: "OpenCode CLI".into(),
            cli_version: cli_version_raw,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（{mode_label}）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 opencode CLI".into()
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
        _env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(scan_opencode_commands(cwd.as_deref()))
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&req.env);
        let Some(binary) = find_binary_with_extra_dirs(
            req.binary_path.as_deref(),
            &["opencode"],
            &env_pairs,
            &opencode_extra_bin_dirs(),
        )
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `opencode` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(OpenCodeSession::new(
            req, binary,
        ))))
    }
}

fn scan_opencode_commands(cwd: Option<&str>) -> Vec<SlashCommandDescriptor> {
    let mut dirs: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push((Path::new(dir).join(".opencode").join("commands"), "project"));
    }
    if let Some(cfg_dir) = default_opencode_config_dir() {
        dirs.push((cfg_dir.join("commands"), "user"));
    }
    scan_markdown_command_dirs(&dirs)
}

fn scan_markdown_command_dirs(dirs: &[(PathBuf, &'static str)]) -> Vec<SlashCommandDescriptor> {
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
            let (desc, hint) = parse_command_frontmatter(&raw);
            out.push(SlashCommandDescriptor {
                name: stem.to_string(),
                description: desc,
                argument_hint: hint,
                kind: "command".to_string(),
                source: Some((*source).to_string()),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn parse_command_frontmatter(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            let mut desc = None;
            let mut hint = None;
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if val.is_empty() {
                        continue;
                    }
                    if key == "description" && desc.is_none() {
                        desc = Some(val.to_string());
                    } else if (key == "argument-hint" || key == "argument_hint") && hint.is_none() {
                        hint = Some(val.to_string());
                    }
                }
            }
            return (desc, hint);
        }
    }
    let first_non_empty = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|s| s.chars().take(120).collect());
    (first_non_empty, None)
}

pub struct OpenCodeRuntimePlugin {
    server: AdapterServer<OpenCodeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for OpenCodeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "opencode")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, OpenCodeRuntimeImpl),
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
        HookEventKind, HookSpec, McpServerSpec, McpTransport, SkillRootSpec, ToolPolicySpec,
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
            model: "anthropic/claude-sonnet-4-5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: "# ZeroFlow Node Rules".into(),
            prompt: "hello".into(),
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
        }
    }

    #[test]
    fn opencode_overlay_writes_hook_plugin_and_merges_v2_agents_md_without_touching_user_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "user-auth").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User Global Rules\n").unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let mut req = base_exec_request(tmp.path(), &stage.display().to_string());
        req.mcp_servers.clear();

        {
            let prep = prepare_opencode_overlay(
                &req,
                Some(user_cfg.clone()),
                Some(SemVer {
                    major: 2,
                    minor: 0,
                    patch: 14,
                }),
            )
            .unwrap();
            let ov = prep.overlay.root();
            assert!(ov.join("auth.json").exists());
            assert!(ov.join("plugins/zeroflow-hook-plugin.js").is_file());
            let merged_agents = std::fs::read_to_string(ov.join("AGENTS.md")).unwrap();
            assert!(merged_agents.contains("User Global Rules"));
            assert!(merged_agents.contains("ZeroFlow Node Rules"));
            assert!(prep.system_prompt_file.is_none());
            let cfg_val: serde_json::Value =
                serde_json::from_str(&prep.config_content_json).unwrap();
            assert_eq!(cfg_val["skills"]["paths"][0], "/tmp/flat");
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "OPENCODE_CONFIG_DIR" && v == &ov.display().to_string()));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_RUNTIME" && v == "opencode"));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_ALLOW_SHELL" && v == "1"));
        }

        // Drop 后用户原 AGENTS.md 与 auth.json 完全不变
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("AGENTS.md")).unwrap(),
            "# User Global Rules\n"
        );
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("auth.json")).unwrap(),
            "user-auth"
        );
    }

    #[test]
    fn opencode_overlay_v1_writes_0600_system_prompt_and_flat_mcp_without_skills_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(user_cfg.join("plugins")).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "token-v1").unwrap();
        std::fs::write(user_cfg.join("opencode.json"), r#"{"user":true}"#).unwrap();
        std::fs::write(user_cfg.join("plugins/user-plugin.js"), "// user").unwrap();
        std::fs::write(user_cfg.join("plugins/zeroflow-hook-plugin.js"), "// legacy-user").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User v1").unwrap();

        let stage = tmp.path().join("stage-v1");
        std::fs::create_dir_all(&stage).unwrap();
        let req = base_exec_request(tmp.path(), &stage.display().to_string());

        let prep = prepare_opencode_overlay(
            &req,
            Some(user_cfg.clone()),
            Some(SemVer {
                major: 1,
                minor: 9,
                patch: 2,
            }),
        )
        .unwrap();

        let ov = prep.overlay.root();
        // 排除条目不得直接链接到 Overlay 根目录；但 plugins/ 需在独立真实目录中只读继承用户非同名插件
        assert!(!ov.join("AGENTS.md").exists());
        assert!(!ov.join("opencode.json").exists());
        assert!(ov.join("plugins/user-plugin.js").exists());
        assert!(ov.join("plugins/zeroflow-hook-plugin.js").is_file());
        assert!(ov.join("auth.json").exists());
        #[cfg(unix)]
        {
            assert!(
                !std::fs::symlink_metadata(ov.join("plugins"))
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "Overlay plugins 目录必须为真实隔离目录而非指向源目录的符号链接"
            );
            assert!(
                std::fs::symlink_metadata(ov.join("plugins/user-plugin.js"))
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "用户原插件应通过只读符号链接继承进 Overlay"
            );
            assert!(
                !std::fs::symlink_metadata(ov.join("plugins/zeroflow-hook-plugin.js"))
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "受管 Hook 插件必须为独立文件而非符号链接"
            );
        }
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("plugins/zeroflow-hook-plugin.js")).unwrap(),
            "// legacy-user",
            "源目录若遗留同名 Hook 插件不得被穿透覆写"
        );

        // 1.x 系统提示词落盘至 <stage_dir>/system-prompt.md 并具备 0600 权限
        let sp_file = prep
            .system_prompt_file
            .as_ref()
            .expect("1.x 路径必须生成 system-prompt.md");
        assert_eq!(sp_file, &stage.join("system-prompt.md"));
        assert_eq!(
            std::fs::read_to_string(sp_file).unwrap(),
            "# ZeroFlow Node Rules"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sp_mode = std::fs::metadata(sp_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(sp_mode, 0o600, "1.x system-prompt.md 必须为 0600 权限");
            let plugin_mode = std::fs::metadata(ov.join("plugins/zeroflow-hook-plugin.js"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(plugin_mode, 0o600, "Overlay Hook 插件必须为 0600 权限");
        }

        // 1.x OPENCODE_CONFIG_CONTENT 使用扁平 mcp 与 instructions，不含 skills.paths
        let cfg: serde_json::Value = serde_json::from_str(&prep.config_content_json).unwrap();
        assert_eq!(cfg["instructions"][0], sp_file.display().to_string());
        assert!(cfg["mcp"]["zeroflow-ui"].is_object());
        assert!(cfg["mcp"].get("servers").is_none());
        assert!(cfg.get("skills").is_none());

        drop(prep);
        // 用户原配置目录零污染
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("opencode.json")).unwrap(),
            r#"{"user":true}"#
        );
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("plugins/user-plugin.js")).unwrap(),
            "// user"
        );
    }

    #[test]
    fn opencode_overlay_dedups_env_enforces_allow_shell_and_cleans_fallback_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "secret").unwrap();

        let mut req = base_exec_request(tmp.path(), "");
        req.tool_policy.allow_shell = false;
        req.tool_policy.zf_bin_path = "/opt/zeroflow/bin/zf".into();
        // 注入大小写变体冲突项与试图绕过 allow_shell=false 的 ZF_ALLOW_SHELL=1
        req.env = vec![
            EnvPair {
                key: "opencode_config_dir".into(),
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
            let prep = prepare_opencode_overlay(
                &req,
                Some(user_cfg.clone()),
                Some(SemVer {
                    major: 2,
                    minor: 0,
                    patch: 13,
                }),
            )
            .unwrap();
            let ov = prep.overlay.root().to_path_buf();
            fallback_parent = ov.parent().unwrap().to_path_buf();

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode =
                    std::fs::metadata(&fallback_parent).unwrap().permissions().mode() & 0o777;
                assert_eq!(dir_mode, 0o700, "兜底 stage 目录必须为 0700 权限");
            }

            // 2.0.13 应使用 v2 mcp.servers 但不注入 skills.paths（门槛为 >=2.0.14）
            let cfg: serde_json::Value = serde_json::from_str(&prep.config_content_json).unwrap();
            assert!(cfg["mcp"]["servers"]["zeroflow-ui"].is_object());
            assert!(cfg.get("skills").is_none());

            // 大小写无关去重检查
            let count_key = |target: &str| {
                prep.env
                    .iter()
                    .filter(|(k, _)| k.eq_ignore_ascii_case(target))
                    .count()
            };
            assert_eq!(count_key("OPENCODE_CONFIG_DIR"), 1);
            assert_eq!(count_key("OPENCODE_CONFIG_CONTENT"), 1);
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
            assert_eq!(get_val("OPENCODE_CONFIG_DIR"), Some(ov.display().to_string()));
            assert_eq!(get_val("ZF_RUNTIME").as_deref(), Some("opencode"));
            assert_eq!(get_val("ZF_BIN").as_deref(), Some("/opt/zeroflow/bin/zf"));
            // allow_shell=false 必须强制覆写为 "0"，防止上游 env 绕过
            assert_eq!(get_val("ZF_ALLOW_SHELL").as_deref(), Some("0"));
            assert_eq!(get_val("CUSTOM_KEY").as_deref(), Some("v2"));
        }

        // Drop 后 Overlay 与兜底临时目录均被自动清理，用户源目录完全不受影响
        assert!(!fallback_parent.exists());
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("auth.json")).unwrap(),
            "secret"
        );

        // allow_shell=true 且未设置 ZF_ALLOW_SHELL 时写入 "1"，显式设置了 ZF_BIN / ZF_ALLOW_SHELL 时尊重显式值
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
        let prep2 = prepare_opencode_overlay(&req_allow, Some(user_cfg), None).unwrap();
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
    fn opencode_capabilities_honestly_reflect_version_and_acp_support() {
        let v2_14_acp = opencode_capabilities(
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 14,
            }),
            true,
            true,
        );
        assert_eq!(v2_14_acp.transport, TransportMode::Acp);
        assert!(v2_14_acp.supports_followup);
        assert!(v2_14_acp.supports_resume);
        assert!(v2_14_acp.supports_mcp);
        assert!(v2_14_acp.supports_tool_policy);
        assert!(v2_14_acp.supports_reasoning_effort);
        assert_eq!(v2_14_acp.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(v2_14_acp.hooks.pre_tool_use);
        assert!(v2_14_acp.hooks.post_tool_use);
        assert!(v2_14_acp.hooks.session_start);
        assert!(!v2_14_acp.hooks.pre_compact);

        let v2_13_acp = opencode_capabilities(
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 13,
            }),
            true,
            false,
        );
        assert_eq!(v2_13_acp.transport, TransportMode::Acp);
        assert!(!v2_13_acp.supports_reasoning_effort);
        assert_eq!(v2_13_acp.skill_delivery, SkillDeliveryMode::PromptIndexOnly);

        let v1_cli = opencode_capabilities(
            Some(SemVer {
                major: 1,
                minor: 4,
                patch: 0,
            }),
            false,
            false,
        );
        assert_eq!(v1_cli.transport, TransportMode::OneShotCli);
        assert!(!v1_cli.supports_followup);
        assert!(!v1_cli.supports_reasoning_effort);
        assert_eq!(v1_cli.skill_delivery, SkillDeliveryMode::PromptIndexOnly);
        assert!(!v1_cli.hooks.pre_compact);
        assert!(v1_cli.hooks.pre_tool_use);
    }

    #[tokio::test]
    async fn opencode_session_prefers_acp_with_followup_permission_and_overlay_isolation() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cfg = tmp.path().join("user-opencode");
            std::fs::create_dir_all(&user_cfg).unwrap();
            std::fs::write(user_cfg.join("auth.json"), "auth-acp").unwrap();
            std::fs::write(user_cfg.join("AGENTS.md"), "# User ACP Rules\n").unwrap();

            let stage = tmp.path().join("stage-acp");
            let env_dump = tmp.path().join("acp-env-dump.json");
            let fake_opencode = tmp.path().join("fake-opencode-acp");
            write_executable(
                &fake_opencode,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 2.0.14")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp [options]")
    sys.exit(0)
if args == ["models"]:
    print("anthropic/claude-sonnet-4-5")
    print("openai/gpt-5")
    sys.exit(0)
if args and args[0] == "acp":
    cfg_dir = os.environ.get("OPENCODE_CONFIG_DIR", "")
    with open({dump:?}, "w") as f:
        json.dump({{
            "config_dir": cfg_dir,
            "zf_runtime": os.environ.get("ZF_RUNTIME", ""),
            "zf_bin": os.environ.get("ZF_BIN", ""),
            "has_hook_plugin": os.path.isfile(os.path.join(cfg_dir, "plugins", "zeroflow-hook-plugin.js")),
            "has_agents": os.path.isfile(os.path.join(cfg_dir, "AGENTS.md")),
            "has_auth": os.path.exists(os.path.join(cfg_dir, "auth.json")),
            "config_content": json.loads(os.environ.get("OPENCODE_CONFIG_CONTENT", "{{}}")),
        }}, f)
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
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"oc-acp-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            text = params["prompt"][0]["text"]
            if text == "first-turn":
                # 触发权限请求验证 shell 策略拦截
                print(json.dumps({{"jsonrpc":"2.0","id":7001,"method":"session/request_permission","params":{{"sessionId":"oc-acp-1","toolCall":{{"toolCallId":"c1","title":"Bash","kind":"execute","rawInput":{{"command":"rm -rf /"}}}},"options":[{{"optionId":"allow_once","kind":"allow_once"}},{{"optionId":"reject_once","kind":"reject_once"}}]}}}}), flush=True)
                perm_reply = json.loads(sys.stdin.readline())
                outcome = perm_reply["result"]["outcome"]["optionId"]
                print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"oc-acp-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"acp:" + outcome}}}}}}}}), flush=True)
                # 等待宿主发来热续话后再一起完结，验证长连接热续话不提前关流
                first_prompt_id = mid
            else:
                print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"oc-acp-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"|followup:" + text}}}}}}}}), flush=True)
                if first_prompt_id is not None:
                    print(json.dumps({{"jsonrpc":"2.0","id":first_prompt_id,"result":{{"stopReason":"end_turn"}}}}), flush=True)
                    first_prompt_id = None
                print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                    dump = env_dump.display().to_string()
                ),
            );

            // 1. 验证 probe_with_config 诚实返回 ACP 与 NativeRoots
            let adapter = OpenCodeRuntimeImpl;
            let info = adapter
                .probe_with_config(Some(fake_opencode.display().to_string()), vec![])
                .await
                .unwrap();
            assert!(info.online);
            assert_eq!(info.capabilities.transport, TransportMode::Acp);
            assert!(info.capabilities.supports_followup);
            assert_eq!(
                info.capabilities.skill_delivery,
                SkillDeliveryMode::NativeRoots
            );
            assert_eq!(info.models.len(), 2);

            // 2. 验证 OpenCodeSession 走 ACP 主路径 + 热续话 + 空白 resume_session_id 自动过滤 + Overlay 零污染
            let mut req = base_exec_request(tmp.path(), &stage.display().to_string());
            req.prompt = "first-turn".into();
            req.resume_session_id = Some("   ".into());
            req.tool_policy.allow_shell = false;
            req.env = vec![EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: user_cfg.display().to_string(),
            }];

            let session = Arc::new(OpenCodeSession::new(req, fake_opencode));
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
                .expect("ACP 会话事件接收超时")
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
                    AgentEvent::Failed(e) => panic!("ACP 会话意外失败: {e}"),
                    _ => {}
                }
            }

            // 末轮 Completed 发射后，即使 run_task 尚未退出或已退出，后续 send_followup 必须立刻被拒绝（绝不假成功）
            let late_followup = session
                .send_followup("too-late".into(), vec![])
                .await
                .unwrap();
            assert!(
                matches!(late_followup, WitResult::Err(_)),
                "末轮 Completed 之后 send_followup 必须被拒绝"
            );

            run_task.await.unwrap();

            assert_eq!(bound_sid.as_deref(), Some("oc-acp-1"));
            assert_eq!(texts, "acp:reject_once|followup:second-turn");
            assert!(saw_completed);
            assert!(!saw_degraded, "支持 ACP 时不得发射回退降级事件");

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&env_dump).unwrap()).unwrap();
            assert_eq!(dumped["zf_runtime"], "opencode");
            assert_eq!(dumped["zf_bin"], "/bin/zf");
            assert_eq!(dumped["has_hook_plugin"], true);
            assert_eq!(dumped["has_agents"], true);
            assert_eq!(dumped["has_auth"], true);
            assert_eq!(dumped["config_content"]["skills"]["paths"][0], "/tmp/flat");

            // 会话结束后 Overlay 已清理，用户原配置目录完好无损
            assert!(!stage.join("overlay-opencode").exists());
            assert_eq!(
                std::fs::read_to_string(user_cfg.join("AGENTS.md")).unwrap(),
                "# User ACP Rules\n"
            );
        }
    }

    #[tokio::test]
    async fn acp_followup_failure_rollback_after_first_completed_wakes_stream_without_hanging() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cfg = tmp.path().join("user-opencode-rollback");
            std::fs::create_dir_all(&user_cfg).unwrap();
            std::fs::write(user_cfg.join("auth.json"), "auth-rb").unwrap();

            let stage = tmp.path().join("stage-rollback");
            let release_file = tmp.path().join("release-first-turn.flag");
            let fake_opencode = tmp.path().join("fake-opencode-rollback");
            write_executable(
                &fake_opencode,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys, time

release_file = {release:?}
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 2.0.14")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args and args[0] == "acp":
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
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"oc-rb-1"}}}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            while not os.path.exists(release_file):
                time.sleep(0.02)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"oc-rb-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"turn1-done"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
            # 保持进程存活以验证回滚路径不依赖进程退出也能主动唤醒事件流
            time.sleep(30)
"#,
                    release = release_file.display().to_string()
                ),
            );

            let mut req = base_exec_request(tmp.path(), &stage.display().to_string());
            req.env = vec![EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: user_cfg.display().to_string(),
            }];
            let session = Arc::new(OpenCodeSession::new(req, fake_opencode));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sess_for_run = Arc::clone(&session);
            let run_task = tokio::spawn(async move {
                sess_for_run.run_events(EventSink::Channel(tx)).await;
            });

            // 1. 等到会话绑定就绪
            let bound = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待 SessionBound 超时")
                .expect("通道提前关闭");
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "oc-rb-1"));

            // 2. 精确模拟 `send_followup` 已预留 pending_turns=2 但尚未完成 `send_prompt` 的交错窗口
            let _reserved = session.reserve_acp_followup().expect("活跃会话应允许预留 followup");

            // 3. 放行首轮 Completed：此时 pending_turns 减为 1，Completed 被暂存到 deferred_completed
            std::fs::write(&release_file, "go").unwrap();
            let delta = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待首轮文本超时")
                .expect("通道提前关闭");
            assert!(matches!(delta, AgentEvent::TextDelta(ref t) if t == "turn1-done"));

            // 等待 run_acp_session 处理完首轮 Completed 并将其写入 deferred_completed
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

            // 4. 模拟 `handle.send_prompt` 失败回滚：应立即唤醒事件流并发射被延后的 Completed，绝不挂死
            session.on_acp_followup_failed();

            let completed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("回滚后事件流不得挂死")
                .expect("应收到被延后的 Completed 事件");
            assert!(matches!(completed, AgentEvent::Completed(_)));

            // 5. 会话已关闭，后续 send_followup 必须被拒，且 run_task 迅速回收子进程与 Overlay
            let post_res = session
                .send_followup("after-rollback".into(), vec![])
                .await
                .unwrap();
            assert!(matches!(post_res, WitResult::Err(_)));

            tokio::time::timeout(Duration::from_secs(5), run_task)
                .await
                .expect("回滚收尾后 run_task 应迅速退出")
                .unwrap();
            assert!(!stage.join("overlay-opencode").exists());
        }
    }

    #[tokio::test]
    async fn opencode_session_falls_back_to_cli_and_emits_capability_degraded() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cfg = tmp.path().join("user-opencode-v1");
            std::fs::create_dir_all(&user_cfg).unwrap();
            std::fs::write(user_cfg.join("auth.json"), "auth-v1").unwrap();

            let stage = tmp.path().join("stage-cli");
            let env_dump = tmp.path().join("cli-env-dump.json");
            let fake_opencode = tmp.path().join("fake-opencode-v1");
            write_executable(
                &fake_opencode,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 1.8.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.stderr.write("error: unknown command 'acp'\n")
    sys.exit(1)
if args == ["models"]:
    print("anthropic/claude-sonnet-4-5")
    sys.exit(0)
if args and args[0] == "run":
    cfg_dir = os.environ.get("OPENCODE_CONFIG_DIR", "")
    with open({dump:?}, "w") as f:
        json.dump({{
            "args": args,
            "config_dir": cfg_dir,
            "zf_runtime": os.environ.get("ZF_RUNTIME", ""),
            "zf_bin": os.environ.get("ZF_BIN", ""),
            "has_hook_plugin": os.path.isfile(os.path.join(cfg_dir, "plugins", "zeroflow-hook-plugin.js")),
            "has_auth": os.path.exists(os.path.join(cfg_dir, "auth.json")),
            "config_content": json.loads(os.environ.get("OPENCODE_CONFIG_CONTENT", "{{}}")),
        }}, f)
    print(json.dumps({{"sessionID":"oc-cli-99","type":"text","part":{{"text":"hello from cli"}}}}), flush=True)
    sys.exit(0)
sys.exit(2)
"#,
                    dump = env_dump.display().to_string()
                ),
            );

            // 1. 验证 probe_with_config 对旧版 CLI 返回 OneShotCli + PromptIndexOnly
            let adapter = OpenCodeRuntimeImpl;
            let info = adapter
                .probe_with_config(Some(fake_opencode.display().to_string()), vec![])
                .await
                .unwrap();
            assert!(info.online);
            assert_eq!(info.capabilities.transport, TransportMode::OneShotCli);
            assert!(!info.capabilities.supports_followup);
            assert_eq!(
                info.capabilities.skill_delivery,
                SkillDeliveryMode::PromptIndexOnly
            );

            // 2. 验证回退 CLI 路径发射 CapabilityDegraded("opencode_acp_fallback_cli") 并透出流式文本
            let mut req = base_exec_request(tmp.path(), &stage.display().to_string());
            req.resume_session_id = Some("prev-sess".into());
            req.env = vec![EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: user_cfg.display().to_string(),
            }];

            let session = OpenCodeSession::new(req, fake_opencode);
            let (tx, mut rx) = mpsc::unbounded_channel();
            session.run_events(EventSink::Channel(tx)).await;

            // 回退模式下 send_followup 应返回明确错误提示
            let followup_res = session.send_followup("more".into(), vec![]).await.unwrap();
            assert!(matches!(followup_res, WitResult::Err(_)));

            let mut degraded_reasons = Vec::new();
            let mut bound_sid = None;
            let mut text = String::new();
            let mut completed = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::CapabilityDegraded(r) => degraded_reasons.push(r),
                    AgentEvent::SessionBound(s) => bound_sid = Some(s),
                    AgentEvent::TextDelta(t) => text.push_str(&t),
                    AgentEvent::Completed(_) => completed = true,
                    AgentEvent::Failed(e) => panic!("CLI 回退意外失败: {e}"),
                    _ => {}
                }
            }

            assert_eq!(degraded_reasons, vec!["opencode_acp_fallback_cli"]);
            assert_eq!(bound_sid.as_deref(), Some("oc-cli-99"));
            assert_eq!(text, "hello from cli");
            assert!(completed);

            let dumped: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&env_dump).unwrap()).unwrap();
            let args_arr: Vec<String> = dumped["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert!(args_arr.contains(&"--format".into()));
            assert!(args_arr.contains(&"json".into()));
            assert!(args_arr.contains(&"--session".into()));
            assert!(args_arr.contains(&"prev-sess".into()));
            assert_eq!(dumped["zf_runtime"], "opencode");
            assert_eq!(dumped["has_hook_plugin"], true);
            assert_eq!(dumped["has_auth"], true);
            assert!(dumped["config_content"]["instructions"][0]
                .as_str()
                .unwrap()
                .ends_with("system-prompt.md"));

            // 会话结束后 Overlay 已清理，用户原目录零污染
            assert!(!stage.join("overlay-opencode").exists());
            assert_eq!(
                std::fs::read_to_string(user_cfg.join("auth.json")).unwrap(),
                "auth-v1"
            );
        }
    }

    #[tokio::test]
    async fn probe_acp_support_rejects_root_help_fallback_and_kills_hanging_process() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            // 1. 某些旧 CLI 对未知子命令返回 exit 0 但仅回显不含 acp 的主帮助
            let root_help = tmp.path().join("root-help-opencode");
            write_executable(
                &root_help,
                "#!/bin/sh\necho 'Usage: opencode run [options]'\nexit 0\n",
            );
            assert!(
                !probe_acp_support(&root_help, &[], Duration::from_secs(2)).await,
                "不含 acp 字样的主帮助兜底输出不得被误判为支持 ACP"
            );

            // 2. 超时探测必须立即整树回收
            let hanging = tmp.path().join("hanging-opencode");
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
    async fn opencode_session_interrupt_shuts_down_acp_and_cli_without_premature_overlay_drop() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let user_cfg = tmp.path().join("user-opencode-int");
            std::fs::create_dir_all(&user_cfg).unwrap();
            std::fs::write(user_cfg.join("auth.json"), "auth-int").unwrap();

            // 1. ACP 运行中 interrupt：回收进程树并在结束后清理 Overlay
            let stage_acp = tmp.path().join("stage-int-acp");
            let fake_acp = tmp.path().join("fake-opencode-int-acp");
            write_executable(
                &fake_acp,
                r#"#!/usr/bin/env python3
import json, sys, time

args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 2.0.14")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args and args[0] == "acp":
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
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"oc-int-1"}}), flush=True)
        elif method == "session/set_model":
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
        elif method == "session/prompt":
            time.sleep(30)
"#,
            );

            let mut req = base_exec_request(tmp.path(), &stage_acp.display().to_string());
            req.env = vec![EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: user_cfg.display().to_string(),
            }];
            let session = Arc::new(OpenCodeSession::new(req, fake_acp));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let sess_for_run = Arc::clone(&session);
            let run_task = tokio::spawn(async move {
                sess_for_run.run_events(EventSink::Channel(tx)).await;
            });

            let bound = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("等待 SessionBound 超时")
                .expect("通道意外关闭");
            assert!(matches!(bound, AgentEvent::SessionBound(ref s) if s == "oc-int-1"));
            assert!(stage_acp.join("overlay-opencode").exists());

            let started = std::time::Instant::now();
            let res = session.interrupt().await.unwrap();
            assert!(matches!(res, WitResult::Ok(())));
            tokio::time::timeout(Duration::from_secs(5), run_task)
                .await
                .expect("interrupt 后 ACP 事件循环应迅速结束")
                .unwrap();
            assert!(started.elapsed() < Duration::from_secs(4));
            assert!(!stage_acp.join("overlay-opencode").exists());

            // 2. CLI 回退运行中 interrupt：通过 cancel_notify 立即整树回收子进程且在退出后才清理 Overlay
            let stage_cli = tmp.path().join("stage-int-cli");
            let cli_overlay_ok_on_term = tmp.path().join("cli-overlay-ok.txt");
            let fake_cli = tmp.path().join("fake-opencode-int-cli");
            write_executable(
                &fake_cli,
                &format!(
                    r#"#!/usr/bin/env python3
import json, os, signal, sys, time

flag = {flag:?}
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 1.8.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
if args and args[0] == "run":
    cfg_dir = os.environ.get("OPENCODE_CONFIG_DIR", "")
    def on_term(_sig, _frame):
        # 收到 SIGTERM 时 Overlay 必须仍然完好存在（未被 interrupt 抢先释放）
        if os.path.isdir(cfg_dir):
            with open(flag, "w") as f:
                f.write("overlay-alive-on-term")
        sys.exit(0)
    signal.signal(signal.SIGTERM, on_term)
    print(json.dumps({{"sessionID":"oc-cli-int","type":"text","part":{{"text":"running"}}}}), flush=True)
    time.sleep(30)
"#,
                    flag = cli_overlay_ok_on_term.display().to_string()
                ),
            );

            let mut req_cli = base_exec_request(tmp.path(), &stage_cli.display().to_string());
            req_cli.env = vec![EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: user_cfg.display().to_string(),
            }];
            let cli_session = Arc::new(OpenCodeSession::new(req_cli, fake_cli.clone()));
            let (tx2, mut rx2) = mpsc::unbounded_channel();
            let cli_for_run = Arc::clone(&cli_session);
            let cli_task = tokio::spawn(async move {
                cli_for_run.run_events(EventSink::Channel(tx2)).await;
            });

            // 等到收到 SessionBound 说明 CLI 子进程已就绪
            loop {
                let ev = tokio::time::timeout(Duration::from_secs(5), rx2.recv())
                    .await
                    .expect("等待 CLI 启动事件超时")
                    .expect("通道意外关闭");
                if matches!(ev, AgentEvent::SessionBound(ref s) if s == "oc-cli-int") {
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
            assert!(!stage_cli.join("overlay-opencode").exists());

            // 3. 启动前已取消：run_events 直接早退，不创建 Overlay
            let stage_pre = tmp.path().join("stage-pre-cancel");
            let req_pre = base_exec_request(tmp.path(), &stage_pre.display().to_string());
            let pre_session = OpenCodeSession::new(req_pre, fake_cli);
            let _ = pre_session.interrupt().await.unwrap();
            let (tx3, _rx3) = mpsc::unbounded_channel();
            pre_session.run_events(EventSink::Channel(tx3)).await;
            assert!(
                !stage_pre.exists(),
                "取消后再进入 run_events 应早退且不创建 stage/Overlay 目录"
            );

            assert_eq!(
                std::fs::read_to_string(user_cfg.join("auth.json")).unwrap(),
                "auth-int"
            );
        }
    }

    #[test]
    fn normalize_opencode_model_display_name_strips_duplicate_provider_prefix() {
        assert_eq!(
            normalize_opencode_model_display_name(
                "magpie/qoder/dfmodel",
                Some("magpie / DeepSeek-Flash · Qoder"),
            ),
            "DeepSeek-Flash · Qoder"
        );
        assert_eq!(
            normalize_opencode_model_display_name(
                "anthropic/claude-sonnet-4-5",
                Some("Anthropic / Claude Sonnet 4.5"),
            ),
            "Claude Sonnet 4.5"
        );
        assert_eq!(
            normalize_opencode_model_display_name("openai/gpt-5", Some("GPT-5")),
            "GPT-5"
        );
        assert_eq!(
            normalize_opencode_model_display_name(
                "magpie/qoder/dfmodel",
                Some("Custom / DeepSeek-Flash"),
            ),
            "Custom / DeepSeek-Flash"
        );
        assert_eq!(
            normalize_opencode_model_display_name("magpie/qoder/dfmodel", None),
            "magpie/qoder/dfmodel"
        );
    }

    #[tokio::test]
    async fn probe_with_config_prefers_acp_model_display_names_and_deletes_temp_session() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let deleted_flag = tmp.path().join("deleted-sid.txt");
            let fake_opencode = tmp.path().join("fake-opencode-models");
            write_executable(
                &fake_opencode,
                &format!(
                    r#"#!/usr/bin/env python3
import json, sys

deleted_flag = {flag:?}
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args == ["models"]:
    print("magpie/qoder/dfmodel")
    sys.exit(0)
if args and args[0] == "acp":
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": 1,
                    "agentCapabilities": {{
                        "sessionCapabilities": {{ "delete": {{}} }}
                    }}
                }}
            }}), flush=True)
        elif method == "session/new":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "sessionId": "probe-temp-1",
                    "configOptions": [{{
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "magpie/aws-quick/balanced",
                        "options": [
                            {{ "value": "magpie/qoder/dfmodel", "name": "magpie / DeepSeek-Flash · Qoder" }},
                            {{
                                "group": "quick",
                                "name": "Quick",
                                "options": [
                                    {{ "value": "magpie/aws-quick/balanced", "name": "magpie / Auto Balanced · AWS Quick", "description": "auto" }}
                                ]
                            }}
                        ]
                    }}]
                }}
            }}), flush=True)
        elif method == "session/set_config_option":
            val = params.get("value")
            if val == "magpie/qoder/dfmodel":
                print(json.dumps({{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "configOptions": [
                            {{ "id": "model", "category": "model", "currentValue": val }},
                            {{
                                "id": "effort",
                                "category": "thought_level",
                                "type": "select",
                                "currentValue": "default",
                                "options": [
                                    {{ "value": "low", "name": "Low" }},
                                    {{ "value": "high", "name": "High" }},
                                    {{ "value": "max", "name": "Max" }},
                                    {{ "value": "default", "name": "Default" }}
                                ]
                            }}
                        ]
                    }}
                }}), flush=True)
            else:
                print(json.dumps({{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "configOptions": [
                            {{ "id": "model", "category": "model", "currentValue": val }}
                        ]
                    }}
                }}), flush=True)
        elif method == "session/delete":
            with open(deleted_flag, "w") as f:
                f.write(params.get("sessionId", ""))
            print(json.dumps({{"jsonrpc": "2.0", "id": mid, "result": {{}}}}), flush=True)
"#,
                    flag = deleted_flag.display().to_string()
                ),
            );

            let adapter = OpenCodeRuntimeImpl;
            let info = adapter
                .probe_with_config(Some(fake_opencode.display().to_string()), vec![])
                .await
                .unwrap();

            assert!(info.capabilities.supports_reasoning_effort);
            assert_eq!(info.models.len(), 2);
            assert_eq!(info.models[0].id, "magpie/qoder/dfmodel");
            assert_eq!(info.models[0].display_name, "DeepSeek-Flash · Qoder");
            assert_eq!(info.models[0].default_reasoning_effort.as_deref(), Some("default"));
            assert_eq!(
                info.models[0].supported_reasoning_efforts,
                vec!["low", "high", "max", "default"]
            );
            assert!(!info.models[0].is_default);

            assert_eq!(info.models[1].id, "magpie/aws-quick/balanced");
            assert_eq!(info.models[1].display_name, "Auto Balanced · AWS Quick");
            assert_eq!(info.models[1].description.as_deref(), Some("auto"));
            assert!(info.models[1].supported_reasoning_efforts.is_empty());
            assert!(info.models[1].is_default);

            assert_eq!(
                std::fs::read_to_string(&deleted_flag).unwrap(),
                "probe-temp-1",
                "探测完成后必须调用 session/delete 清理临时会话"
            );
        }
    }
}
