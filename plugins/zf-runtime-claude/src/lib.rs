//! Claude Code CLI Runtime 适配器（`claude -p --output-format stream-json --verbose`）。
//! 强制禁用原生 `AskUserQuestion` 工具，允许节点内按需使用子代理，封闭交互 stdin，并挂载 ZeroFlow MCP 与 Hooks。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, HookSpec, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage,
    ToolPolicySpec, TransportMode,
};
use zf_runtime_kit::materialize::{
    pascal_hook_event_name, render_standard_mcp_servers_json, shell_join_command,
};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// Claude Code 命令行内联 `--append-system-prompt` 字节上限；超过该上限或包含控制字符时改写文件。
const CLAUDE_INLINE_SYSTEM_PROMPT_MAX_BYTES: usize = 32_768;

/// Claude Code 长连接单轮/多轮 stdin 状态机（单一互斥锁保护，确保 `send_followup` 与 `result` 终结无竞态）。
struct ClaudeTurnState {
    stdin: Option<tokio::process::ChildStdin>,
    /// 旧版 CLI 的兜底计数：按发送的用户消息次数预估还需等待的 result 数量
    pending_turns: usize,
    /// 已发送但尚未出现在任何 `result.user_message_uuids` 中的用户消息 uuid
    outstanding_prompts: HashSet<String>,
    /// 是否采用 `result.user_message_uuids` 精确记账（None=尚未收到首个 result；Some(false)=旧版 CLI 退回计数模式）
    use_result_uuid_accounting: Option<bool>,
    closed: bool,
}

impl ClaudeTurnState {
    /// 关闭当前回合状态并释放 stdin，同时清空待回显消息记录。
    fn close(&mut self) {
        self.closed = true;
        self.pending_turns = 0;
        self.outstanding_prompts.clear();
        self.use_result_uuid_accounting = Some(false);
        let _ = self.stdin.take();
    }
}

struct ClaudeSession {
    req: ExecRequest,
    binary: String,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    turn_state: Arc<Mutex<ClaudeTurnState>>,
}

/// 当调用方未提供 `stage_dir` 时创建的兜底临时目录守卫，会话结束时自动回收。
struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Claude Code 单次会话的可测启动装配结果（运行期配置全部落盘于 `stage_dir`，绝不触碰 `~/.claude`）。
#[derive(Debug, Clone)]
pub struct PreparedClaudeLaunch {
    /// 传递给 `claude` CLI 的完整参数列表
    pub args: Vec<String>,
    /// 注入到子进程的环境变量列表（强制包含 `ZF_RUNTIME=claude`）
    pub env: Vec<(String, String)>,
    /// 当附件包含受支持图片时为 `true`，启用 `--input-format stream-json`
    pub use_stream_json_input: bool,
    /// 通过 stdin 写入的完整提示词或 stream-json 多模态载荷
    pub stdin_bytes: Vec<u8>,
    /// stream-json 模式下为首条用户消息生成的 uuid，用于对齐 `result.user_message_uuids` 精确记账
    pub initial_prompt_uuid: Option<String>,
    /// 若 `mcp_servers` 非空，写入的 `<stage_dir>/claude-mcp.json` 路径
    pub mcp_config_path: Option<PathBuf>,
    /// 写入的 `<stage_dir>/claude-settings.json` 路径
    pub settings_path: PathBuf,
    /// 当系统提示词超长或包含控制字符时写入的 `<stage_dir>/system-prompt.md` 路径
    pub system_prompt_path: Option<PathBuf>,
    /// 仅当 `req.stage_dir` 为空字符串时生成的兜底临时目录
    pub fallback_stage_dir: Option<PathBuf>,
}

/// 渲染 Claude Code `--settings` JSON（含 permissions、hooks 与默认 `ENABLE_TOOL_SEARCH=auto`）。
pub fn render_claude_settings_json(
    hooks: &[HookSpec],
    tool_policy: &ToolPolicySpec,
    req_env: &[EnvPair],
) -> Value {
    let mut hooks_map: serde_json::Map<String, Value> = serde_json::Map::new();
    for h in hooks {
        let ev_name = pascal_hook_event_name(h.event);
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

/// 将统一 `/skill:<name> [args]` 语法改写为 Claude Code 原生 `/<name> [args]` 命令。
fn rewrite_claude_skill_slash(prompt: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = prompt.trim();
    if let Some(rest) = trimmed.strip_prefix("/skill:") {
        let mut parts = rest.splitn(2, char::is_whitespace);
        if let Some(skill_name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) {
            let trailing = parts.next().map(str::trim).filter(|s| !s.is_empty());
            return std::borrow::Cow::Owned(match trailing {
                Some(args) => format!("/{skill_name} {args}"),
                None => format!("/{skill_name}"),
            });
        }
    }
    std::borrow::Cow::Borrowed(prompt)
}

/// 为平铺 Skill 根目录在 `stage_dir` 内构建 Claude Code 可发现的 `.claude/skills/<name>` 兼容目录。
fn ensure_claude_skill_plugin_dir(stage_dir: &Path, flat_root: &Path, idx: usize) -> Option<PathBuf> {
    if !flat_root.is_dir() {
        return None;
    }
    let plugin_root = stage_dir.join(format!("claude-skills-plugin-{idx}"));
    let claude_skills = plugin_root.join(".claude").join("skills");
    if std::fs::create_dir_all(&claude_skills).is_err() {
        return None;
    }
    if let Ok(entries) = std::fs::read_dir(flat_root) {
        for entry in entries.flatten() {
            let src = entry.path();
            if !src.is_dir() {
                continue;
            }
            let dest = claude_skills.join(entry.file_name());
            if dest.exists() {
                continue;
            }
            #[cfg(unix)]
            let linked = std::os::unix::fs::symlink(&src, &dest).is_ok();
            #[cfg(windows)]
            let linked = std::os::windows::fs::symlink_dir(&src, &dest).is_ok();
            #[cfg(not(any(unix, windows)))]
            let linked = false;
            if !linked {
                let _ = copy_dir_simple(&src, &dest);
            }
        }
    }
    Some(plugin_root)
}

fn copy_dir_simple(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_simple(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// 生成诚实的 Claude Code 运行时能力声明。
pub fn claude_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::NativeStream,
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
    }
}

/// 将运行期敏感配置安全写入目标文件（Unix 下强制 `0o600`，消除进程 umask 影响）。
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

/// 纯可测的 Claude Code 启动装配函数：
/// 将运行期 MCP、Settings、超长系统提示词全部写入 `req.stage_dir`，绝不修改用户 `~/.claude`。
pub fn prepare_claude_launch(req: &ExecRequest) -> std::result::Result<PreparedClaudeLaunch, String> {
    let raw_stage = req.stage_dir.trim();
    let (stage_dir, mut fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Claude stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-claude-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Claude 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        // 立即由 RAII 守卫托管，确保后续任一装配步骤报错提前返回时自动清理临时目录
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("设置兜底临时目录 `{}` 权限 0700 失败: {e}", dir.display()))?;
        }
        (dir, guard)
    };

    // 普通对话默认开启 `--input-format stream-json` 以支持运行中 `send_followup` 实时追加消息；
    // 原生斜杠命令（如 `/compact` 或由 `/skill:<name>` 改写后的 `/<name>`）在无图片附件时继续使用纯文本 stdin。
    let effective_prompt = rewrite_claude_skill_slash(&req.prompt);
    let is_native_slash = effective_prompt.trim_start().starts_with('/');
    let (use_stream_json_input, stdin_bytes, initial_prompt_uuid) = if is_native_slash
        && req.attachments.is_empty()
    {
        let (has_image_payload, bytes) =
            build_claude_stdin_payload(&effective_prompt, &req.attachments);
        (has_image_payload, bytes, None)
    } else {
        let prompt_uuid = uuid::Uuid::new_v4().to_string();
        let bytes = build_claude_stream_json_user_line(
            &effective_prompt,
            &req.attachments,
            &prompt_uuid,
            None,
        );
        (true, bytes, Some(prompt_uuid))
    };

    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--include-partial-messages".into(),
        "--permission-mode".into(),
        "acceptEdits".into(),
        "--permission-prompts".into(),
        "none".into(),
    ];
    if use_stream_json_input {
        args.push("--input-format".into());
        args.push("stream-json".into());
    }

    if !req.model.trim().is_empty() && req.model != "default" {
        args.push("--model".into());
        args.push(req.model.clone());
    }
    if let Some(effort) = req
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--effort".into());
        args.push(effort.to_string());
    }

    // 系统提示词超 32KB 或含控制字符（含换行/制表/NUL 等）时落盘至 <stage_dir>/system-prompt.md
    let mut system_prompt_path = None;
    if !req.system_prompt.trim().is_empty() {
        let needs_file = req.system_prompt.len() > CLAUDE_INLINE_SYSTEM_PROMPT_MAX_BYTES
            || req.system_prompt.chars().any(char::is_control);
        if needs_file {
            let prompt_path = stage_dir.join("system-prompt.md");
            write_stage_file_0600(&prompt_path, req.system_prompt.as_bytes())
                .map_err(|e| format!("写入 Claude 系统提示词文件失败: {e}"))?;
            args.push("--append-system-prompt-file".into());
            args.push(prompt_path.display().to_string());
            system_prompt_path = Some(prompt_path);
        } else {
            args.push("--append-system-prompt".into());
            args.push(req.system_prompt.clone());
        }
    }

    // MCP 配置写入 <stage_dir>/claude-mcp.json，并以单 token `--mcp-config=<path>` 配合 `--strict-mcp-config` 传入，
    // 防止 Claude CLI 的 variadic 参数解析吞掉后续选项或位置参数。
    let mut mcp_config_path = None;
    if !req.mcp_servers.is_empty() {
        let mcp_json = render_standard_mcp_servers_json(&req.mcp_servers);
        let mcp_path = stage_dir.join("claude-mcp.json");
        let serialized = serde_json::to_string_pretty(&mcp_json)
            .map_err(|e| format!("序列化 Claude MCP 配置失败: {e}"))?;
        write_stage_file_0600(&mcp_path, serialized.as_bytes())
            .map_err(|e| format!("写入 Claude MCP 配置文件失败: {e}"))?;
        args.push(format!("--mcp-config={}", mcp_path.display()));
        args.push("--strict-mcp-config".into());
        mcp_config_path = Some(mcp_path);
    }

    // Settings 配置写入 <stage_dir>/claude-settings.json，隔离用户全局 ~/.claude/settings.json
    let settings_json = render_claude_settings_json(&req.hooks, &req.tool_policy, &req.env);
    let settings_path = stage_dir.join("claude-settings.json");
    let serialized_settings = serde_json::to_string_pretty(&settings_json)
        .map_err(|e| format!("序列化 Claude settings 配置失败: {e}"))?;
    write_stage_file_0600(&settings_path, serialized_settings.as_bytes())
        .map_err(|e| format!("写入 Claude settings 配置文件失败: {e}"))?;
    args.push("--settings".into());
    args.push(settings_path.display().to_string());

    // 挂载 Skill 根目录（若传入平铺目录不含 `.claude/skills`，由本插件在 stage_dir 内按需构建 Claude 兼容目录）
    let mut added_dirs: Vec<String> = Vec::new();
    for (idx, sr) in req.skill_roots.iter().enumerate() {
        let plugin_candidate = sr.plugin_dir.trim();
        let root_candidate = sr.root_dir.trim();
        let resolved_dir: String = if !plugin_candidate.is_empty()
            && Path::new(plugin_candidate).join(".claude").join("skills").is_dir()
        {
            plugin_candidate.to_string()
        } else if !root_candidate.is_empty() {
            ensure_claude_skill_plugin_dir(&stage_dir, Path::new(root_candidate), idx)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    if !plugin_candidate.is_empty() {
                        plugin_candidate.to_string()
                    } else {
                        root_candidate.to_string()
                    }
                })
        } else {
            plugin_candidate.to_string()
        };
        if !resolved_dir.is_empty() && !added_dirs.iter().any(|d| d == &resolved_dir) {
            added_dirs.push(resolved_dir.clone());
            args.push("--add-dir".into());
            args.push(resolved_dir);
        }
    }
    let cwd_path = Path::new(&req.cwd);
    for att in &req.attachments {
        if let Some(parent) = Path::new(&att.path).parent() {
            if !parent.as_os_str().is_empty() && !parent.starts_with(cwd_path) {
                let parent_str = parent.display().to_string();
                if !added_dirs.iter().any(|d| d == &parent_str) {
                    added_dirs.push(parent_str.clone());
                    args.push("--add-dir".into());
                    args.push(parent_str);
                }
            }
        }
    }

    if let Some(rsid) = req
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".into());
        args.push(rsid.to_string());
    }

    // 强制禁用原生交互提问工具 AskUserQuestion，并透传策略中声明的全部禁用工具
    let mut disallowed = vec!["AskUserQuestion".to_string()];
    for t in &req.tool_policy.disallowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !disallowed.iter().any(|d| d == trimmed) {
            disallowed.push(trimmed.to_string());
        }
    }
    args.push("--disallowedTools".into());
    args.push(disallowed.join(","));

    // 优先直接透传上游已编译好的 allowed_tools；仅在未提供显式列表时按策略推导默认放行集合
    let mut allowed_tools: Vec<String> = Vec::new();
    for t in &req.tool_policy.allowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !allowed_tools.iter().any(|a| a == trimmed) {
            allowed_tools.push(trimmed.to_string());
        }
    }
    if allowed_tools.is_empty() {
        let mut mcp_keys = Vec::new();
        for srv in &req.mcp_servers {
            let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
            if !mcp_keys.iter().any(|x| x == &key) {
                mcp_keys.push(key);
            }
        }
        for k in mcp_keys {
            allowed_tools.push(format!("mcp__{k}"));
            allowed_tools.push(format!("mcp__{k}__*"));
        }
        let allow_shell = req.tool_policy.allow_shell
            && req
                .env
                .iter()
                .find(|kv| kv.key == "ZF_ALLOW_SHELL")
                .map(|kv| kv.value.trim() != "0")
                .unwrap_or(true);
        let zf_bin_env = (!req.tool_policy.zf_bin_path.trim().is_empty())
            .then(|| req.tool_policy.zf_bin_path.trim().to_string())
            .or_else(|| {
                req.env
                    .iter()
                    .find(|kv| kv.key == "ZF_BIN")
                    .map(|kv| kv.value.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        for tool in [
            "Read",
            "Glob",
            "Grep",
            "LS",
            "WebSearch",
            "WebFetch",
            "TodoWrite",
            "ToolSearch",
            "Agent",
            "Task",
        ] {
            if !disallowed.iter().any(|d| d == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
        if req.tool_policy.allow_file_write {
            for tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
                if !disallowed.iter().any(|d| d == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        }
        if allow_shell {
            for tool in ["Bash", "PowerShell"] {
                if !disallowed.iter().any(|d| d == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        } else {
            allowed_tools.push("Bash(zf *)".to_string());
            if let Some(bin) = zf_bin_env {
                if Path::new(&bin).is_absolute() {
                    let norm = bin.replace('\\', "/");
                    allowed_tools.push(format!("Bash({norm} *)"));
                }
            }
        }
    }
    if !allowed_tools.is_empty() {
        args.push("--allowedTools".into());
        args.push(allowed_tools.join(","));
    }

    for arg in &req.extra_args {
        if !arg.trim().is_empty() {
            args.push(arg.clone());
        }
    }

    // 构造子进程环境变量：不区分大小写剔除外部可能残留的 ZF_RUNTIME / ZF_HOOK_FORMAT 并强制覆写
    let mut env: Vec<(String, String)> = req
        .env
        .iter()
        .filter(|kv| {
            !kv.key.eq_ignore_ascii_case("ZF_RUNTIME")
                && !kv.key.eq_ignore_ascii_case("ZF_HOOK_FORMAT")
        })
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();
    if !env
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("ENABLE_TOOL_SEARCH"))
    {
        env.push(("ENABLE_TOOL_SEARCH".into(), "auto".into()));
    }
    if !env
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT"))
    {
        // 关闭 Claude Code stdio MCP 空闲超时检查，确保人类长时间不裁决时审批工具持续阻塞
        env.push(("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT".into(), "0".into()));
    }
    env.push(("ZF_RUNTIME".into(), "claude".into()));
    env.push(("ZF_HOOK_FORMAT".into(), "nested".into()));

    Ok(PreparedClaudeLaunch {
        args,
        env,
        use_stream_json_input,
        stdin_bytes,
        initial_prompt_uuid,
        mcp_config_path,
        settings_path,
        system_prompt_path,
        fallback_stage_dir: fallback_guard.0.take(),
    })
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ClaudeSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let launch = match prepare_claude_launch(&self.req) {
            Ok(l) => l,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return Ok(());
            }
        };
        let _fallback_guard = FallbackStageGuard(launch.fallback_stage_dir.clone());

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }
        configure_isolated_command(&mut cmd);

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `claude` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        // 通过 stdin 写入首条 prompt：
        // - stream-json 模式：保持 stdin 打开交由 `turn_state` 管理，支持运行中通过 `send_followup` 实时追加消息；
        // - 纯文本模式（如原生斜杠命令）：写完立即关闭 stdin 触发单轮执行。
        let stdin_bytes = launch.stdin_bytes;
        if launch.use_stream_json_input {
            if let Some(mut stdin) = spawned.stdin.take() {
                if let Err(e) = stdin.write_all(&stdin_bytes).await {
                    let _ = out
                        .send(&AgentEvent::Failed(format!("写入 Claude stdin 失败: {e}")))
                        .await;
                    let _ = out.end();
                    return Ok(());
                }
                let _ = stdin.flush().await;
                let mut state = self.turn_state.lock().await;
                state.stdin = Some(stdin);
                state.pending_turns = 1;
                state.outstanding_prompts.clear();
                if let Some(uuid) = &launch.initial_prompt_uuid {
                    state.outstanding_prompts.insert(uuid.clone());
                }
                state.use_result_uuid_accounting = None;
                state.closed = false;
            }
        } else if let Some(mut stdin) = spawned.stdin.take() {
            tokio::spawn(async move {
                let _ = stdin.write_all(&stdin_bytes).await;
                let _ = stdin.shutdown().await;
            });
        }

        let Some(stdout) = spawned.stdout.take() else {
            let _ = out
                .send(&AgentEvent::Failed("claude stdout 管道不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        let stderr_handle = spawned.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        *self.child.lock().await = Some(spawned);

        let mut lines = BufReader::new(stdout).lines();
        let mut completed_sent = false;
        let mut last_error: Option<String> = None;
        let mut streamed_text_in_turn = false;
        let mut streamed_thinking_in_turn = false;
        let mut saw_local_or_compact_output = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
                }
                let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if ev_type == "error" {
                    let err_msg = v
                        .pointer("/error/message")
                        .or_else(|| v.get("message"))
                        .or_else(|| v.get("error"))
                        .and_then(|s| s.as_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| trimmed.to_string());
                    last_error = Some(err_msg.clone());
                    let _ = out.send(&AgentEvent::Failed(err_msg)).await;
                    completed_sent = true;
                    break;
                }
                if ev_type == "system" {
                    let subtype = v.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                    match subtype {
                        "status" => {
                            if v.get("status").and_then(|s| s.as_str()) == Some("compacting") {
                                let _ = out
                                    .send(&AgentEvent::ThinkingDelta(
                                        "正在压缩 Claude Code 会话上下文...\n".to_string(),
                                    ))
                                    .await;
                            }
                        }
                        "compact_boundary" => {
                            let trigger = v
                                .pointer("/compact_metadata/trigger")
                                .and_then(|s| s.as_str())
                                .unwrap_or("manual");
                            let pre_tokens = v
                                .pointer("/compact_metadata/pre_tokens")
                                .and_then(|n| n.as_u64());
                            let msg = match pre_tokens {
                                Some(tok) => format!(
                                    "已完成会话上下文压缩（触发方式: {trigger}，压缩前约 {tok} tokens）。\n"
                                ),
                                None => format!(
                                    "已完成会话上下文压缩（触发方式: {trigger}）。\n"
                                ),
                            };
                            saw_local_or_compact_output = true;
                            let _ = out.send(&AgentEvent::TextDelta(msg)).await;
                        }
                        "local_command_output" => {
                            if let Some(raw_content) = v.get("content").and_then(|s| s.as_str()) {
                                let cleaned = strip_ansi_codes(raw_content).trim().to_string();
                                if !cleaned.is_empty() {
                                    saw_local_or_compact_output = true;
                                    let _ = out
                                        .send(&AgentEvent::TextDelta(format!("{cleaned}\n")))
                                        .await;
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if matches!(ev_type, "user" | "assistant") {
                    let (parsed_events, saw_local_out) = parse_claude_message_events(
                        ev_type,
                        &v,
                        &mut streamed_text_in_turn,
                        &mut streamed_thinking_in_turn,
                    );
                    if saw_local_out {
                        saw_local_or_compact_output = true;
                    }
                    for ev in parsed_events {
                        let _ = out.send(&ev).await;
                    }
                    continue;
                }
                if ev_type == "stream_event" {
                    if let Some(ev) = v.get("event") {
                        let inner_type = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if inner_type == "message_start" {
                            streamed_text_in_turn = false;
                            streamed_thinking_in_turn = false;
                        } else if inner_type == "content_block_start" {
                            if ev.pointer("/content_block/type").and_then(|t| t.as_str())
                                == Some("thinking")
                                && streamed_thinking_in_turn
                            {
                                let _ = out
                                    .send(&AgentEvent::ThinkingDelta("\n\n".to_string()))
                                    .await;
                            }
                        } else if inner_type == "content_block_delta" {
                            if let Some(delta) = ev.get("delta") {
                                match delta.get("type").and_then(|t| t.as_str()) {
                                    Some("text_delta") => {
                                        if let Some(txt) =
                                            delta.get("text").and_then(|t| t.as_str())
                                        {
                                            if !txt.is_empty() {
                                                streamed_text_in_turn = true;
                                                let _ = out
                                                    .send(&AgentEvent::TextDelta(txt.to_string()))
                                                    .await;
                                            }
                                        }
                                    }
                                    Some("thinking_delta") => {
                                        if let Some(th) =
                                            delta.get("thinking").and_then(|t| t.as_str())
                                        {
                                            if !th.is_empty() {
                                                streamed_thinking_in_turn = true;
                                                let _ = out
                                                    .send(&AgentEvent::ThinkingDelta(
                                                        th.to_string(),
                                                    ))
                                                    .await;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    continue;
                }
                if ev_type == "result" {
                    if let Some(u) = v.get("usage") {
                        let _ = out
                            .send(&AgentEvent::Usage(TokenUsage {
                                input_tokens: u
                                    .get("input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                output_tokens: u
                                    .get("output_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                cache_read_tokens: u
                                    .get("cache_read_input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            }))
                            .await;
                    }
                    let subtype = v.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                    let errors_joined: Option<String> = v
                        .get("errors")
                        .and_then(|e| e.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(ToString::to_string))
                                .collect::<Vec<_>>()
                                .join("; ")
                        })
                        .filter(|s| !s.trim().is_empty());
                    let is_error = v
                        .get("is_error")
                        .and_then(|b| b.as_bool())
                        .unwrap_or(false)
                        || subtype.starts_with("error")
                        || errors_joined.is_some();
                    let summary = v
                        .get("result")
                        .and_then(|r| r.as_str())
                        .map(ToString::to_string);
                    if is_error {
                        let fail_msg = summary
                            .filter(|s| !s.trim().is_empty())
                            .or(errors_joined)
                            .unwrap_or_else(|| {
                                if subtype.is_empty() {
                                    "Claude Code 执行返回错误".into()
                                } else {
                                    format!("Claude Code 执行失败 ({subtype})")
                                }
                            });
                        self.turn_state.lock().await.close();
                        last_error = Some(fail_msg.clone());
                        let _ = out.send(&AgentEvent::Failed(fail_msg)).await;
                        completed_sent = true;
                        break;
                    }

                    // stream-json 模式下判断是否还有由后续用户消息引发的回合等待处理：
                    // - 新版 Claude Code 在 `result.user_message_uuids` 中回显本轮已并入的用户消息 uuid（含运行中 steering 合并），
                    //   据此移除已消费消息；若仍有未回显的用户消息则继续等待后续 result；
                    // - 旧版 CLI 不回显该字段时退回按发送次数计数。
                    let has_more_turns = if launch.use_stream_json_input {
                        let mut state = self.turn_state.lock().await;
                        let result_uuids: Option<Vec<String>> = v
                            .get("user_message_uuids")
                            .and_then(|x| x.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|u| u.as_str().map(ToString::to_string))
                                    .collect()
                            });
                        let use_uuid_accounting = match state.use_result_uuid_accounting {
                            Some(flag) => flag,
                            None => {
                                let matched = result_uuids.as_ref().is_some_and(|arr| {
                                    arr.iter().any(|u| state.outstanding_prompts.contains(u))
                                });
                                state.use_result_uuid_accounting = Some(matched);
                                matched
                            }
                        };
                        let more = if use_uuid_accounting {
                            if let Some(arr) = result_uuids.as_ref() {
                                for u in arr {
                                    state.outstanding_prompts.remove(u);
                                }
                            }
                            !state.outstanding_prompts.is_empty()
                        } else {
                            state.pending_turns = state.pending_turns.saturating_sub(1);
                            state.pending_turns > 0
                        };
                        if more {
                            true
                        } else {
                            state.closed = true;
                            let _ = state.stdin.take();
                            false
                        }
                    } else {
                        false
                    };
                    if has_more_turns {
                        if streamed_text_in_turn {
                            let _ = out.send(&AgentEvent::TextDelta("\n\n".to_string())).await;
                        }
                        streamed_text_in_turn = false;
                        streamed_thinking_in_turn = false;
                        continue;
                    }

                    if summary.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                    } else if saw_local_or_compact_output {
                        let _ = out.send(&AgentEvent::Completed(None)).await;
                    } else {
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                    }
                    completed_sent = true;
                    break;
                }
            }
        }

        // 确保退出循环后关闭 stdin，避免子进程阻塞等待输入
        self.turn_state.lock().await.close();

        let exit_status = if let Some(mut c) = self.child.lock().await.take() {
            // 给予子进程短暂宽限期正常收敛，超时则整树回收防止挂起的 MCP 进程卡死
            match tokio::time::timeout(Duration::from_secs(3), c.wait()).await {
                Ok(res) => res.ok(),
                Err(_) => {
                    kill_process_tree(&mut c).await;
                    c.try_wait().ok().flatten()
                }
            }
        } else {
            None
        };
        let exit_ok = exit_status.map(|s| s.success()).unwrap_or(false);
        let stderr_text = match stderr_handle {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        if !completed_sent {
            if exit_ok && last_error.is_none() {
                let _ = out.send(&AgentEvent::Completed(None)).await;
            } else {
                let msg = if let Some(err) = last_error {
                    err
                } else if !stderr_text.is_empty() {
                    format!("Claude Code 执行失败: {stderr_text}")
                } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                    format!("Claude Code 进程异常退出（exit code={code}）")
                } else {
                    "Claude Code 进程异常退出".into()
                };
                let _ = out.send(&AgentEvent::Failed(msg)).await;
            }
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        // `priority: "next"` 表示当前回合正在执行工具调用时，在下一个工具边界把消息注入当前回合（不清断回合）；
        // 若回合在此前已结束，则该消息自动作为下一回合执行。
        let followup_uuid = uuid::Uuid::new_v4().to_string();
        let payload = build_claude_stream_json_user_line(
            &message,
            &attachments,
            &followup_uuid,
            Some("next"),
        );
        let mut state = self.turn_state.lock().await;
        if state.closed {
            return Ok(WitResult::Err("Claude Code 当前回合已结束".into()));
        }
        let Some(stdin) = state.stdin.as_mut() else {
            return Ok(WitResult::Err(
                "Claude Code 当前会话未开启流式输入，请等待本轮结束后续跑".into(),
            ));
        };
        if let Err(e) = stdin.write_all(&payload).await {
            return Ok(WitResult::Err(format!("写入 Claude 追加消息失败: {e}")));
        }
        if let Err(e) = stdin.flush().await {
            return Ok(WitResult::Err(format!("刷新 Claude 追加消息失败: {e}")));
        }
        state.pending_turns += 1;
        state.outstanding_prompts.insert(followup_uuid);
        Ok(WitResult::Ok(()))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.turn_state.lock().await.close();
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.turn_state.lock().await.close();
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
    }
}

struct ClaudeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for ClaudeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(probe_claude_runtime(binary_path.as_deref(), &env).await)
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let Some(bin) = resolve_claude_binary_with_env(binary_path.as_deref(), &env) else {
            return Ok(Vec::new());
        };
        let cmds = probe_control_init(&bin, cwd.as_deref(), &env)
            .await
            .map(|c| c.slash_commands)
            .unwrap_or_else(default_claude_slash_commands);
        Ok(cmds)
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_claude_binary_with_env(req.binary_path.as_deref(), &req.env)
        else {
            return Ok(WitResult::Err(
                "未在本机找到 `claude` CLI（已扫描 PATH 及标准/IDE扩展安装路径）".into(),
            ));
        };
        let session = AgentSession::local(ClaudeSession {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
            turn_state: Arc::new(Mutex::new(ClaudeTurnState {
                stdin: None,
                pending_turns: 0,
                outstanding_prompts: HashSet::new(),
                use_result_uuid_accounting: None,
                closed: false,
            })),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn probe_claude_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let bin = resolve_claude_binary_with_env(override_bin, env);
    let Some(bin_path) = bin else {
        return RuntimeInfo {
            id: "claude-code".into(),
            display_name: "Claude Code CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            authenticated: false,
            account_label: None,
            status_message: Some(
                "未检测到 claude CLI，请安装 Claude Code 或在配置中指定可执行路径".into(),
            ),
            capabilities: claude_capabilities(true),
            models: Vec::new(),
            slash_commands: Vec::new(),
        };
    };

    let cli_version = read_cli_version(Path::new(&bin_path), &["--version"], Duration::from_secs(5))
        .await
        .map(|v| format!("{}.{}.{}", v.major, v.minor, v.patch));
    let auth_info = read_auth_status(&bin_path, env).await;
    let ctrl_probe = probe_control_init(&bin_path, None, env).await;

    let version_str = ctrl_probe
        .as_ref()
        .and_then(|c| c.version.clone())
        .or(cli_version);

    let has_env_token = env
        .iter()
        .any(|kv| matches!(kv.key.as_str(), "ANTHROPIC_API_KEY" | "ANTHROPIC_AUTH_TOKEN") && !kv.value.trim().is_empty());

    let authenticated = auth_info
        .as_ref()
        .and_then(|a| a.logged_in)
        .unwrap_or(false)
        || ctrl_probe
            .as_ref()
            .and_then(|c| c.account_label.as_ref())
            .is_some()
        || has_env_token;

    let account_label = auth_info
        .as_ref()
        .and_then(|a| a.label.clone())
        .or_else(|| ctrl_probe.as_ref().and_then(|c| c.account_label.clone()));

    let mut models = ctrl_probe
        .as_ref()
        .map(|c| c.models.clone())
        .unwrap_or_default();

    let mut note = String::new();
    if models.is_empty() {
        let fallback = read_models_from_settings();
        if !fallback.is_empty() {
            models = fallback;
            note = "（控制面握手未返回模型，已从 ~/.claude/settings.json 读取真实模型）".into();
        }
    }

    let slash_commands = ctrl_probe
        .as_ref()
        .map(|c| c.slash_commands.clone())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(default_claude_slash_commands);

    let online = version_str.is_some() || !models.is_empty();
    let status_message = if !online {
        Some(format!("检测到可执行文件 `{bin_path}` 但无法执行版本探测"))
    } else if !authenticated {
        Some(format!(
            "已检测到 Claude CLI ({bin_path})，但尚未登录，请运行 `claude auth login`"
        ))
    } else if models.is_empty() {
        Some(format!(
            "Claude Code 已就绪 ({bin_path})，但未能获取可用模型列表{note}"
        ))
    } else {
        Some(format!(
            "在线就绪 · 已发现 {} 个真实模型{note}",
            models.len()
        ))
    };

    let supports_reasoning = models.is_empty()
        || models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());

    RuntimeInfo {
        id: "claude-code".into(),
        display_name: "Claude Code CLI".into(),
        cli_version: version_str,
        binary_path: Some(bin_path),
        online,
        authenticated,
        account_label,
        status_message,
        capabilities: claude_capabilities(supports_reasoning),
        models,
        slash_commands,
    }
}

struct AuthProbe {
    logged_in: Option<bool>,
    label: Option<String>,
}

async fn read_auth_status(bin: &str, env: &[EnvPair]) -> Option<AuthProbe> {
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    configure_isolated_command(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(text.trim()).ok()?;
    let logged_in = val.get("loggedIn").and_then(|v| v.as_bool());
    let email = val.get("email").and_then(|v| v.as_str());
    let method = val.get("authMethod").and_then(|v| v.as_str());
    let provider = val.get("apiProvider").and_then(|v| v.as_str());
    let label = match (email, method, provider) {
        (Some(e), Some(m), _) => Some(format!("{e} ({m})")),
        (Some(e), None, _) => Some(e.to_string()),
        (None, Some(m), Some(p)) => Some(format!("{p} · {m}")),
        (None, Some(m), None) => Some(m.to_string()),
        _ => None,
    };
    Some(AuthProbe { logged_in, label })
}

struct ControlInitProbe {
    version: Option<String>,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    slash_commands: Vec<SlashCommandDescriptor>,
}

async fn probe_control_init(
    bin: &str,
    cwd: Option<&str>,
    env: &[EnvPair],
) -> Option<ControlInitProbe> {
    let mut cmd = Command::new(bin);
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty() && Path::new(s).is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    configure_isolated_command(&mut cmd);

    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let init_req = json!({
        "type": "control_request",
        "request_id": "zf-probe",
        "request": { "subtype": "initialize" }
    });
    let mut payload = serde_json::to_vec(&init_req).ok()?;
    payload.push(b'\n');
    stdin.write_all(&payload).await.ok()?;
    stdin.flush().await.ok()?;

    let mut lines = BufReader::new(stdout).lines();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let req_id = v
                .pointer("/response/request_id")
                .or_else(|| v.get("request_id"))
                .and_then(|s| s.as_str());
            if req_id != Some("zf-probe") {
                continue;
            }
            let inner = v.pointer("/response/response")?;
            let version = inner
                .get("claude_code_version")
                .and_then(|s| s.as_str())
                .map(ToString::to_string);
            let account_label = inner.get("account").and_then(|acc| {
                let email = acc.get("email").and_then(|s| s.as_str());
                let src = acc.get("tokenSource").and_then(|s| s.as_str());
                let prov = acc.get("apiProvider").and_then(|s| s.as_str());
                match (email, prov, src) {
                    (Some(e), Some(p), _) => Some(format!("{e} ({p})")),
                    (Some(e), None, _) => Some(e.to_string()),
                    (None, Some(p), Some(s)) => Some(format!("{p} · {s}")),
                    (None, None, Some(s)) => Some(s.to_string()),
                    _ => None,
                }
            });

            let slash_commands = parse_claude_initialize_commands(
                inner.get("commands").and_then(|c| c.as_array()).map(|v| v.as_slice()),
            );
            let settings_default = read_settings_default_model();
            let raw_models = inner.get("models").and_then(|m| m.as_array())?;
            let default_resolved = raw_models
                .iter()
                .find(|m| m.get("value").and_then(|v| v.as_str()) == Some("default"))
                .and_then(|m| m.get("resolvedModel").and_then(|v| v.as_str()))
                .map(ToString::to_string);

            let mut models = Vec::new();
            let mut seen = HashMap::<String, usize>::new();
            for m in raw_models {
                let Some(val_id) = m.get("value").and_then(|v| v.as_str()) else {
                    continue;
                };
                if val_id == "default" {
                    continue;
                }
                let resolved = m
                    .get("resolvedModel")
                    .and_then(|v| v.as_str())
                    .unwrap_or(val_id);
                let display_name = m
                    .get("displayName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(val_id)
                    .to_string();
                let desc = m
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(|d| {
                        if resolved != val_id {
                            format!("{d} · {resolved}")
                        } else {
                            d.to_string()
                        }
                    })
                    .or_else(|| {
                        if resolved != val_id {
                            Some(resolved.to_string())
                        } else {
                            None
                        }
                    });
                let efforts: Vec<String> = m
                    .get("supportedEffortLevels")
                    .and_then(|arr| arr.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let ctx_window = if val_id.contains("[1m]")
                    || resolved.contains("[1m]")
                    || desc
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains("1m"))
                {
                    1_000_000
                } else {
                    200_000
                };
                let is_default = settings_default.as_deref() == Some(val_id)
                    || default_resolved.as_deref() == Some(val_id)
                    || (settings_default.is_none()
                        && default_resolved.as_deref() == Some(resolved)
                        && !["opus", "sonnet", "haiku", "fable"].contains(&val_id));

                let desc_obj = ModelDescriptor {
                    id: val_id.to_string(),
                    display_name,
                    context_window: ctx_window,
                    description: desc,
                    is_default,
                    default_reasoning_effort: if efforts.iter().any(|e| e == "medium") {
                        Some("medium".into())
                    } else {
                        efforts.first().cloned()
                    },
                    supported_reasoning_efforts: efforts,
                };
                if let Some(&idx) = seen.get(val_id) {
                    models[idx] = desc_obj;
                } else {
                    seen.insert(val_id.to_string(), models.len());
                    models.push(desc_obj);
                }
            }
            if !models.is_empty() && !models.iter().any(|m| m.is_default) {
                models[0].is_default = true;
            }
            return Some(ControlInitProbe {
                version,
                account_label,
                models,
                slash_commands,
            });
        }
        None
    })
    .await
    .ok()
    .flatten();

    kill_process_tree(&mut child).await;
    result
}

fn claude_home_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".claude"))
        })
}

fn read_settings_default_model() -> Option<String> {
    let path = claude_home_dir()?.join("settings.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
}

fn read_models_from_settings() -> Vec<ModelDescriptor> {
    let Some(path) = claude_home_dir().map(|d| d.join("settings.json")) else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let default_m = val.get("model").and_then(|v| v.as_str()).map(ToString::to_string);
    let mut out = Vec::new();
    if let Some(opts) = val.pointer("/modelPicker/options").and_then(|v| v.as_array()) {
        for opt in opts {
            let Some(id) = opt.get("model").and_then(|v| v.as_str()) else {
                continue;
            };
            let display_name = opt
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_string();
            let description = opt
                .get("description")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let ctx = if id.contains("[1m]") { 1_000_000 } else { 200_000 };
            out.push(ModelDescriptor {
                id: id.to_string(),
                display_name,
                context_window: ctx,
                description,
                is_default: default_m.as_deref() == Some(id),
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            });
        }
    }
    if out.is_empty() {
        if let Some(m) = default_m {
            out.push(ModelDescriptor {
                id: m.clone(),
                display_name: m,
                context_window: 200_000,
                description: Some("来自 ~/.claude/settings.json 默认模型".into()),
                is_default: true,
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            });
        }
    }
    out
}

/// 跨平台扫描本机 `claude` CLI：自定义路径 > 环境变量 > `zf_runtime_kit::proc::find_binary` > Claude 专属/IDE 扩展安装目录。
pub fn resolve_claude_binary(override_path: Option<&str>) -> Option<String> {
    resolve_claude_binary_with_env(override_path, &[])
}

fn resolve_claude_binary_with_env(override_path: Option<&str>, env: &[EnvPair]) -> Option<String> {
    // 1. 优先校验显式 override 路径（复用 find_binary 校验可执行位）
    if let Some(custom) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = find_binary(Some(custom), &[], &[]) {
            return Some(found.display().to_string());
        }
    }
    // 2. 其次校验 CLAUDE_CLI_PATH / ZEROFLOW_CLAUDE_BIN 环境变量指定路径
    for env_key in ["CLAUDE_CLI_PATH", "ZEROFLOW_CLAUDE_BIN"] {
        if let Some(val) = env
            .iter()
            .find(|kv| kv.key.eq_ignore_ascii_case(env_key))
            .map(|kv| kv.value.clone())
            .or_else(|| std::env::var(env_key).ok())
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                if let Some(found) = find_binary(Some(trimmed), &[], &[]) {
                    return Some(found.display().to_string());
                }
            }
        }
    }

    // 3. 扫描自定义 PATH、进程 PATH 及常见标准安装目录
    let env_pairs: Vec<(String, String)> = env
        .iter()
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();
    if let Some(found) = find_binary(None, &["claude"], &env_pairs) {
        return Some(found.display().to_string());
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);

    if let Some(ref h) = home {
        #[cfg(windows)]
        let candidates = [h.join(".claude").join("local").join("claude.exe")];
        #[cfg(not(windows))]
        let candidates = [h.join(".claude").join("local").join("claude")];
        for cand in candidates {
            let cand_str = cand.display().to_string();
            if let Some(found) = find_binary(Some(&cand_str), &[], &[]) {
                return Some(found.display().to_string());
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let p = local_app.join("Programs").join("claude").join("claude.exe");
            let p_str = p.display().to_string();
            if let Some(found) = find_binary(Some(&p_str), &[], &[]) {
                return Some(found.display().to_string());
            }
        }
    }

    // 扫描 VS Code / Cursor / Antigravity 扩展目录内置的 native-binary
    if let Some(ref h) = home {
        let exe_name = if cfg!(windows) { "claude.exe" } else { "claude" };
        let mut ext_bins: Vec<(String, PathBuf)> = Vec::new();
        for ide_dir in [".vscode", ".cursor", ".antigravity"] {
            let ext_root = h.join(ide_dir).join("extensions");
            if let Ok(entries) = std::fs::read_dir(&ext_root) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("anthropic.claude-code-") {
                        let bin = entry
                            .path()
                            .join("resources")
                            .join("native-binary")
                            .join(exe_name);
                        let bin_str = bin.display().to_string();
                        if let Some(found) = find_binary(Some(&bin_str), &[], &[]) {
                            ext_bins.push((name, found));
                        }
                    }
                }
            }
        }
        ext_bins.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, best)) = ext_bins.into_iter().next() {
            return Some(best.display().to_string());
        }
    }

    None
}

const MAX_CLAUDE_INLINE_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

fn normalize_claude_image_mime(att: &AttachmentItem) -> Option<&'static str> {
    if !att.is_image {
        return None;
    }
    let lower = att.mime.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => return Some("image/png"),
        "image/jpeg" | "image/jpg" => return Some("image/jpeg"),
        "image/gif" => return Some("image/gif"),
        "image/webp" => return Some("image/webp"),
        _ => {}
    }
    let ext = Path::new(&att.path)
        .extension()
        .or_else(|| Path::new(&att.name).extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// 构造单行 Claude Code `--input-format stream-json` 用户消息（纯文本与图片附件统一封装为 NDJSON 行）。
/// - `message_uuid` 随消息发送，供新版 CLI 在 `result.user_message_uuids` 中回显，用于精确判定消息是否被 steering 合并进当前回合；
/// - `priority` 为 `Some("next")` 时，运行中发送的消息会在当前回合下一个工具调用边界注入，若回合先结束则开启下一回合。
fn build_claude_stream_json_user_line(
    prompt: &str,
    attachments: &[AttachmentItem],
    message_uuid: &str,
    priority: Option<&str>,
) -> Vec<u8> {
    let mut blocks: Vec<Value> = Vec::new();
    for att in attachments {
        let Some(media_type) = normalize_claude_image_mime(att) else {
            continue;
        };
        let path = Path::new(&att.path);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CLAUDE_INLINE_IMAGE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": encode_base64(&bytes),
            }
        }));
    }
    blocks.push(json!({
        "type": "text",
        "text": prompt,
    }));
    let mut envelope = json!({
        "type": "user",
        "uuid": message_uuid,
        "parent_tool_use_id": null,
        "message": {
            "role": "user",
            "content": blocks,
        }
    });
    if let Some(priority) = priority {
        envelope["priority"] = json!(priority);
    }
    let mut bytes = serde_json::to_vec(&envelope).unwrap_or_else(|_| prompt.as_bytes().to_vec());
    bytes.push(b'\n');
    bytes
}

fn build_claude_stdin_payload(prompt: &str, attachments: &[AttachmentItem]) -> (bool, Vec<u8>) {
    let mut blocks: Vec<Value> = Vec::new();
    for att in attachments {
        let Some(media_type) = normalize_claude_image_mime(att) else {
            continue;
        };
        let path = Path::new(&att.path);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CLAUDE_INLINE_IMAGE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": encode_base64(&bytes),
            }
        }));
    }
    if blocks.is_empty() {
        return (false, prompt.as_bytes().to_vec());
    }
    blocks.push(json!({
        "type": "text",
        "text": prompt,
    }));
    let envelope = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": blocks,
        }
    });
    let mut bytes = serde_json::to_vec(&envelope).unwrap_or_else(|_| prompt.as_bytes().to_vec());
    bytes.push(b'\n');
    (true, bytes)
}

fn default_claude_slash_commands() -> Vec<SlashCommandDescriptor> {
    vec![SlashCommandDescriptor {
        name: "compact".into(),
        description: Some("压缩当前 Claude Code 会话上下文，释放 Token 空间".into()),
        argument_hint: Some("[可选压缩聚焦说明]".into()),
        kind: "command".into(),
        source: Some("builtin".into()),
    }]
}

fn summarize_command_description(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let base = if first_line.is_empty() { raw.trim() } else { first_line };
    let chars: Vec<char> = base.chars().collect();
    if chars.len() <= 160 {
        base.to_string()
    } else {
        let mut s: String = chars.into_iter().take(157).collect();
        s.push_str("...");
        s
    }
}

pub fn parse_claude_initialize_commands(
    raw_commands: Option<&[Value]>,
) -> Vec<SlashCommandDescriptor> {
    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    if let Some(items) = raw_commands {
        for item in items {
            let Some(raw_name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let name = raw_name.trim().trim_start_matches('/').trim().to_string();
            if name.is_empty() || name.starts_with("__") {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            // `/clear` 与 `/model` 由 ZeroFlow 控制面统一接管，避免绕过工作流会话状态
            if matches!(lower.as_str(), "clear" | "model") {
                continue;
            }

            let raw_desc = item
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if raw_desc.starts_with("(removed)") {
                continue;
            }

            let menu_desc = item
                .get("menuDescription")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let description = menu_desc
                .map(summarize_command_description)
                .or_else(|| (!raw_desc.is_empty()).then(|| summarize_command_description(raw_desc)));

            let argument_hint = item
                .get("argumentHint")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            let is_builtin = item.get("builtin").and_then(|v| v.as_bool()).unwrap_or(false);
            let source = Some(if is_builtin { "builtin" } else { "custom" }.to_string());

            let desc = SlashCommandDescriptor {
                name: name.clone(),
                description,
                argument_hint,
                kind: "command".to_string(),
                source,
            };

            if let Some(&idx) = index_by_key.get(&lower) {
                if out[idx].description.is_none() && desc.description.is_some() {
                    out[idx].description = desc.description;
                }
                if out[idx].argument_hint.is_none() && desc.argument_hint.is_some() {
                    out[idx].argument_hint = desc.argument_hint;
                }
            } else {
                index_by_key.insert(lower, out.len());
                out.push(desc);
            }
        }
    }

    if !index_by_key.contains_key("compact") {
        let mut merged = default_claude_slash_commands();
        merged.extend(out);
        return merged;
    }

    out
}

pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            } else if matches!(chars.peek(), Some(']')) {
                chars.next();
                while let Some(nc) = chars.next() {
                    if nc == '\x07' {
                        break;
                    }
                    if nc == '\x1b' && matches!(chars.peek(), Some('\\')) {
                        chars.next();
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn unescape_basic_xml(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn extract_xml_tag_contents(text: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let after_open = &rest[start + open.len()..];
        let Some(end) = after_open.find(&close) else {
            break;
        };
        let inner = unescape_basic_xml(&after_open[..end]);
        out.push(inner);
        rest = &after_open[end + close.len()..];
    }
    out
}

pub struct ClaudeRuntimePlugin {
    server: AdapterServer<ClaudeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for ClaudeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "claude-code")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, ClaudeRuntimeImpl),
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

    #[tokio::test]
    async fn missing_binary_returns_offline_and_zero_fake_models() {
        let info = probe_claude_runtime(Some("Z:/definitely/missing/claude.exe"), &[]).await;
        // 若传入的 override 路径不存在，resolve_claude_binary 仍会扫描本机其它位置；
        // 因此这里直接验证返回结构与模型列表非假数据
        if !info.online {
            assert!(!info.authenticated);
            assert!(info.models.is_empty());
        } else {
            assert!(info.binary_path.is_some());
        }
    }

    #[test]
    fn builds_stream_json_multimodal_payload_for_images() {
        let dir = std::env::temp_dir().join(format!(
            "zf-claude-img-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("shot.png");
        let raw_png = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A];
        std::fs::write(&img_path, raw_png).unwrap();

        let (is_stream_json, bytes) = build_claude_stdin_payload(
            "看看这张截图",
            &[AttachmentItem {
                name: "shot.png".into(),
                mime: "image/png".into(),
                path: img_path.display().to_string(),
                size_bytes: raw_png.len() as u64,
                is_image: true,
            }],
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(is_stream_json);
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["type"], "user");
        assert_eq!(parsed["message"]["role"], "user");
        let content = parsed["message"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[0]["source"]["data"], encode_base64(&raw_png));
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[1]["text"], "看看这张截图");
    }

    #[test]
    fn keeps_plain_text_stdin_without_images() {
        let (is_stream_json, bytes) = build_claude_stdin_payload("普通文本提示", &[]);
        assert!(!is_stream_json);
        assert_eq!(bytes, "普通文本提示".as_bytes());
    }

    #[test]
    fn parses_claude_initialize_commands_and_filters_control_plane_items() {
        let raw = vec![
            json!({ "name": "clear", "description": "Clear session", "builtin": true }),
            json!({ "name": "model", "description": "Switch model", "builtin": true }),
            json!({ "name": "__remote-workflow", "description": "Internal", "builtin": true }),
            json!({ "name": "agents", "description": "(removed) old", "builtin": true }),
            json!({
                "name": "/compact",
                "description": "Long description\nline 2",
                "menuDescription": "Compact conversation context",
                "argumentHint": "[instructions]",
                "builtin": true
            }),
            json!({
                "name": "context",
                "description": "Show context usage",
                "builtin": true
            }),
            json!({
                "name": "my-project-cmd",
                "description": "Custom project command",
                "builtin": false
            }),
        ];
        let parsed = parse_claude_initialize_commands(Some(&raw));
        let names: Vec<&str> = parsed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["compact", "context", "my-project-cmd"]);
        assert_eq!(
            parsed[0].description.as_deref(),
            Some("Compact conversation context")
        );
        assert_eq!(parsed[0].argument_hint.as_deref(), Some("[instructions]"));
        assert_eq!(parsed[0].source.as_deref(), Some("builtin"));
        assert_eq!(parsed[2].source.as_deref(), Some("custom"));
    }

    #[test]
    fn extracts_local_command_stdout_and_strips_ansi() {
        let raw = "<local-command-stdout>\x1b[32mContext &amp; Usage: 42%\x1b[0m</local-command-stdout>";
        let extracted = extract_xml_tag_contents(raw, "local-command-stdout");
        assert_eq!(extracted.len(), 1);
        assert_eq!(strip_ansi_codes(&extracted[0]), "Context & Usage: 42%");
    }

    #[test]
    fn builds_claude_settings_with_auto_tool_search_and_respects_user_override() {
        let policy = ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec!["Read".into()],
            disallowed_tools: vec!["AskUserQuestion".into()],
            zf_bin_path: "/bin/zf".into(),
        };
        let hooks = vec![HookSpec {
            event: HookEventKind::PreToolUse,
            matcher: None,
            command: "/bin/zf".into(),
            args: vec!["hook".into(), "pre-tool".into()],
            timeout_secs: 5,
        }];
        let default_settings = render_claude_settings_json(&hooks, &policy, &[]);
        assert_eq!(default_settings["env"]["ENABLE_TOOL_SEARCH"], "auto");
        assert_eq!(default_settings["permissions"]["allow"][0], "Read");
        assert!(default_settings["hooks"]["PreToolUse"].is_array());

        let override_true = render_claude_settings_json(
            &hooks,
            &policy,
            &[EnvPair {
                key: "ENABLE_TOOL_SEARCH".into(),
                value: "true".into(),
            }],
        );
        assert_eq!(override_true["env"]["ENABLE_TOOL_SEARCH"], "true");

        let override_false = render_claude_settings_json(
            &[],
            &policy,
            &[EnvPair {
                key: "ENABLE_TOOL_SEARCH".into(),
                value: "false".into(),
            }],
        );
        assert_eq!(override_false["env"]["ENABLE_TOOL_SEARCH"], "false");
    }

    fn base_exec_request(stage_dir: &Path) -> ExecRequest {
        ExecRequest {
            cwd: stage_dir.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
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
        }
    }

    #[test]
    fn claude_launch_uses_single_token_mcp_config_and_plugin_dir_add_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let req = base_exec_request(tmp.path());

        let launch = prepare_claude_launch(&req).unwrap();
        // 关键：--mcp-config=<path> 必须为单 token，防止 variadic 吞掉后续参数
        assert!(
            launch
                .args
                .iter()
                .any(|a| a.starts_with("--mcp-config=") && a.ends_with("claude-mcp.json")),
            "必须使用 --mcp-config=<path> 单 token，实际参数: {:?}",
            launch.args
        );
        assert!(launch.args.iter().any(|a| a == "--strict-mcp-config"));
        // --add-dir 必须指向 plugin_dir 而非 flat root_dir
        let add_dir_pos = launch.args.iter().position(|a| a == "--add-dir").unwrap();
        assert_eq!(launch.args[add_dir_pos + 1], "/tmp/plugin");
        assert!(launch.env.iter().any(|(k, v)| k == "ZF_RUNTIME" && v == "claude"));
        assert!(tmp.path().join("claude-mcp.json").is_file());
        assert!(tmp.path().join("claude-settings.json").is_file());
    }

    #[test]
    fn claude_launch_handles_short_and_long_or_control_system_prompts() {
        // 1. 短且无控制字符的系统提示词直接走 --append-system-prompt，不落盘
        let tmp_short = tempfile::tempdir().unwrap();
        let req_short = base_exec_request(tmp_short.path());
        let launch_short = prepare_claude_launch(&req_short).unwrap();
        let pos = launch_short
            .args
            .iter()
            .position(|a| a == "--append-system-prompt")
            .expect("短提示词应使用 --append-system-prompt");
        assert_eq!(launch_short.args[pos + 1], "你是架构师");
        assert!(!launch_short
            .args
            .iter()
            .any(|a| a == "--append-system-prompt-file"));
        assert!(!tmp_short.path().join("system-prompt.md").exists());

        // 2. 超过 32KB 的系统提示词必须写入 <stage_dir>/system-prompt.md 并传 --append-system-prompt-file
        let tmp_long = tempfile::tempdir().unwrap();
        let mut req_long = base_exec_request(tmp_long.path());
        req_long.system_prompt = "A".repeat(32_769);
        let launch_long = prepare_claude_launch(&req_long).unwrap();
        let file_pos = launch_long
            .args
            .iter()
            .position(|a| a == "--append-system-prompt-file")
            .expect(">32KB 提示词应使用 --append-system-prompt-file");
        let expected_path = tmp_long.path().join("system-prompt.md");
        assert_eq!(launch_long.args[file_pos + 1], expected_path.display().to_string());
        assert_eq!(
            std::fs::read_to_string(&expected_path).unwrap(),
            req_long.system_prompt
        );
        assert!(!launch_long.args.iter().any(|a| a == "--append-system-prompt"));

        // 3. 含换行/控制字符的短提示词也应安全落盘，避免命令行截断或解析歧义
        let tmp_ctrl = tempfile::tempdir().unwrap();
        let mut req_ctrl = base_exec_request(tmp_ctrl.path());
        req_ctrl.system_prompt = "第一行指令\n第二行指令".into();
        let launch_ctrl = prepare_claude_launch(&req_ctrl).unwrap();
        assert!(launch_ctrl
            .args
            .iter()
            .any(|a| a == "--append-system-prompt-file"));
        assert!(tmp_ctrl.path().join("system-prompt.md").is_file());
    }

    #[test]
    fn claude_launch_enforces_zf_runtime_env_and_forwards_tool_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = base_exec_request(tmp.path());
        // 外部残留的错误 ZF_RUNTIME 必须被强制覆写为 claude
        req.env.push(EnvPair {
            key: "ZF_RUNTIME".into(),
            value: "codex".into(),
        });
        req.env.push(EnvPair {
            key: "ENABLE_TOOL_SEARCH".into(),
            value: "true".into(),
        });
        req.tool_policy.disallowed_tools = vec!["AskUserQuestion".into(), "Write".into()];
        req.tool_policy.allowed_tools = vec!["Read".into(), "Bash(zf *)".into()];

        let launch = prepare_claude_launch(&req).unwrap();

        let runtime_vals: Vec<&str> = launch
            .env
            .iter()
            .filter(|(k, _)| k == "ZF_RUNTIME")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(runtime_vals, vec!["claude"]);

        let settings_raw =
            std::fs::read_to_string(tmp.path().join("claude-settings.json")).unwrap();
        let settings_val: Value = serde_json::from_str(&settings_raw).unwrap();
        assert_eq!(settings_val["env"]["ENABLE_TOOL_SEARCH"], "true");

        let allow_pos = launch
            .args
            .iter()
            .position(|a| a == "--allowedTools")
            .unwrap();
        assert_eq!(launch.args[allow_pos + 1], "Read,Bash(zf *)");

        let deny_pos = launch
            .args
            .iter()
            .position(|a| a == "--disallowedTools")
            .unwrap();
        assert_eq!(launch.args[deny_pos + 1], "AskUserQuestion,Write");
    }

    #[test]
    fn claude_capabilities_are_honest() {
        let caps = claude_capabilities(true);
        assert_eq!(caps.transport, TransportMode::NativeStream);
        assert_eq!(caps.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(caps.instructions_each_start);
        assert!(caps.hooks.pre_tool_use);
        assert!(caps.hooks.post_tool_use);
        assert!(caps.hooks.session_start);
        assert!(caps.hooks.pre_compact);
    }

    #[test]
    fn claude_launch_omits_mcp_flags_when_empty_and_cleans_fallback_stage_dir() {
        let cwd = tempfile::tempdir().unwrap();
        let mut req = base_exec_request(cwd.path());
        req.stage_dir = String::new();
        req.mcp_servers.clear();
        req.tool_policy.allowed_tools.clear();
        req.tool_policy.allow_shell = true;

        let launch = prepare_claude_launch(&req).unwrap();
        assert!(!launch.args.iter().any(|a| a.starts_with("--mcp-config")));
        assert!(!launch.args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(launch.mcp_config_path.is_none());

        // 空 allowed_tools 场景应回退推导基础工具及 Shell 工具
        let allow_pos = launch
            .args
            .iter()
            .position(|a| a == "--allowedTools")
            .unwrap();
        assert!(launch.args[allow_pos + 1].contains("Read"));
        assert!(launch.args[allow_pos + 1].contains("Bash"));

        let fallback_dir = launch
            .fallback_stage_dir
            .clone()
            .expect("空 stage_dir 应生成兜底临时目录");
        assert!(fallback_dir.is_dir());
        assert!(fallback_dir.join("claude-settings.json").is_file());

        // 验证 FallbackStageGuard 释放后目录被自动回收
        drop(FallbackStageGuard(Some(fallback_dir.clone())));
        assert!(!fallback_dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn claude_launch_enforces_0600_file_and_0700_fallback_dir_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let cwd = tempfile::tempdir().unwrap();
        let mut req = base_exec_request(cwd.path());
        req.stage_dir = String::new();
        // 触发 system-prompt.md 落盘，以便同时校验全部三个运行期敏感文件与兜底目录权限
        req.system_prompt = "行 1\n行 2".into();

        let launch = prepare_claude_launch(&req).unwrap();
        let fallback_dir = launch
            .fallback_stage_dir
            .clone()
            .expect("空 stage_dir 应生成兜底临时目录");
        let _cleanup = FallbackStageGuard(Some(fallback_dir.clone()));

        let dir_mode = std::fs::metadata(&fallback_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "兜底临时目录权限必须为 0700");

        let mcp_path = launch.mcp_config_path.as_ref().unwrap();
        let prompt_path = launch.system_prompt_path.as_ref().unwrap();
        for path in [mcp_path, &launch.settings_path, prompt_path] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o600,
                "运行期敏感文件 `{}` 权限必须为 0600，实际为 {:o}",
                path.display(),
                mode
            );
        }
    }

    #[test]
    fn claude_launch_default_allowed_tools_respects_disallow_file_write_and_case_insensitive_env() {
        let tmp = tempfile::tempdir().unwrap();
        let mut req = base_exec_request(tmp.path());
        req.tool_policy.allowed_tools.clear();
        req.tool_policy.allow_file_write = false;
        req.tool_policy.allow_shell = false;
        req.env.push(EnvPair {
            key: "zf_runtime".into(),
            value: "cursor".into(),
        });
        req.env.push(EnvPair {
            key: "enable_tool_search".into(),
            value: "false".into(),
        });

        let launch = prepare_claude_launch(&req).unwrap();

        let allow_pos = launch
            .args
            .iter()
            .position(|a| a == "--allowedTools")
            .unwrap();
        let allowed_list: Vec<&str> = launch.args[allow_pos + 1].split(',').collect();
        assert!(allowed_list.contains(&"Read"));
        assert!(allowed_list.contains(&"Bash(zf *)"));
        for write_tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
            assert!(
                !allowed_list.contains(&write_tool),
                "allow_file_write=false 时默认白名单不应包含 {write_tool}，实际: {:?}",
                allowed_list
            );
        }

        // 不区分大小写剔除外部 zf_runtime，并只保留唯一 ZF_RUNTIME=claude
        let runtime_entries: Vec<(&str, &str)> = launch
            .env
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("ZF_RUNTIME"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(runtime_entries, vec![("ZF_RUNTIME", "claude")]);

        // 外部传入小写 enable_tool_search 时不应重复注入 ENABLE_TOOL_SEARCH=auto
        let tool_search_entries: Vec<&str> = launch
            .env
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("ENABLE_TOOL_SEARCH"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(tool_search_entries, vec!["false"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_session_supports_live_send_followup_over_stream_json() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let mock_bin = tmp.path().join("mock-claude-followup");
        let gate_file = tmp.path().join("release-turn-1.gate");
        let captured_followup = tmp.path().join("captured-followup.txt");
        let script = format!(
            r#"#!/bin/sh
turn=0
while IFS= read -r line; do
  turn=$((turn + 1))
  if [ "$turn" -eq 1 ]; then
    printf '{{"type":"system","subtype":"init","session_id":"claude-live-1"}}\n'
    printf '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"first-part"}}}}}}\n'
    i=0
    while [ ! -f "{gate}" ] && [ "$i" -lt 250 ]; do
      sleep 0.02
      i=$((i + 1))
    done
    printf '{{"type":"result","subtype":"success","is_error":false,"result":"first-part"}}\n'
  else
    printf '%s\n' "$line" > "{captured}"
    printf '{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"second-followup"}}}}}}\n'
    printf '{{"type":"result","subtype":"success","is_error":false,"result":"second-followup"}}\n'
  fi
done
"#,
            gate = gate_file.display(),
            captured = captured_followup.display(),
        );
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut req = base_exec_request(tmp.path());
        req.prompt = "开始执行".into();

        let session = Arc::new(ClaudeSession {
            req,
            binary: mock_bin.display().to_string(),
            child: Arc::new(Mutex::new(None)),
            turn_state: Arc::new(Mutex::new(ClaudeTurnState {
                stdin: None,
                pending_turns: 0,
                outstanding_prompts: HashSet::new(),
                use_result_uuid_accounting: None,
                closed: false,
            })),
        });

        let (tx, mut rx) = zpf_sdk::contract::in_process::<AgentEvent>("events");
        let events_session = Arc::clone(&session);
        let events_task = tokio::spawn(async move { events_session.events(tx).await });

        let mut saw_first = false;
        while let Some(ev) = rx.recv().await {
            if matches!(ev.unwrap(), AgentEvent::TextDelta(ref t) if t == "first-part") {
                saw_first = true;
                break;
            }
        }
        assert!(saw_first, "应先收到首轮流式文本");

        // 首轮尚未结束时在线追加第二条消息，必须成功写入且延后 Completed 至第二轮结束
        let followup_res = session
            .send_followup("追加补充要求".into(), vec![])
            .await
            .unwrap();
        assert!(
            matches!(followup_res, WitResult::Ok(())),
            "Claude stream-json 会话运行中应接受 send_followup，实际: {followup_res:?}"
        );

        // 放行首轮 result，验证进程继续处理已写入 stdin 的第二轮消息
        std::fs::write(&gate_file, "go").unwrap();

        let mut rest = Vec::new();
        while let Some(ev) = rx.recv().await {
            rest.push(ev.unwrap());
        }
        events_task.await.unwrap().unwrap();
        assert!(
            rest.iter()
                .any(|e| matches!(e, AgentEvent::TextDelta(t) if t == "second-followup")),
            "追加消息的回复必须被流式收到，实际: {rest:?}"
        );
        assert!(
            rest.iter().any(|e| matches!(e, AgentEvent::Completed(_))),
            "两轮均完成后应正常发射 Completed"
        );
        let written = std::fs::read_to_string(&captured_followup).unwrap_or_default();
        assert!(
            written.contains("追加补充要求"),
            "子进程 stdin 应收到 stream-json 格式的追加消息，实际: {written:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_steering_merges_into_single_result_without_hanging() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let mock_bin = tmp.path().join("mock-claude-steer-merge");
        let captured_followup = tmp.path().join("captured-steer.txt");
        // 模拟新版 Claude Code 的回合内 steering 合并：
        // 读取首条 prompt 后流式输出，随后阻塞等待运行中追加的第二条消息，
        // 最终仅输出单个 result，并在 user_message_uuids 中同时回显两条消息的 uuid。
        let script = r#"#!/bin/sh
IFS= read -r first
uuid1=$(printf '%s' "$first" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
printf '{"type":"system","subtype":"init","session_id":"claude-steer-1"}\n'
printf '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"first-part"}}}\n'
IFS= read -r second
printf '%s\n' "$second" > "__CAPTURED__"
uuid2=$(printf '%s' "$second" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
printf '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"merged-steer"}}}\n'
printf '{"type":"result","subtype":"success","is_error":false,"result":"merged-done","user_message_uuid":"%s","user_message_uuids":["%s","%s"]}\n' "$uuid1" "$uuid1" "$uuid2"
"#
            .replace("__CAPTURED__", &captured_followup.display().to_string());
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut req = base_exec_request(tmp.path());
        req.prompt = "开始执行".into();

        let session = Arc::new(ClaudeSession {
            req,
            binary: mock_bin.display().to_string(),
            child: Arc::new(Mutex::new(None)),
            turn_state: Arc::new(Mutex::new(ClaudeTurnState {
                stdin: None,
                pending_turns: 0,
                outstanding_prompts: HashSet::new(),
                use_result_uuid_accounting: None,
                closed: false,
            })),
        });

        let (tx, mut rx) = zpf_sdk::contract::in_process::<AgentEvent>("events");
        let events_session = Arc::clone(&session);
        let events_task = tokio::spawn(async move { events_session.events(tx).await });

        let saw_first = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(ev) = rx.recv().await {
                if matches!(ev.unwrap(), AgentEvent::TextDelta(ref t) if t == "first-part") {
                    return true;
                }
            }
            false
        })
        .await
        .expect("等待首轮流式文本超时");
        assert!(saw_first, "应先收到首轮流式文本");

        let followup_res = session
            .send_followup("追加补充要求".into(), vec![])
            .await
            .unwrap();
        assert!(
            matches!(followup_res, WitResult::Ok(())),
            "Claude stream-json 会话运行中应接受 send_followup，实际: {followup_res:?}"
        );

        // 合并场景只产生一个 result：必须依据 user_message_uuids 判定两条消息均已消费，
        // 立即发出 Completed 并结束事件流，绝不能因 pending_turns=2 而永久挂起。
        let rest = tokio::time::timeout(Duration::from_secs(10), async {
            let mut events = Vec::new();
            while let Some(ev) = rx.recv().await {
                events.push(ev.unwrap());
            }
            events
        })
        .await
        .expect("steering 合并为单个 result 后应正常结束事件流，不能挂死");
        tokio::time::timeout(Duration::from_secs(10), events_task)
            .await
            .expect("events 任务应在合并 result 后退出")
            .unwrap()
            .unwrap();

        assert!(
            rest.iter()
                .any(|e| matches!(e, AgentEvent::TextDelta(t) if t == "merged-steer")),
            "steering 追加消息的回复必须被流式收到，实际: {rest:?}"
        );
        assert!(
            rest.iter().any(|e| matches!(e, AgentEvent::Completed(_))),
            "合并结果后应正常发射 Completed"
        );
        assert!(
            !rest.iter().any(|e| matches!(e, AgentEvent::Failed(_))),
            "正常合并场景不应出现 Failed 事件，实际: {rest:?}"
        );

        let written = std::fs::read_to_string(&captured_followup).unwrap_or_default();
        let captured: Value = serde_json::from_str(written.trim())
            .unwrap_or_else(|e| panic!("追加消息应为合法 stream-json 用户行，实际: {written:?} ({e})"));
        assert_eq!(captured["type"], "user");
        assert_eq!(
            captured["priority"], "next",
            "运行中追加消息必须携带 priority=next 以在工具边界注入当前回合"
        );
        assert!(
            captured["uuid"].as_str().is_some_and(|u| !u.is_empty()),
            "追加消息必须携带客户端 uuid 以便 result.user_message_uuids 精确记账"
        );
        assert!(
            captured
                .pointer("/message/content/0/text")
                .and_then(|v| v.as_str())
                .is_some_and(|t| t.contains("追加补充要求")),
            "追加消息内容应完整写入 stream-json 载荷，实际: {captured:?}"
        );
    }

    #[test]
    fn extract_tool_result_text_decodes_text_blocks_and_fallbacks() {
        let blocks = json!([
            { "type": "text", "text": "a\nb" },
            { "type": "text", "text": "c" }
        ]);
        assert_eq!(extract_tool_result_text(Some(&blocks)), "a\nb\nc");

        let mixed = json!([
            { "type": "text", "text": "header" },
            { "type": "image", "source": { "type": "base64" } }
        ]);
        assert_eq!(extract_tool_result_text(Some(&mixed)), "header\n[image]");

        let obj = json!({ "text": "single" });
        assert_eq!(extract_tool_result_text(Some(&obj)), "single");
        assert_eq!(extract_tool_result_text(Some(&json!("raw"))), "raw");
        assert_eq!(extract_tool_result_text(None), "");
    }

    #[test]
    fn skill_tool_user_meta_content_is_not_emitted_as_agent_text() {
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let mut collected = Vec::new();

        let events = [
            json!({
                "type": "assistant",
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_skill_1",
                        "name": "Skill",
                        "input": { "skill": "brainstorming" }
                    }]
                }
            }),
            json!({
                "type": "user",
                "message": {
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "toolu_skill_1",
                        "is_error": false,
                        "content": "Launching skill: brainstorming"
                    }]
                }
            }),
            json!({
                "type": "user",
                "isMeta": true,
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": "Base directory for this skill: C:\\Users\\demo\\.claude\\skills\\brainstorming\\SKILL.md\n\n# Skill Body"
                    }]
                }
            }),
            json!({
                "type": "assistant",
                "message": {
                    "content": [{
                        "type": "text",
                        "text": "我已加载技能，准备开始讨论。"
                    }]
                }
            }),
        ];

        for v in &events {
            let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let (evs, _) = parse_claude_message_events(
                ev_type,
                v,
                &mut streamed_text,
                &mut streamed_thinking,
            );
            collected.extend(evs);
        }

        assert!(collected.iter().any(|e| matches!(
            e,
            AgentEvent::ToolStarted((id, spec)) if id == "toolu_skill_1" && spec.starts_with("Skill:")
        )));
        assert!(collected.iter().any(|e| matches!(
            e,
            AgentEvent::ToolFinished((id, false, out)) if id == "toolu_skill_1" && out == "Launching skill: brainstorming"
        )));
        let texts: Vec<&str> = collected
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["我已加载技能，准备开始讨论。"]);
        assert!(!texts.iter().any(|t| t.contains("Base directory for this skill")));
        assert!(!texts.iter().any(|t| t.contains("# Skill Body")));
    }

    #[test]
    fn skill_meta_containing_local_command_xml_does_not_leak_as_agent_text() {
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        // 真实 Claude Code 在 Skill 工具调用后注入的 isMeta + sourceToolUseID 消息，
        // 若技能正文恰好包含 <local-command-stdout> / <local-command-stderr> 示例，绝不可误发射为 AI 消息。
        let v = json!({
            "type": "user",
            "isMeta": true,
            "sourceToolUseID": "call_skill_doc_1",
            "message": {
                "role": "user",
                "content": [{
                    "type": "text",
                    "text": "Base directory for this skill: /tmp/stage/.claude/skills/zf-core\n\n示例：<local-command-stdout>不应泄露</local-command-stdout><local-command-stderr>不应告警</local-command-stderr>"
                }]
            }
        });
        let (evs, saw_local) =
            parse_claude_message_events("user", &v, &mut streamed_text, &mut streamed_thinking);
        assert!(!saw_local);
        assert!(evs.is_empty(), "isMeta Skill 注入不应发射任何事件，实际: {evs:?}");
    }

    #[test]
    fn user_event_with_tool_result_and_local_command_xml_preserves_tool_finished() {
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let v = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "call-xml-1",
                        "is_error": false,
                        "content": "Launching skill: zf-core"
                    },
                    {
                        "type": "text",
                        "text": "<local-command-stdout>不应拦截 tool_result</local-command-stdout>"
                    }
                ]
            }
        });
        let (evs, saw_local) =
            parse_claude_message_events("user", &v, &mut streamed_text, &mut streamed_thinking);
        assert!(!saw_local);
        assert_eq!(evs.len(), 1, "含 tool_result 的 user 事件仅应发射 ToolFinished，实际: {evs:?}");
        assert!(matches!(
            &evs[0],
            AgentEvent::ToolFinished((id, false, out)) if id == "call-xml-1" && out == "Launching skill: zf-core"
        ));
    }

    #[test]
    fn user_event_with_mixed_tool_result_and_text_only_emits_tool_finished() {
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let v = json!({
            "type": "user",
            "message": {
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "call-1",
                        "is_error": false,
                        "content": "ok"
                    },
                    { "type": "text", "text": "不应泄露的注入文本" },
                    { "type": "thinking", "thinking": "不应泄露的思考" },
                    { "type": "tool_use", "id": "bad", "name": "Bash", "input": {} }
                ]
            }
        });
        let (evs, saw_local) =
            parse_claude_message_events("user", &v, &mut streamed_text, &mut streamed_thinking);
        assert!(!saw_local);
        assert_eq!(evs.len(), 1);
        assert!(matches!(
            &evs[0],
            AgentEvent::ToolFinished((id, false, out)) if id == "call-1" && out == "ok"
        ));
    }

    #[test]
    fn user_local_command_stdout_and_stderr_still_work() {
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let v = json!({
            "type": "user",
            "message": {
                "content": "<local-command-stdout>\x1b[32mContext: 12%\x1b[0m</local-command-stdout><local-command-stderr>warn line</local-command-stderr>"
            }
        });
        let (evs, saw_local) =
            parse_claude_message_events("user", &v, &mut streamed_text, &mut streamed_thinking);
        assert!(saw_local);
        assert!(evs.iter().any(|e| matches!(e, AgentEvent::TextDelta(t) if t == "Context: 12%\n")));
        assert!(evs.iter().any(|e| matches!(e, AgentEvent::Warning(w) if w == "warn line")));
    }

    #[test]
    fn assistant_fallback_text_and_thinking_without_stream_events() {
        // 无 stream_event 时兜底发射 thinking 与 text
        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let v = json!({
            "type": "assistant",
            "message": {
                "content": [
                    { "type": "thinking", "thinking": "先分析" },
                    { "type": "text", "text": "最终回复" },
                    { "type": "tool_result", "tool_use_id": "ignored", "content": "x" }
                ]
            }
        });
        let (evs, _) = parse_claude_message_events(
            "assistant",
            &v,
            &mut streamed_text,
            &mut streamed_thinking,
        );
        assert_eq!(evs.len(), 2);
        assert!(matches!(&evs[0], AgentEvent::ThinkingDelta(t) if t == "先分析"));
        assert!(matches!(&evs[1], AgentEvent::TextDelta(t) if t == "最终回复"));
        assert!(!streamed_text);
        assert!(!streamed_thinking);

        // 已经通过 stream_event 流式发射过时不再重复发射，但必须重置标志
        let mut already_text = true;
        let mut already_thinking = true;
        let (deduped, _) = parse_claude_message_events(
            "assistant",
            &v,
            &mut already_text,
            &mut already_thinking,
        );
        assert!(deduped.is_empty());
        assert!(!already_text);
        assert!(!already_thinking);
    }
}

/// 解析 Claude `user` 与 `assistant` stream-json 事件，防止 `user`（如 Skill 加载注入的 `isMeta: true` 文本）
/// 被误发射为 Agent 文本/思考/工具调用事件；`user` 仅保留本地斜杠命令 XML 输出与 `tool_result`。
fn parse_claude_message_events(
    ev_type: &str,
    v: &Value,
    streamed_text_in_turn: &mut bool,
    streamed_thinking_in_turn: &mut bool,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_local_output = false;

    if ev_type == "user" {
        let content_val = v.pointer("/message/content");
        let is_meta_injection = v.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
            || v.get("sourceToolUseID")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());

        // 优先提取 `tool_result`：含 tool_result 或属 isMeta/sourceToolUseID 注入（如 Skill 正文）的
        // `user` 事件绝不可扫描 `<local-command-stdout>`，既防止 Skill 正文含示例标签时误显为 AI 消息，
        // 也避免丢弃同消息中的 ToolFinished 事件。
        let mut has_tool_result = false;
        if let Some(arr) = content_val.and_then(Value::as_array) {
            for block in arr {
                if block.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                    has_tool_result = true;
                    let cid = block
                        .get("tool_use_id")
                        .and_then(|s| s.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let is_err = block
                        .get("is_error")
                        .and_then(|b| b.as_bool())
                        .unwrap_or(false);
                    let output_txt = extract_tool_result_text(block.get("content"));
                    events.push(AgentEvent::ToolFinished((cid, is_err, output_txt)));
                }
            }
        }
        if is_meta_injection || has_tool_result {
            return (events, false);
        }

        let mut user_texts: Vec<String> = Vec::new();
        match content_val {
            Some(Value::String(s)) => user_texts.push(s.clone()),
            Some(Value::Array(arr)) => {
                for block in arr {
                    if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                        if let Some(t) = block.get("text").and_then(|s| s.as_str()) {
                            user_texts.push(t.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
        for txt in user_texts {
            for stdout_chunk in extract_xml_tag_contents(&txt, "local-command-stdout") {
                let cleaned = strip_ansi_codes(&stdout_chunk).trim().to_string();
                if !cleaned.is_empty() {
                    saw_local_output = true;
                    events.push(AgentEvent::TextDelta(format!("{cleaned}\n")));
                }
            }
            for stderr_chunk in extract_xml_tag_contents(&txt, "local-command-stderr") {
                let cleaned = strip_ansi_codes(&stderr_chunk).trim().to_string();
                if !cleaned.is_empty() {
                    events.push(AgentEvent::Warning(cleaned));
                }
            }
        }
        return (events, saw_local_output);
    }

    if ev_type == "assistant" {
        if let Some(arr) = v.pointer("/message/content").and_then(|c| c.as_array()) {
            for block in arr {
                match block.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if !*streamed_text_in_turn {
                            if let Some(txt) = block.get("text").and_then(|t| t.as_str()) {
                                events.push(AgentEvent::TextDelta(txt.to_string()));
                            }
                        }
                    }
                    Some("thinking") => {
                        if !*streamed_thinking_in_turn {
                            if let Some(th) = block.get("thinking").and_then(|t| t.as_str()) {
                                events.push(AgentEvent::ThinkingDelta(th.to_string()));
                            }
                        }
                    }
                    Some("tool_use") => {
                        let cid = block
                            .get("id")
                            .and_then(|s| s.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        let name = block
                            .get("name")
                            .and_then(|s| s.as_str())
                            .unwrap_or("unknown");
                        let input = block
                            .get("input")
                            .map(|i| i.to_string())
                            .unwrap_or_else(|| "{}".into());
                        events.push(AgentEvent::ToolStarted((cid, format!("{name}:{input}"))));
                    }
                    _ => {}
                }
            }
        }
        *streamed_text_in_turn = false;
        *streamed_thinking_in_turn = false;
    }

    (events, saw_local_output)
}

/// 将 Claude tool_result 的 content 字段（字符串或内容块数组）解码为可读纯文本
fn extract_tool_result_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                if let Some(s) = item.as_str() {
                    return Some(s.to_string());
                }
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => item.get("text").and_then(Value::as_str).map(ToString::to_string),
                    Some("image") => Some("[image]".to_string()),
                    _ => (!item.is_null()).then(|| item.to_string()),
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(obj)) => obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| Value::Object(obj.clone()).to_string()),
        Some(other) => other.to_string(),
    }
}
