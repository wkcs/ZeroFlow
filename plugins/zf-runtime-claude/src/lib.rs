//! Claude Code CLI Runtime v3 适配器（`zeroflow:runtime@3.2.0`）。
//! 支持长驻 `stream-json` 多轮热会话、原生 5 档权限模式动态探测与阶梯热切、
//! 双向 `control_request`/`control_response` 实时审批（含 `ExitPlanMode` 与 `AskUserQuestion`）、
//! 以及基于 `parent_tool_use_id` 的嵌套 Subagent 与乱序帧原地合并。

pub mod permissions;
pub mod session_v3;
pub mod subagent;

#[cfg(test)]
mod tests_v3;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, AuthState, AuthStatus, EnvPair, HookCapabilities, HookSpec,
    InteractionMode, ModelDescriptor, OptionChoice, OptionDescriptor, OptionKind, OptionRole,
    RewindSupport, RuntimeCapability, RuntimeInfo, SessionOpenSpec, SideQuestionMode,
    SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TextChunkEvent, ToolFinishedEvent,
    ToolPolicySpec, ToolStartedEvent, TransportMode,
};
use zf_runtime_kit::acp_modes::extract_context_window;
use zf_runtime_kit::command_scan::{
    classify_slash_command_kind, scan_markdown_commands, CommandScanRoot,
};
use zf_runtime_kit::materialize::{
    pascal_hook_event_name, render_standard_mcp_servers_json, shell_join_command,
};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version_raw,
    run_isolated_probe_command, SemVer,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

use crate::permissions::{
    current_process_is_root_uid, has_is_sandbox_enabled, read_claude_settings_value,
    resolve_claude_permission_modes, CLAUDE_MODE_BYPASS, CLAUDE_MODE_DEFAULT, CLAUDE_MODE_PLAN,
};
use crate::session_v3::{prepare_passive_probe_stage, ClaudeWarmSession};

/// Claude Code 命令行内联 `--append-system-prompt` 字节上限；超过该上限或包含控制字符时改写文件。
const CLAUDE_INLINE_SYSTEM_PROMPT_MAX_BYTES: usize = 32_768;

/// 当调用方未提供 `stage_dir` 时创建的兜底临时目录守卫，子进程彻底退出后自动回收。
pub(crate) struct FallbackStageGuard(pub(crate) Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Claude Code 长驻热会话的可测启动装配结果（运行期配置全部落盘于 `stage_dir`，绝不触碰 `~/.claude`）。
#[derive(Debug, Clone)]
pub struct PreparedClaudeLaunch {
    /// 传递给 `claude` CLI 的完整参数列表（不含 `--permission-prompts none`）
    pub args: Vec<String>,
    /// 注入到子进程的环境变量列表（强制包含 `ZF_RUNTIME=claude`）
    pub env: Vec<(String, String)>,
    /// 最终传入 `--permission-mode` 的原生权限模式 ID
    pub effective_permission_mode: String,
    /// 若 `mcp_servers` 非空，写入的 `<stage_dir>/claude-mcp.json` 路径
    pub mcp_config_path: Option<PathBuf>,
    /// 写入的 `<stage_dir>/claude-settings.json` 路径
    pub settings_path: PathBuf,
    /// 当系统提示词超长或包含控制字符时写入的 `<stage_dir>/system-prompt.md` 路径
    pub system_prompt_path: Option<PathBuf>,
    /// 仅当 `spec.stage_dir` 为空字符串时生成的兜底临时目录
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
        .find(|kv| kv.key.eq_ignore_ascii_case("ENABLE_TOOL_SEARCH"))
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
pub(crate) fn rewrite_claude_skill_slash(prompt: &str) -> std::borrow::Cow<'_, str> {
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
fn ensure_claude_skill_plugin_dir(
    stage_dir: &Path,
    flat_root: &Path,
    idx: usize,
) -> Option<PathBuf> {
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

/// 生成诚实的 Claude Code v3 运行时能力声明。
pub fn claude_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::NativeStream,
        supports_resume: true,
        supports_fork: true,
        supports_followup: true,
        steering: SteeringMode::InjectLive,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        supports_compact_instructions: true,
        supports_context_usage: true,
        supports_orthogonal_plan: false,
        supports_native_subagents: true,
        supports_stop_subagent: true,
        supports_live_option_update: true,
        supports_live_permission_callback: true,
        supports_user_input_callback: true,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
        rewind: RewindSupport::HistoryAndFiles,
        supports_staged_rewind: false,
        side_question: SideQuestionMode::Native,
        supports_turn_diff: false,
        supports_auto_compaction_toggle: false,
        supports_native_followup_queue: false,
        supports_queue_mode: false,
    }
}

/// 将运行期敏感配置安全写入目标文件（Unix 下强制 `0o600`，消除进程 umask 影响）。
pub(crate) fn write_stage_file_0600(path: &Path, content: &[u8]) -> std::result::Result<(), String> {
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

/// 纯可测的 Claude Code v3 启动装配函数（按当前进程 UID 自动检测 root 沙箱约束）。
pub fn prepare_claude_launch(
    spec: &SessionOpenSpec,
) -> std::result::Result<PreparedClaudeLaunch, String> {
    prepare_claude_launch_with_uid(spec, current_process_is_root_uid())
}

/// 带显式 `is_root_uid` 注入的启动装配入口，便于单测确定性验证 uid=0 无 `IS_SANDBOX=1` 过滤逻辑。
pub fn prepare_claude_launch_with_uid(
    spec: &SessionOpenSpec,
    is_root_uid: bool,
) -> std::result::Result<PreparedClaudeLaunch, String> {
    let raw_stage = spec.stage_dir.trim();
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
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("设置兜底临时目录 `{}` 权限 0700 失败: {e}", dir.display()))?;
        }
        (dir, guard)
    };

    let root_blocks_bypass = is_root_uid && !has_is_sandbox_enabled(&spec.env);
    let requested_mode = spec
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_permission_mode = match requested_mode {
        Some(CLAUDE_MODE_BYPASS) if root_blocks_bypass => CLAUDE_MODE_DEFAULT.to_string(),
        Some(m) => m.to_string(),
        None if spec.interaction_mode == InteractionMode::Plan => CLAUDE_MODE_PLAN.to_string(),
        None => CLAUDE_MODE_DEFAULT.to_string(),
    };

    // 长驻双向流式会话参数：彻底移除 `--permission-prompts none`，启用 `--permission-prompt-tool stdio`
    // 与 `--replay-user-messages`（配合 `enableFileCheckpointing` 捕获每轮用户消息真实 UUID 检查点）
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--include-partial-messages".into(),
        "--replay-user-messages".into(),
        "--permission-prompt-tool".into(),
        "stdio".into(),
        "--permission-mode".into(),
        effective_permission_mode.clone(),
    ];
    if effective_permission_mode == CLAUDE_MODE_BYPASS {
        args.push("--allow-dangerously-skip-permissions".into());
    }

    if !spec.model.trim().is_empty() && spec.model != "default" {
        args.push("--model".into());
        args.push(spec.model.trim().to_string());
    }
    if let Some(effort) = spec
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--effort".into());
        args.push(effort.to_string());
    }

    // 系统提示词超 32KB 或含控制字符时落盘至 <stage_dir>/system-prompt.md
    let mut system_prompt_path = None;
    if !spec.system_prompt.trim().is_empty() {
        let needs_file = spec.system_prompt.len() > CLAUDE_INLINE_SYSTEM_PROMPT_MAX_BYTES
            || spec.system_prompt.chars().any(char::is_control);
        if needs_file {
            let prompt_path = stage_dir.join("system-prompt.md");
            write_stage_file_0600(&prompt_path, spec.system_prompt.as_bytes())
                .map_err(|e| format!("写入 Claude 系统提示词文件失败: {e}"))?;
            args.push("--append-system-prompt-file".into());
            args.push(prompt_path.display().to_string());
            system_prompt_path = Some(prompt_path);
        } else {
            args.push("--append-system-prompt".into());
            args.push(spec.system_prompt.clone());
        }
    }

    // MCP 配置以单 token `--mcp-config=<path>` 配合 `--strict-mcp-config` 传入
    let mut mcp_config_path = None;
    if !spec.mcp_servers.is_empty() {
        let mcp_json = render_standard_mcp_servers_json(&spec.mcp_servers);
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
    let settings_json = render_claude_settings_json(&spec.hooks, &spec.tool_policy, &spec.env);
    let settings_path = stage_dir.join("claude-settings.json");
    let serialized_settings = serde_json::to_string_pretty(&settings_json)
        .map_err(|e| format!("序列化 Claude settings 配置失败: {e}"))?;
    write_stage_file_0600(&settings_path, serialized_settings.as_bytes())
        .map_err(|e| format!("写入 Claude settings 配置文件失败: {e}"))?;
    args.push("--settings".into());
    args.push(settings_path.display().to_string());

    // 挂载 Skill 根目录
    let mut added_dirs: Vec<String> = Vec::new();
    for (idx, sr) in spec.skill_roots.iter().enumerate() {
        let plugin_candidate = sr.plugin_dir.trim();
        let root_candidate = sr.root_dir.trim();
        let resolved_dir: String = if !plugin_candidate.is_empty()
            && Path::new(plugin_candidate)
                .join(".claude")
                .join("skills")
                .is_dir()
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

    if let Some(rsid) = spec
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".into());
        args.push(rsid.to_string());
    }

    // 透传 tool_policy 显式声明的全部禁用工具（不再硬编码屏蔽 AskUserQuestion，由工作流策略按需传入）
    let mut disallowed: Vec<String> = Vec::new();
    for t in &spec.tool_policy.disallowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !disallowed.iter().any(|d| d == trimmed) {
            disallowed.push(trimmed.to_string());
        }
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.push(disallowed.join(","));
    }

    // 若上游显式给出 allowed_tools（如工作流节点精细策略）则直接透传；
    // 否则仅预放行受管 MCP、只读查询与受限 zf 命令，绝不在默认模式下预放行 Bash/Edit/Write 绕过实时审批。
    let mut allowed_tools: Vec<String> = Vec::new();
    for t in &spec.tool_policy.allowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !allowed_tools.iter().any(|a| a == trimmed) {
            allowed_tools.push(trimmed.to_string());
        }
    }
    if allowed_tools.is_empty() {
        let mut mcp_keys = Vec::new();
        for srv in &spec.mcp_servers {
            let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
            if !mcp_keys.iter().any(|x| x == &key) {
                mcp_keys.push(key);
            }
        }
        for k in mcp_keys {
            allowed_tools.push(format!("mcp__{k}"));
            allowed_tools.push(format!("mcp__{k}__*"));
        }
        let allow_shell = spec.tool_policy.allow_shell
            && spec
                .env
                .iter()
                .find(|kv| kv.key.eq_ignore_ascii_case("ZF_ALLOW_SHELL"))
                .map(|kv| kv.value.trim() != "0")
                .unwrap_or(true);
        let zf_bin_env = (!spec.tool_policy.zf_bin_path.trim().is_empty())
            .then(|| spec.tool_policy.zf_bin_path.trim().to_string())
            .or_else(|| {
                spec.env
                    .iter()
                    .find(|kv| kv.key.eq_ignore_ascii_case("ZF_BIN"))
                    .map(|kv| kv.value.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        for tool in ["Read", "Glob", "Grep", "LS", "TodoWrite", "ToolSearch"] {
            if !disallowed.iter().any(|d| d.eq_ignore_ascii_case(tool)) {
                allowed_tools.push(tool.to_string());
            }
        }
        if !allow_shell {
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

    // 过滤 extra_args 中可能破坏双向审批或绕过 root 沙箱守卫的危险标志
    let mut skip_next = false;
    for arg in &spec.extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "--permission-prompts" || trimmed == "--permission-prompt-tool" {
            skip_next = true;
            continue;
        }
        if trimmed.starts_with("--permission-prompts=")
            || trimmed.starts_with("--permission-prompt-tool=")
        {
            continue;
        }
        if root_blocks_bypass
            && (trimmed == "--dangerously-skip-permissions"
                || trimmed == "--allow-dangerously-skip-permissions")
        {
            continue;
        }
        args.push(trimmed.to_string());
    }

    // 构造子进程环境变量：强制覆写 ZF_RUNTIME=claude 与 ZF_HOOK_FORMAT=nested
    let mut env: Vec<(String, String)> = spec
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
        env.push(("CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT".into(), "0".into()));
    }
    if !env
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING"))
    {
        env.push(("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING".into(), "1".into()));
    }
    let zf_bin = spec.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty()
        && !env
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ZF_BIN") && !v.trim().is_empty())
    {
        env.push(("ZF_BIN".into(), zf_bin.to_string()));
    }
    env.push(("ZF_RUNTIME".into(), "claude".into()));
    env.push(("ZF_HOOK_FORMAT".into(), "nested".into()));

    Ok(PreparedClaudeLaunch {
        args,
        env,
        effective_permission_mode,
        mcp_config_path,
        settings_path,
        system_prompt_path,
        fallback_stage_dir: fallback_guard.0.take(),
    })
}

pub struct ClaudeRuntimeImpl;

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
        let primary = probe_control_init(&bin, cwd.as_deref(), &env, Duration::from_secs(6))
            .await
            .map(|c| c.slash_commands)
            .filter(|cmds| !cmds.is_empty())
            .unwrap_or_else(default_claude_slash_commands);
        let mut roots = Vec::new();
        if let Some(dir) = cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        {
            roots.push(CommandScanRoot::project(
                dir.join(".claude").join("commands"),
                "project",
            ));
        }
        if let Some(claude_home) = resolve_user_claude_dir(&env) {
            roots.push(CommandScanRoot::user(claude_home.join("commands"), "user"));
        }
        let local = scan_markdown_commands(&roots);
        Ok(merge_slash_commands(primary, local))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_claude_binary_with_env(spec.binary_path.as_deref(), &spec.env)
        else {
            return Ok(WitResult::Err(
                "未在本机找到 `claude` CLI（已扫描 PATH 及标准/IDE扩展安装路径）".into(),
            ));
        };
        match ClaudeWarmSession::open(spec, binary).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }
}

async fn probe_claude_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let is_root = current_process_is_root_uid();
    let settings_val = read_claude_settings_value(env);
    let bin = resolve_claude_binary_with_env(override_bin, env);
    let Some(bin_path) = bin else {
        let (permission_modes, default_permission_mode) =
            resolve_claude_permission_modes(None, settings_val.as_ref(), env, is_root);
        return RuntimeInfo {
            id: "claude-code".into(),
            display_name: "Claude Code CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            auth: AuthStatus {
                state: AuthState::Unauthenticated,
                account_label: None,
                auth_method: None,
                login_hint: Some("claude login".into()),
            },
            status_message: Some(
                "未检测到 claude CLI，请安装 Claude Code 或在配置中指定可执行路径".into(),
            ),
            capabilities: claude_capabilities(true),
            permission_modes,
            default_permission_mode,
            models: Vec::new(),
            slash_commands: Vec::new(),
        };
    };

    let env_pairs: Vec<(String, String)> = env
        .iter()
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();
    // 三个只读探测并行执行，共享单一 6s 预算，避免串行叠加超过 WIT probe `@timeout(10s)`。
    let probe_budget = Duration::from_secs(6);
    let (cli_version_raw, auth_info, ctrl_probe) = tokio::join!(
        read_cli_version_raw(Path::new(&bin_path), &["--version"], &env_pairs, probe_budget),
        read_auth_status(&bin_path, env, probe_budget),
        probe_control_init(&bin_path, None, env, probe_budget),
    );
    let cli_version = cli_version_raw
        .and_then(|raw| SemVer::parse(&raw).map(|v| format!("{}.{}.{}", v.major, v.minor, v.patch)));

    let (permission_modes, default_permission_mode) = resolve_claude_permission_modes(
        ctrl_probe.as_ref().map(|c| &c.raw_response),
        settings_val.as_ref(),
        env,
        is_root,
    );

    let version_str = ctrl_probe
        .as_ref()
        .and_then(|c| c.version.clone())
        .or(cli_version);

    let has_env_token = has_non_empty_env_key(env, "ANTHROPIC_API_KEY")
        || has_non_empty_env_key(env, "ANTHROPIC_AUTH_TOKEN");

    let auth = resolve_claude_auth_status(
        auth_info.as_ref(),
        ctrl_probe
            .as_ref()
            .and_then(|c| c.account_label.as_deref()),
        has_env_token,
    );

    let mut models = ctrl_probe
        .as_ref()
        .map(|c| c.models.clone())
        .unwrap_or_default();

    let mut note = String::new();
    if models.is_empty() {
        let fallback = read_models_from_settings(env);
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
    } else if auth.state == AuthState::Unauthenticated {
        Some(format!(
            "已检测到 Claude CLI ({bin_path})，但尚未登录，请运行 `claude login`"
        ))
    } else if auth.state == AuthState::Unknown {
        Some(format!(
            "已检测到 Claude CLI ({bin_path})，暂时无法确认登录状态"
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
        auth,
        status_message,
        capabilities: claude_capabilities(supports_reasoning),
        permission_modes,
        default_permission_mode,
        models,
        slash_commands,
    }
}

/// 大小写无关读取环境变量是否非空（优先尊重显式传入的空串覆写，未传时回退宿主环境）。
fn has_non_empty_env_key(env: &[EnvPair], key: &str) -> bool {
    match env.iter().rev().find(|kv| kv.key.eq_ignore_ascii_case(key)) {
        Some(kv) => !kv.value.trim().is_empty(),
        None => std::env::var(key)
            .ok()
            .is_some_and(|v| !v.trim().is_empty()),
    }
}

struct AuthProbe {
    logged_in: Option<bool>,
    label: Option<String>,
    method: Option<String>,
}

/// 诚实归约 Claude 认证状态：仅显式 `loggedIn: false`（且无 API Key/会话账号）报未认证；
/// 探测失败/超时/输出异常且无确定凭据时报告 `AuthState::Unknown`。
fn resolve_claude_auth_status(
    auth_probe: Option<&AuthProbe>,
    ctrl_account_label: Option<&str>,
    has_env_token: bool,
) -> AuthStatus {
    let probe_logged_in = auth_probe.and_then(|a| a.logged_in);
    let probe_label = auth_probe.and_then(|a| a.label.clone());
    let probe_method = auth_probe.and_then(|a| a.method.clone());

    if probe_logged_in == Some(true) || ctrl_account_label.is_some() || has_env_token {
        return AuthStatus {
            state: AuthState::Authenticated,
            account_label: probe_label.or_else(|| ctrl_account_label.map(ToString::to_string)),
            auth_method: probe_method.or_else(|| has_env_token.then(|| "api_key".to_string())),
            login_hint: None,
        };
    }

    if probe_logged_in == Some(false) {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: probe_method,
            login_hint: Some("claude login".into()),
        };
    }

    AuthStatus {
        state: AuthState::Unknown,
        account_label: None,
        auth_method: None,
        login_hint: Some("claude login".into()),
    }
}

async fn read_auth_status(bin: &str, env: &[EnvPair], timeout: Duration) -> Option<AuthProbe> {
    let mut env_pairs: Vec<(String, String)> = env
        .iter()
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();
    env_pairs.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(), "1".into()));
    env_pairs.push(("DISABLE_AUTOUPDATER".into(), "1".into()));
    let (_status, stdout, _stderr) =
        run_isolated_probe_command(Path::new(bin), &["auth", "status"], &env_pairs, timeout)
            .await?;
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let logged_in = val.get("loggedIn").and_then(|v| v.as_bool());
    let email = val.get("email").and_then(|v| v.as_str());
    let method = val
        .get("authMethod")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let provider = val.get("apiProvider").and_then(|v| v.as_str());
    let label = match (email, method, provider) {
        (Some(e), Some(m), _) => Some(format!("{e} ({m})")),
        (Some(e), None, _) => Some(e.to_string()),
        (None, Some(m), Some(p)) => Some(format!("{p} · {m}")),
        (None, Some(m), None) => Some(m.to_string()),
        _ => None,
    };
    Some(AuthProbe {
        logged_in,
        label,
        method: method.map(ToString::to_string),
    })
}

struct ControlInitProbe {
    version: Option<String>,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    slash_commands: Vec<SlashCommandDescriptor>,
    raw_response: Value,
}

/// 被动控制面探测：严格禁用用户 MCP（`--strict-mcp-config` + 空配置）与全部用户 Hooks
/// （`--settings` 含 `disableAllHooks: true`），绝不触发交互式登录。
async fn probe_control_init(
    bin: &str,
    cwd: Option<&str>,
    env: &[EnvPair],
    timeout: Duration,
) -> Option<ControlInitProbe> {
    let (_stage_guard, empty_mcp, passive_settings) = prepare_passive_probe_stage().ok()?;

    let mut cmd = Command::new(bin);
    configure_isolated_command(&mut cmd);
    if let Some(dir) = cwd
        .map(str::trim)
        .filter(|s| !s.is_empty() && Path::new(s).is_dir())
    {
        cmd.current_dir(dir);
    }
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        CLAUDE_MODE_DEFAULT,
        "--strict-mcp-config",
        &format!("--mcp-config={}", empty_mcp.display()),
        "--settings",
        &passive_settings.display().to_string(),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1");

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
    let result = tokio::time::timeout(timeout, async {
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
                inner
                    .get("commands")
                    .and_then(|c| c.as_array())
                    .map(|v| v.as_slice()),
            );
            let settings_default = read_settings_default_model(env);
            let models = parse_claude_initialize_models(inner, settings_default.as_deref());
            return Some(ControlInitProbe {
                version,
                account_label,
                models,
                slash_commands,
                raw_response: inner.clone(),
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

/// 在 `availableOptions` 数组中查找 `fast_mode` / `fastMode` 声明并返回可选当前值。
fn find_fast_mode_in_available_options(obj: &Value) -> Option<Option<String>> {
    let arr = obj.get("availableOptions").and_then(Value::as_array)?;
    for item in arr {
        if let Some(name) = item.as_str() {
            if matches!(name.trim(), "fast_mode" | "fastMode" | "fast-mode") {
                return Some(None);
            }
        } else if let Some(map) = item.as_object() {
            let key = map
                .get("id")
                .or_else(|| map.get("name"))
                .or_else(|| map.get("key"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if matches!(key, "fast_mode" | "fastMode" | "fast-mode") {
                let current = map
                    .get("currentValue")
                    .or_else(|| map.get("value"))
                    .or_else(|| map.get("default"))
                    .and_then(|v| {
                        v.as_bool()
                            .map(|b| if b { "true" } else { "false" }.to_string())
                            .or_else(|| {
                                v.as_str().and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                                    "true" | "on" => Some("true".to_string()),
                                    "false" | "off" => Some("false".to_string()),
                                    _ => None,
                                })
                            })
                    });
                return Some(current);
            }
        }
    }
    None
}

/// 仅当 `initialize` 响应或模型条目真实声明支持 `fastMode` 时构造 `OptionDescriptor`。
fn extract_claude_fast_mode_option(inner: &Value, model: &Value) -> Option<OptionDescriptor> {
    if model.get("supportsFastMode").and_then(Value::as_bool) == Some(false)
        || inner.get("fastMode") == Some(&Value::Bool(false))
    {
        return None;
    }

    let top_fast_current: Option<String> = match inner.get("fastMode") {
        Some(Value::Bool(true)) => Some("true".to_string()),
        Some(Value::Object(obj)) => {
            if obj.get("supported").and_then(Value::as_bool) == Some(true)
                || obj.get("available").and_then(Value::as_bool) == Some(true)
            {
                Some(
                    if obj.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                        "true"
                    } else {
                        "false"
                    }
                    .to_string(),
                )
            } else {
                None
            }
        }
        _ => match inner.get("fastModeState").and_then(Value::as_str) {
            Some(s) if s.eq_ignore_ascii_case("on") => Some("true".to_string()),
            Some(s) if s.eq_ignore_ascii_case("off") => Some("false".to_string()),
            _ => None,
        },
    };

    let model_fast_declared = model.get("supportsFastMode").and_then(Value::as_bool) == Some(true)
        || model.get("fastMode").and_then(Value::as_bool) == Some(true);
    let model_avail_fast = find_fast_mode_in_available_options(model);
    let top_avail_fast = find_fast_mode_in_available_options(inner);
    let top_supports_fast = inner.get("supportsFastMode").and_then(Value::as_bool) == Some(true);

    if !model_fast_declared
        && model_avail_fast.is_none()
        && top_fast_current.is_none()
        && top_avail_fast.is_none()
        && !top_supports_fast
    {
        return None;
    }

    let current_value = model
        .get("fastMode")
        .and_then(Value::as_bool)
        .map(|b| if b { "true" } else { "false" }.to_string())
        .or_else(|| model_avail_fast.flatten())
        .or(top_fast_current)
        .or_else(|| top_avail_fast.flatten())
        .or_else(|| Some("false".to_string()));

    Some(OptionDescriptor {
        id: "fast_mode".to_string(),
        label: "Fast mode".to_string(),
        kind: OptionKind::Boolean,
        role: OptionRole::Speed,
        choices: vec![
            OptionChoice {
                value: "false".to_string(),
                label: "Standard".to_string(),
                description: None,
                conflicts_with: Vec::new(),
            },
            OptionChoice {
                value: "true".to_string(),
                label: "Fast".to_string(),
                description: None,
                conflicts_with: Vec::new(),
            },
        ],
        current_value,
        idle_only: false,
    })
}

/// 解析 `initialize` 响应中的模型目录：优先读取模型对象 `contextWindow`/`maxContextTokens`，
/// 并仅在真实声明 `fastMode` / `availableOptions` 时挂载 `fast_mode` 选项。
pub fn parse_claude_initialize_models(
    inner: &Value,
    settings_default: Option<&str>,
) -> Vec<ModelDescriptor> {
    let raw_models = inner
        .get("models")
        .and_then(|m| m.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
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
        let explicit_ctx = extract_context_window(m);
        let ctx_window = if explicit_ctx > 0 {
            explicit_ctx
        } else if val_id.contains("[1m]")
            || resolved.contains("[1m]")
            || desc
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains("1m"))
        {
            1_000_000
        } else {
            200_000
        };
        let is_default = settings_default == Some(val_id)
            || default_resolved.as_deref() == Some(val_id)
            || (settings_default.is_none()
                && default_resolved.as_deref() == Some(resolved)
                && !["opus", "sonnet", "haiku", "fable"].contains(&val_id));

        let mut options = Vec::new();
        if let Some(fast_opt) = extract_claude_fast_mode_option(inner, m) {
            options.push(fast_opt);
        }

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
            options,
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
    models
}

/// 解析用户级 Claude 配置目录（优先尊重入参 `CLAUDE_CONFIG_DIR` / `USERPROFILE` / `HOME`，避免污染真实主目录）。
fn resolve_user_claude_dir(env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(v) = env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    env.iter()
        .rev()
        .find(|kv| {
            (kv.key.eq_ignore_ascii_case("USERPROFILE") || kv.key.eq_ignore_ascii_case("HOME"))
                && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()).join(".claude"))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
                .map(|h| PathBuf::from(h).join(".claude"))
        })
}

/// 合并运行期命令与本地 Markdown 命令，按小写名称去重并统一补齐 `mcp_prompt` 分类。
fn merge_slash_commands(
    primary: Vec<SlashCommandDescriptor>,
    local: Vec<SlashCommandDescriptor>,
) -> Vec<SlashCommandDescriptor> {
    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for mut cmd in primary.into_iter().chain(local.into_iter()) {
        let name = cmd.name.trim().trim_start_matches('/').trim().to_string();
        if name.is_empty() {
            continue;
        }
        cmd.name = name;
        cmd.kind = classify_slash_command_kind(
            &cmd.name,
            cmd.source.as_deref(),
            Some(&cmd.kind),
        );
        let key = cmd.name.to_ascii_lowercase();
        if let Some(&idx) = index_by_key.get(&key) {
            let existing = &mut out[idx];
            if existing.description.is_none() && cmd.description.is_some() {
                existing.description = cmd.description;
            }
            if existing.argument_hint.is_none() && cmd.argument_hint.is_some() {
                existing.argument_hint = cmd.argument_hint;
                // 仅在真正回填参数提示时继承 insert_only，避免重复项把可执行主命令误翻为仅插入模板。
                existing.insert_only |= cmd.insert_only;
            }
            if existing.source.is_none() && cmd.source.is_some() {
                existing.source = cmd.source;
            }
            if cmd.kind == "mcp_prompt" {
                existing.kind = "mcp_prompt".to_string();
            }
            for alias in cmd.aliases {
                if !alias.eq_ignore_ascii_case(&existing.name)
                    && !existing.aliases.iter().any(|a| a.eq_ignore_ascii_case(&alias))
                {
                    existing.aliases.push(alias);
                }
            }
        } else {
            index_by_key.insert(key, out.len());
            out.push(cmd);
        }
    }

    out
}

fn read_settings_default_model(env: &[EnvPair]) -> Option<String> {
    read_claude_settings_value(env)?
        .get("model")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
}

fn read_models_from_settings(env: &[EnvPair]) -> Vec<ModelDescriptor> {
    let Some(val) = read_claude_settings_value(env) else {
        return Vec::new();
    };
    let default_m = val
        .get("model")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let mut out = Vec::new();
    if let Some(opts) = val
        .pointer("/modelPicker/options")
        .and_then(|v| v.as_array())
    {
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
                options: Vec::new(),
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
                options: Vec::new(),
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
    if let Some(custom) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = find_binary(Some(custom), &[], &[]) {
            return Some(found.display().to_string());
        }
    }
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

pub(crate) fn encode_base64(bytes: &[u8]) -> String {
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

/// 构造单行 Claude Code `--input-format stream-json` 用户消息（纯文本、图片与非图片附件统一封装为 NDJSON 行）。
pub(crate) fn build_claude_stream_json_user_line(
    prompt: &str,
    attachments: &[AttachmentItem],
    message_uuid: &str,
    priority: Option<&str>,
) -> Vec<u8> {
    let mut blocks: Vec<Value> = Vec::new();
    let mut non_image_notes: Vec<String> = Vec::new();
    for att in attachments {
        if let Some(media_type) = normalize_claude_image_mime(att) {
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
        } else if !att.path.trim().is_empty() {
            non_image_notes.push(format!("- {} ({})", att.name, att.path));
        }
    }

    let mut text = prompt.to_string();
    if !non_image_notes.is_empty() {
        text.push_str("\n\n[Attached Files]\n");
        text.push_str(&non_image_notes.join("\n"));
    }
    blocks.push(json!({
        "type": "text",
        "text": text,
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

fn default_claude_slash_commands() -> Vec<SlashCommandDescriptor> {
    vec![SlashCommandDescriptor {
        name: "compact".into(),
        description: Some("压缩当前 Claude Code 会话上下文，释放 Token 空间".into()),
        argument_hint: Some("[可选压缩聚焦说明]".into()),
        kind: "command".into(),
        aliases: Vec::new(),
        insert_only: false,
        source: Some("builtin".into()),
    }]
}

fn summarize_command_description(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let base = if first_line.is_empty() {
        raw.trim()
    } else {
        first_line
    };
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
            let description = menu_desc.map(summarize_command_description).or_else(|| {
                (!raw_desc.is_empty()).then(|| summarize_command_description(raw_desc))
            });

            let argument_hint = item
                .get("argumentHint")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            let is_builtin = item
                .get("builtin")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let source = Some(if is_builtin { "builtin" } else { "custom" }.to_string());
            let kind = classify_slash_command_kind(&name, source.as_deref(), Some("command"));

            let desc = SlashCommandDescriptor {
                name: name.clone(),
                description,
                argument_hint,
                kind,
                aliases: Vec::new(),
                insert_only: false,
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

/// 解析 Claude `user` 与 `assistant` stream-json 事件，完整透传 `turn_id` 与可选 `subagent_id`，
/// 同时防止 `user`（如 Skill 加载注入的 `isMeta: true` 文本）被误发射为 Agent 文本/思考/工具调用事件。
pub(crate) fn parse_claude_message_events(
    ev_type: &str,
    v: &Value,
    turn_id: &str,
    subagent_id: Option<&str>,
    streamed_text_in_turn: &mut bool,
    streamed_thinking_in_turn: &mut bool,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_local_output = false;
    let sid_owned = subagent_id.map(ToString::to_string);

    if ev_type == "user" {
        let content_val = v.pointer("/message/content");
        let is_meta_injection = v.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
            || v.get("sourceToolUseID")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());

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
                    events.push(AgentEvent::ToolFinished(ToolFinishedEvent {
                        turn_id: turn_id.to_string(),
                        subagent_id: sid_owned.clone(),
                        call_id: cid,
                        is_error: is_err,
                        output: output_txt,
                    }));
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
                    events.push(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: turn_id.to_string(),
                        subagent_id: sid_owned.clone(),
                        delta: format!("{cleaned}\n"),
                    }));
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
                                events.push(AgentEvent::TextDelta(TextChunkEvent {
                                    turn_id: turn_id.to_string(),
                                    subagent_id: sid_owned.clone(),
                                    delta: txt.to_string(),
                                }));
                            }
                        }
                    }
                    Some("thinking") => {
                        if !*streamed_thinking_in_turn {
                            if let Some(th) = block.get("thinking").and_then(|t| t.as_str()) {
                                events.push(AgentEvent::ThinkingDelta(TextChunkEvent {
                                    turn_id: turn_id.to_string(),
                                    subagent_id: sid_owned.clone(),
                                    delta: th.to_string(),
                                }));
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
                        events.push(AgentEvent::ToolStarted(ToolStartedEvent {
                            turn_id: turn_id.to_string(),
                            subagent_id: sid_owned.clone(),
                            call_id: cid,
                            spec_json: format!("{name}:{input}"),
                        }));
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

/// 将 Claude tool_result 的 content 字段（字符串或内容块数组）解码为可读纯文本。
pub(crate) fn extract_tool_result_text(content: Option<&Value>) -> String {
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
                    Some("text") => item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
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
