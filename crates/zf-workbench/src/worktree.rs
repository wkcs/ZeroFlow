//! 独立 Worktree 生命周期引擎：
//! 覆盖全局设置解析、分支与基线探测、模板命名与防重名、集中托管路径规划、
//! `shared_directories`（APFS 克隆优先 + 跨平台软链回落）、`.worktreeinclude` + `copy_paths`
//! 安全拷贝、后台异步 Setup 队列与日志流、删除前体检、保护性安全删除及系统文件管理器打开。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::io::AsyncReadExt;
use tokio::sync::{broadcast, mpsc};
use zf_contracts::model::{
    WorkspaceBranchSnapshot, WorkspaceWorktreeConfig, WorktreeBoundSession, WorktreeBranchAction,
    WorktreeBranchInfo, WorktreeCreateSpec, WorktreeGlobalSettings, WorktreeInfo,
    WorktreeInspection, WorktreeRemoveResult, WorktreeSetupState, WorktreeSetupStatus,
    WorktreeState,
};
use zf_store::{FlowRecord, Store};
use zf_vault::proc::hidden_command;

use crate::state::WorkbenchEvent;

/// 全局 Worktree 设置在 `app_settings` 表中的键名。
pub const WORKTREE_GLOBAL_SETTINGS_KEY: &str = "worktree_global_settings";

/// Worktree 列表或绑定状态发生变化时广播的前端事件名。
pub const EVENT_WORKTREE_UPDATED: &str = "zeroflow://worktree-updated";

/// 后台 Setup 初始化命令状态/日志更新时广播的前端事件名。
pub const EVENT_WORKTREE_SETUP_UPDATED: &str = "zeroflow://worktree-setup-updated";

/// Setup 尾部日志最大保留字节数（64 KiB）。
pub const WORKTREE_SETUP_LOG_MAX_BYTES: usize = 64 * 1024;

/// 跨目录 glob 扫描时的文件访问上限，防止恶意或超大目录拖死创建流程。
const MAX_GLOB_WALK_ENTRIES: usize = 50_000;

/// Setup 增量输出广播最小节流间隔（毫秒）。
const SETUP_BROADCAST_INTERVAL_MS: u64 = 180;

// ============================================================================
// 全局设置与路径解析
// ============================================================================

/// 展开以 `~` 开头的用户目录路径。
fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        if let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
        {
            if trimmed == "~" {
                return home;
            }
            return home.join(&trimmed[2..]);
        }
    }
    PathBuf::from(trimmed)
}

/// 解析当前实际生效的 Worktree 集中托管根目录：
/// 若全局设置 `root_dir` 非空则使用其路径，否则回落到 `<data_dir>/worktrees`。
pub fn resolve_effective_worktree_root(
    data_dir: &Path,
    settings: &WorktreeGlobalSettings,
) -> PathBuf {
    if let Some(custom) = settings
        .root_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        expand_tilde_path(custom)
    } else {
        data_dir.join("worktrees")
    }
}

/// 从 `Store` 加载全局 Worktree 设置并填充当前生效路径 `effective_root_dir`。
pub fn load_worktree_global_settings(
    store: &Store,
    data_dir: &Path,
) -> Result<WorktreeGlobalSettings, String> {
    let mut settings = match store
        .get_app_setting(WORKTREE_GLOBAL_SETTINGS_KEY)
        .map_err(|e| e.to_string())?
    {
        Some(raw) if !raw.trim().is_empty() => {
            serde_json::from_str::<WorktreeGlobalSettings>(&raw).unwrap_or_default()
        }
        _ => WorktreeGlobalSettings::default(),
    };
    settings.root_dir = settings
        .root_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    settings.effective_root_dir = resolve_effective_worktree_root(data_dir, &settings)
        .display()
        .to_string();
    Ok(settings)
}

/// 持久化全局 Worktree 设置，并返回补齐 `effective_root_dir` 后的最新快照。
pub fn save_worktree_global_settings(
    store: &Store,
    data_dir: &Path,
    mut settings: WorktreeGlobalSettings,
) -> Result<WorktreeGlobalSettings, String> {
    settings.root_dir = settings
        .root_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    settings.effective_root_dir = resolve_effective_worktree_root(data_dir, &settings)
        .display()
        .to_string();
    let payload = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    store
        .set_app_setting(WORKTREE_GLOBAL_SETTINGS_KEY, &payload)
        .map_err(|e| e.to_string())?;
    Ok(settings)
}

/// 将路径规范化为统一可比对字符串（优先 canonicalize，路径不存在时规范化最长存在祖先），
/// 自动消除 macOS `/var` 与 `/private/var` 软链别名及 Windows `\\?\` UNC 前缀。
pub fn normalize_worktree_path_key(path: &Path) -> String {
    let resolved = if let Ok(canon) = fs::canonicalize(path) {
        canon
    } else {
        let mut cur = path;
        let mut suffix_parts = Vec::new();
        while !cur.exists() {
            if let Some(name) = cur.file_name() {
                suffix_parts.push(name.to_os_string());
            } else {
                break;
            }
            if let Some(parent) = cur.parent() {
                cur = parent;
            } else {
                break;
            }
        }
        if let Ok(mut base) = fs::canonicalize(cur) {
            for part in suffix_parts.into_iter().rev() {
                base.push(part);
            }
            base
        } else {
            path.to_path_buf()
        }
    };
    let mut s = resolved.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        #[cfg(windows)]
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    s
}

/// 跨平台路径等价比较（Windows 下忽略斜杠方向与大小写差异）。
pub fn worktree_paths_equal(a: &Path, b: &Path) -> bool {
    let ka = normalize_worktree_path_key(a);
    let kb = normalize_worktree_path_key(b);
    #[cfg(windows)]
    {
        ka.replace('\\', "/").eq_ignore_ascii_case(&kb.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        ka == kb
    }
}

/// 判断 `child` 是否严格位于 `parent` 目录之下（基于规范化路径前缀）。
fn is_path_under_dir(child: &Path, parent: &Path) -> bool {
    let c_key = normalize_worktree_path_key(child);
    let p_key = normalize_worktree_path_key(parent);
    if c_key.is_empty() || p_key.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        let c_norm = c_key.replace('\\', "/").to_ascii_lowercase();
        let p_norm = p_key.replace('\\', "/").to_ascii_lowercase();
        c_norm != p_norm && c_norm.starts_with(&format!("{p_norm}/"))
    }
    #[cfg(not(windows))]
    {
        c_key != p_key && c_key.starts_with(&format!("{p_key}/"))
    }
}

/// 判断指定 Worktree 是否属于 ZeroFlow 托管范围：
/// 同时兼容当前集中托管根目录、`zf/` 分支前缀以及历史 `<repo>/.zeroflow/worktrees`。
pub fn is_zeroflow_managed_worktree(
    wt_path: &Path,
    branch: &str,
    repo_root: &Path,
    effective_root: &Path,
) -> bool {
    if is_path_under_dir(wt_path, effective_root) {
        return true;
    }
    if branch.starts_with("zf/") {
        return true;
    }
    let legacy_root = repo_root.join(".zeroflow").join("worktrees");
    is_path_under_dir(wt_path, &legacy_root)
}

/// 解析会话当前有效工作目录：
/// 若会话绑定了处于活跃态（`ready` / `preparing` / `setup_failed` 或空状态）且磁盘存在的 Worktree，
/// 返回该 Worktree 路径；否则回落项目主仓库根目录。
pub fn resolve_flow_effective_workdir(workspace_root: &Path, flow: &FlowRecord) -> PathBuf {
    let Some(raw_wt) = flow
        .worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return workspace_root.to_path_buf();
    };
    let state_allows = match flow
        .worktree_state
        .as_deref()
        .and_then(WorktreeState::parse_lossy)
    {
        Some(WorktreeState::Removed) | Some(WorktreeState::Missing) => false,
        Some(WorktreeState::Ready)
        | Some(WorktreeState::Preparing)
        | Some(WorktreeState::SetupFailed)
        | None => true,
    };
    if !state_allows {
        return workspace_root.to_path_buf();
    }
    let wt_path = PathBuf::from(raw_wt);
    if wt_path.is_dir() {
        wt_path
    } else {
        workspace_root.to_path_buf()
    }
}

// ============================================================================
// 分支命名模板、清洗与防重名
// ============================================================================

/// 将任意文本清洗为仅含小写 ASCII 字母、数字与单连字符的 slug 片段。
pub fn sanitize_slug_segment(raw: &str, fallback: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

/// 为项目计算稳定且可读的目录 slug（优先项目名，回退项目 ID，纯非 ASCII 时附带短哈希）。
pub fn sanitize_project_slug(workspace_name: &str, workspace_id: &str) -> String {
    let from_name = sanitize_slug_segment(workspace_name, "", 40);
    if !from_name.is_empty() {
        return from_name;
    }
    let from_id = sanitize_slug_segment(workspace_id, "", 40);
    if !from_id.is_empty() {
        return from_id;
    }
    let hash = blake3::hash(format!("{workspace_name}:{workspace_id}").as_bytes());
    format!("proj-{}", &hash.to_hex()[..8])
}

/// 将分支名映射为安全的单层 Worktree 目录名（避免斜杠产生深层嵌套目录）。
pub fn sanitize_dir_name_from_branch(branch: &str) -> String {
    let replaced = branch.replace(['/', '\\'], "-");
    sanitize_slug_segment(&replaced, "worktree", 64)
}

/// 清洗并严格验证用户提供的 Git 分支名是否合法。
pub fn sanitize_branch_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_start_matches("refs/heads/");
    if trimmed.is_empty() {
        return Err("分支名称不能为空".into());
    }
    if trimmed.eq_ignore_ascii_case("HEAD") {
        return Err("分支名称不能为保留名 `HEAD`".into());
    }
    if trimmed.starts_with('-')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.ends_with('.')
        || trimmed.starts_with('.')
    {
        return Err(format!("非法分支名称 `{trimmed}`"));
    }
    if trimmed.contains("..")
        || trimmed.contains("@{")
        || trimmed.contains("//")
        || trimmed.contains('\\')
        || trimmed.ends_with(".lock")
    {
        return Err(format!("分支名称包含非法序列 `{trimmed}`"));
    }
    for ch in trimmed.chars() {
        if ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[')
        {
            return Err(format!("分支名称包含非法字符 `{ch}`"));
        }
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg.starts_with('.') || seg.ends_with('.') || seg.ends_with(".lock") {
            return Err(format!("分支路径段不合法 `{trimmed}`"));
        }
    }
    Ok(trimmed.to_string())
}

/// 按项目分支命名模板填充并合法化候选分支名。
///
/// 支持 `{slug}`、`{type}`、`{issue}` 三个占位符；模板为空时回退默认 `"zf/{slug}"`。
/// 若 `slug_source` 为纯中文或不含 ASCII 字符，则基于 BLAKE3 短哈希稳定生成 `task-<hash6>`。
pub fn fill_branch_template(
    template: &str,
    slug_source: Option<&str>,
    branch_type: Option<&str>,
    issue: Option<&str>,
) -> String {
    let tpl = if template.trim().is_empty() {
        "zf/{slug}"
    } else {
        template.trim()
    };

    let slug = match slug_source.map(str::trim).filter(|s| !s.is_empty()) {
        Some(src) => {
            let candidate = sanitize_slug_segment(src, "", 36);
            if candidate.is_empty() {
                let hash = blake3::hash(src.as_bytes());
                format!("task-{}", &hash.to_hex()[..6])
            } else {
                candidate
            }
        }
        None => format!("task-{}", Utc::now().format("%m%d-%H%M")),
    };

    let ty = branch_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_slug_segment(s, "feat", 16))
        .unwrap_or_else(|| "feat".to_string());

    let iss = issue
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_slug_segment(s, "", 24))
        .unwrap_or_default();

    let raw_filled = tpl
        .replace("{slug}", &slug)
        .replace("{type}", &ty)
        .replace("{issue}", &iss);

    // 逐段规范化分支路径，清除空段、首尾符号及 `.lock` 后缀
    let mut segments: Vec<String> = Vec::new();
    for raw_seg in raw_filled.replace('\\', "/").split('/') {
        let mut cleaned = String::new();
        let mut prev_sep = false;
        for ch in raw_seg.chars() {
            if ch.is_ascii_alphanumeric() {
                cleaned.push(ch.to_ascii_lowercase());
                prev_sep = false;
            } else if matches!(ch, '-' | '_' | '.') {
                if !cleaned.is_empty() && !prev_sep {
                    cleaned.push(ch);
                    prev_sep = true;
                }
            } else if !cleaned.is_empty() && !prev_sep {
                cleaned.push('-');
                prev_sep = true;
            }
        }
        while cleaned.contains("..") {
            cleaned = cleaned.replace("..", ".");
        }
        let mut seg = cleaned
            .trim_matches(|c: char| matches!(c, '-' | '_' | '.'))
            .to_string();
        if seg.ends_with(".lock") {
            seg = seg.trim_end_matches(".lock").trim_matches('-').to_string();
        }
        if !seg.is_empty() {
            segments.push(seg);
        }
    }

    if segments.is_empty() {
        format!("zf/{slug}")
    } else {
        segments.join("/")
    }
}

/// 根据基础候选分支名解析不与现有本地分支及目标目录碰撞的唯一 `(branch_name, target_dir)`。
/// 发生重名时自动追加 `-2`、`-3` …。
pub fn resolve_unique_branch_and_dir(
    repo_root: &Path,
    effective_root: &Path,
    project_slug: &str,
    base_branch_name: &str,
) -> Result<(String, PathBuf), String> {
    let base = sanitize_branch_name(base_branch_name)?;
    let safe_project = sanitize_slug_segment(project_slug, "project", 48);
    let project_dir = effective_root.join(safe_project);

    for idx in 1..=999usize {
        let candidate_branch = if idx == 1 {
            base.clone()
        } else {
            format!("{base}-{idx}")
        };
        let dir_name = sanitize_dir_name_from_branch(&candidate_branch);
        let candidate_dir = project_dir.join(&dir_name);
        if !git_local_branch_exists(repo_root, &candidate_branch) && !candidate_dir.exists() {
            return Ok((candidate_branch, candidate_dir));
        }
    }
    Err(format!("无法为分支 `{base}` 分配不冲突的名称与目录"))
}

/// 仅针对目标目录分配不碰撞的路径（用于检出已有本地分支或显式新分支）。
fn allocate_unique_worktree_dir(
    effective_root: &Path,
    project_slug: &str,
    branch: &str,
) -> Result<PathBuf, String> {
    let safe_project = sanitize_slug_segment(project_slug, "project", 48);
    let base_dir_name = sanitize_dir_name_from_branch(branch);
    let project_dir = effective_root.join(safe_project);
    for idx in 1..=999usize {
        let dir_name = if idx == 1 {
            base_dir_name.clone()
        } else {
            format!("{base_dir_name}-{idx}")
        };
        let candidate = project_dir.join(&dir_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(format!("无法为分支 `{branch}` 分配唯一的工作树目录"))
}

// ============================================================================
// Git 基础命令探测辅助（严格经由 hidden_command）
// ============================================================================

fn git_is_repo(repo_root: &Path) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
}

fn git_local_branch_exists(repo_root: &Path, branch: &str) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .is_ok_and(|s| s.success())
}

fn git_remote_ref_exists(repo_root: &Path, remote_ref: &str) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/remotes/{remote_ref}"),
        ])
        .status()
        .is_ok_and(|s| s.success())
}

fn git_rev_exists(repo_root: &Path, rev: &str) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
        .status()
        .is_ok_and(|s| s.success())
}

#[derive(Debug, Clone)]
struct RawPorcelainWorktree {
    path: String,
    head_oid: String,
    branch: String,
    detached: bool,
}

fn git_list_porcelain_worktrees(repo_root: &Path) -> Result<Vec<RawPorcelainWorktree>, String> {
    let out = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .map_err(|e| format!("无法执行 git worktree list: {e}"))?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut parsed = Vec::new();
    let mut cur_path = String::new();
    let mut cur_head = String::new();
    let mut cur_branch = String::new();
    let mut cur_detached = false;

    for line in stdout.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if !cur_path.is_empty() {
                parsed.push(RawPorcelainWorktree {
                    path: cur_path.clone(),
                    head_oid: cur_head.clone(),
                    branch: cur_branch.clone(),
                    detached: cur_detached,
                });
            }
            cur_path = p.trim().to_string();
            cur_head.clear();
            cur_branch.clear();
            cur_detached = false;
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            cur_head = h.trim().chars().take(10).collect();
        } else if let Some(b) = line.strip_prefix("branch ") {
            cur_branch = b
                .trim()
                .strip_prefix("refs/heads/")
                .unwrap_or(b.trim())
                .to_string();
        } else if line.trim() == "detached" {
            cur_detached = true;
            if cur_branch.is_empty() {
                cur_branch = "(detached)".to_string();
            }
        }
    }
    if !cur_path.is_empty() {
        parsed.push(RawPorcelainWorktree {
            path: cur_path,
            head_oid: cur_head,
            branch: cur_branch,
            detached: cur_detached,
        });
    }
    Ok(parsed)
}

/// 统计指定目录内未提交改动（忽略 `.zeroflow`）及冲突标志。
fn git_probe_dirty_status(wt_path: &Path, preview_limit: usize) -> (usize, Vec<String>, bool) {
    if !wt_path.exists() {
        return (0, Vec::new(), false);
    }
    let Some(st) = hidden_command("git")
        .arg("-C")
        .arg(wt_path)
        .args(["status", "--porcelain"])
        .output()
        .ok()
    else {
        return (0, Vec::new(), false);
    };
    if !st.status.success() {
        return (0, Vec::new(), false);
    }
    let mut dirty_lines = Vec::new();
    let mut has_conflict = false;
    for line in String::from_utf8_lossy(&st.stdout).lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            continue;
        }
        // 忽略 ZeroFlow 自身状态目录
        let path_part = trimmed_end.get(3..).unwrap_or(trimmed_end).trim();
        if path_part == ".zeroflow"
            || path_part.starts_with(".zeroflow/")
            || path_part.starts_with(".zeroflow\\")
            || path_part.contains("/.zeroflow/")
        {
            continue;
        }
        if trimmed_end.starts_with("UU")
            || trimmed_end.starts_with("AA")
            || trimmed_end.starts_with("DD")
            || trimmed_end.starts_with("UD")
            || trimmed_end.starts_with("DU")
        {
            has_conflict = true;
        }
        dirty_lines.push(trimmed_end.to_string());
    }
    let count = dirty_lines.len();
    let preview = dirty_lines.into_iter().take(preview_limit).collect();
    (count, preview, has_conflict)
}

/// 探测某分支或提交相对于 `base_branch` 的领先提交数、未推送提交数及是否已合并进基线。
fn git_probe_branch_progress(
    repo_root: &Path,
    branch: &str,
    branch_exists: bool,
    head_oid: &str,
    base_branch: &str,
    is_main: bool,
) -> (u32, u32, bool) {
    if is_main {
        // 主工作区仅在存在 upstream 时统计未推送提交数
        let unpushed = if branch_exists {
            git_unpushed_against_upstream(repo_root, branch).unwrap_or(0)
        } else {
            0
        };
        return (0, unpushed, false);
    }

    let target_ref = if branch_exists && !branch.is_empty() && branch != "(detached)" {
        format!("refs/heads/{branch}")
    } else if !head_oid.is_empty() {
        head_oid.to_string()
    } else {
        return (0, 0, false);
    };

    let base_valid = !base_branch.is_empty() && git_rev_exists(repo_root, base_branch);

    let ahead_commits = if base_valid {
        hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args([
                "rev-list",
                "--count",
                &format!("{base_branch}..{target_ref}"),
            ])
            .output()
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0)
    } else {
        0
    };

    let merged_into_base = if base_valid {
        hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args(["merge-base", "--is-ancestor", &target_ref, base_branch])
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    };

    // 若配置了 upstream 则按 upstream..branch 计算未推送数；否则回落 ahead_commits
    let unpushed_commits = if branch_exists && !branch.is_empty() && branch != "(detached)" {
        git_unpushed_against_upstream(repo_root, branch).unwrap_or(ahead_commits)
    } else {
        ahead_commits
    };

    (ahead_commits, unpushed_commits, merged_into_base)
}

fn git_unpushed_against_upstream(repo_root: &Path, branch: &str) -> Option<u32> {
    let up_out = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{branch}@{{upstream}}"),
        ])
        .output()
        .ok()?;
    if !up_out.status.success() {
        return None;
    }
    let upstream = String::from_utf8_lossy(&up_out.stdout).trim().to_string();
    if upstream.is_empty() {
        return None;
    }
    let cnt_out = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-list", "--count", &format!("{upstream}..refs/heads/{branch}")])
        .output()
        .ok()?;
    if !cnt_out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&cnt_out.stdout)
        .trim()
        .parse::<u32>()
        .ok()
}

fn parse_legacy_branch_flow_task(branch: &str) -> (Option<String>, Option<String>) {
    if let Some(rest) = branch.strip_prefix("zf/") {
        let mut parts = rest.splitn(2, '/');
        (
            parts.next().map(ToString::to_string),
            parts.next().map(ToString::to_string),
        )
    } else {
        (None, None)
    }
}

// ============================================================================
// 分支与基线探测 & 主目录切换分支
// ============================================================================

/// 列出项目的当前分支、HEAD OID、本地分支（含 Worktree 占用映射）、远端分支及推荐默认基线。
pub fn list_workspace_branches(
    repo_root: &Path,
    default_base_override: Option<&str>,
) -> Result<WorkspaceBranchSnapshot, String> {
    if !repo_root.exists() || !git_is_repo(repo_root) {
        return Ok(WorkspaceBranchSnapshot {
            is_git_repo: false,
            ..Default::default()
        });
    }

    let head_oid = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--short=10", "HEAD"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    let current_branch = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            } else {
                None
            }
        });

    let is_detached = current_branch.is_none() && !head_oid.is_empty();

    // 建立 branch -> worktree_path 映射
    let porcelain = git_list_porcelain_worktrees(repo_root)?;
    let mut branch_to_wt: HashMap<String, String> = HashMap::new();
    for wt in &porcelain {
        if !wt.branch.is_empty() && !wt.detached && wt.branch != "(detached)" {
            branch_to_wt.insert(wt.branch.clone(), normalize_worktree_path_key(Path::new(&wt.path)));
        }
    }

    let mut local_branches: Vec<WorktreeBranchInfo> = Vec::new();
    if let Ok(out) = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "for-each-ref",
            "--format=%(refname:short)\t%(objectname:short=10)\t%(HEAD)",
            "refs/heads",
        ])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let mut parts = line.split('\t');
                let name = parts.next().unwrap_or("").trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let oid = parts.next().unwrap_or("").trim().to_string();
                let is_cur = parts.next().unwrap_or("").trim() == "*"
                    || current_branch.as_deref() == Some(name.as_str());
                local_branches.push(WorktreeBranchInfo {
                    checked_out_in_worktree: branch_to_wt.get(&name).cloned(),
                    name,
                    is_remote: false,
                    is_current: is_cur,
                    oid,
                });
            }
        }
    }

    // 排序：当前分支置顶，其次 main / master，其余按字母序
    local_branches.sort_by(|a, b| {
        let rank = |item: &WorktreeBranchInfo| -> u8 {
            if item.is_current {
                0
            } else if item.name == "main" {
                1
            } else if item.name == "master" {
                2
            } else {
                3
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });

    let mut remote_branches: Vec<WorktreeBranchInfo> = Vec::new();
    if let Ok(out) = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "for-each-ref",
            "--format=%(refname:short)\t%(objectname:short=10)",
            "refs/remotes",
        ])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let mut parts = line.split('\t');
                let name = parts.next().unwrap_or("").trim().to_string();
                if name.is_empty() || name.ends_with("/HEAD") || !name.contains('/') {
                    continue;
                }
                let oid = parts.next().unwrap_or("").trim().to_string();
                remote_branches.push(WorktreeBranchInfo {
                    name,
                    is_remote: true,
                    is_current: false,
                    checked_out_in_worktree: None,
                    oid,
                });
            }
        }
    }
    remote_branches.sort_by(|a, b| a.name.cmp(&b.name));

    let default_base = default_base_override
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && (local_branches.iter().any(|b| b.name == *s)
                    || remote_branches.iter().any(|b| b.name == *s))
        })
        .map(ToString::to_string)
        .or_else(|| current_branch.clone())
        .or_else(|| {
            local_branches
                .iter()
                .find(|b| b.name == "main" || b.name == "master")
                .map(|b| b.name.clone())
        })
        .or_else(|| local_branches.first().map(|b| b.name.clone()))
        .unwrap_or_else(|| "HEAD".to_string());

    Ok(WorkspaceBranchSnapshot {
        is_git_repo: true,
        current_branch,
        head_oid,
        is_detached,
        default_base,
        local_branches,
        remote_branches,
    })
}

/// 在项目主目录切换或新建本地分支。
pub fn switch_workspace_branch(
    repo_root: &Path,
    branch: &str,
    create_new: bool,
) -> Result<String, String> {
    if !git_is_repo(repo_root) {
        return Err("当前项目目录不是有效的 Git 仓库".into());
    }
    let clean = sanitize_branch_name(branch)?;

    if create_new {
        if git_local_branch_exists(repo_root, &clean) {
            return Err(format!("本地分支 `{clean}` 已存在"));
        }
        let out = hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args(["checkout", "-b", &clean])
            .output()
            .map_err(|e| format!("执行 git checkout -b 失败: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "新建并切换分支 `{clean}` 失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return Ok(clean);
    }

    // 检查该分支是否已被其他 Worktree 检出
    let porcelain = git_list_porcelain_worktrees(repo_root)?;
    for wt in &porcelain {
        if !wt.detached
            && wt.branch == clean
            && !worktree_paths_equal(Path::new(&wt.path), repo_root)
        {
            return Err(format!(
                "分支 `{clean}` 已在工作树 `{}` 中检出，请先切换该工作树或直接复用它",
                wt.path
            ));
        }
    }

    let out = if git_local_branch_exists(repo_root, &clean) {
        hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args(["checkout", &clean])
            .output()
    } else if git_remote_ref_exists(repo_root, &clean) {
        hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args(["checkout", "--track", &clean])
            .output()
    } else {
        hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args(["checkout", &clean])
            .output()
    }
    .map_err(|e| format!("执行 git checkout 失败: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "切换分支 `{clean}` 失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let actual = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            } else {
                None
            }
        })
        .unwrap_or(clean);
    Ok(actual)
}

// ============================================================================
// 路径安全校验、shared_directories 物化与 .worktreeinclude / copy_paths 拷贝
// ============================================================================

/// 校验相对路径安全：禁止空串、NUL、绝对路径、Windows 盘符、`..` 逃逸以及 `.git` 目录。
pub fn validate_safe_relative_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("路径不能为空".into());
    }
    if trimmed.contains('\0') {
        return Err("路径包含非法空字节".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!("禁止使用绝对路径: `{trimmed}`"));
    }
    // 显式拦截 Windows 盘符前缀（即使在 Unix 上做校验也统一拒绝）
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("禁止使用带盘符的路径: `{trimmed}`"));
    }

    let normalized_slashes = trimmed.replace('\\', "/");
    let mut clean = PathBuf::new();
    for comp in Path::new(&normalized_slashes).components() {
        match comp {
            Component::Normal(seg) => {
                let seg_str = seg.to_string_lossy();
                if seg_str.eq_ignore_ascii_case(".git") {
                    return Err(format!("禁止访问 `.git` 元数据目录: `{trimmed}`"));
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!("禁止使用上级目录跳转 `..`: `{trimmed}`"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("禁止使用绝对路径: `{trimmed}`"));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("路径不能为空或指向仓库根目录: `{trimmed}`"));
    }
    Ok(clean)
}

/// 校验真实路径（经 `canonicalize` 解析软链后）严格落在仓库根目录内，防软链逃逸。
fn ensure_within_repo_root(repo_root_canon: &Path, candidate: &Path) -> Result<PathBuf, String> {
    let canon = fs::canonicalize(candidate)
        .map_err(|e| format!("无法解析源路径 `{}`: {e}", candidate.display()))?;
    if !canon.starts_with(repo_root_canon) || canon == repo_root_canon {
        return Err(format!(
            "安全拦截：路径 `{}` 指向仓库根目录之外",
            candidate.display()
        ));
    }
    Ok(canon)
}

/// 判断指定相对路径在仓库中是否属于 gitignored。
fn is_git_ignored(repo_root: &Path, rel_path: &Path) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["check-ignore", "-q", "--"])
        .arg(rel_path)
        .status()
        .is_ok_and(|s| s.success())
}

/// 读取主仓库全部已由 Git 跟踪的文件集合（统一 `/` 分隔符）。
fn load_git_tracked_files(repo_root: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(out) = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["ls-files", "-z"])
        .output()
    else {
        return set;
    };
    if !out.status.success() {
        return set;
    }
    for entry in out.stdout.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(entry).replace('\\', "/");
        set.insert(rel);
    }
    set
}

fn path_to_slash_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 物化项目配置的 `shared_directories` 到新建 Worktree：
/// - 严格校验相对路径安全、存在且为目录、未逃逸仓库根且被 `git check-ignore` 忽略；
/// - macOS 优先通过 `hidden_command("cp").args(["-cR", src, dst])` 做 APFS 写时复制克隆，失败回落软链；
/// - 其他 Unix 创建符号链接；Windows 优先 `symlink_dir`，无权限时回落 NTFS 目录联接（`mklink /J`）；
/// - 目标已存在时不覆写；单条失败仅记入警告，不阻断 Worktree 创建。
pub fn materialize_shared_directories(
    repo_root: &Path,
    wt_dir: &Path,
    shared_dirs: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut shared_ok = Vec::new();
    let mut warnings = Vec::new();
    if shared_dirs.is_empty() {
        return (shared_ok, warnings);
    }
    let Ok(repo_root_canon) = fs::canonicalize(repo_root) else {
        warnings.push("无法规范化主仓库根目录，已跳过共享大目录物化".into());
        return (shared_ok, warnings);
    };

    let mut seen = HashSet::new();
    for raw in shared_dirs {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
            continue;
        }
        let rel = match validate_safe_relative_path(trimmed) {
            Ok(p) => p,
            Err(err) => {
                warnings.push(format!("共享目录 `{trimmed}` 已跳过：{err}"));
                continue;
            }
        };
        let src = repo_root.join(&rel);
        if !src.exists() {
            warnings.push(format!("共享目录 `{trimmed}` 在主目录不存在，已跳过"));
            continue;
        }
        if !src.is_dir() {
            warnings.push(format!("共享路径 `{trimmed}` 不是目录，已跳过"));
            continue;
        }
        let src_canon = match ensure_within_repo_root(&repo_root_canon, &src) {
            Ok(p) => p,
            Err(err) => {
                warnings.push(format!("共享目录 `{trimmed}` 已被拦截：{err}"));
                continue;
            }
        };
        if !is_git_ignored(repo_root, &rel) {
            warnings.push(format!(
                "共享目录 `{trimmed}` 未被 .gitignore 忽略，为防多工作树源码串写已跳过"
            ));
            continue;
        }

        let dst = wt_dir.join(&rel);
        if fs::symlink_metadata(&dst).is_ok() {
            warnings.push(format!("目标工作树已存在 `{trimmed}`，已跳过覆盖"));
            continue;
        }
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                warnings.push(format!("无法为共享目录 `{trimmed}` 创建父目录: {e}"));
                continue;
            }
        }

        match materialize_single_shared_dir(&src_canon, &dst) {
            Ok(()) => shared_ok.push(path_to_slash_string(&rel)),
            Err(err) => warnings.push(format!("共享目录 `{trimmed}` 物化失败: {err}")),
        }
    }
    (shared_ok, warnings)
}

fn materialize_single_shared_dir(src_canon: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // macOS 优先尝试 APFS 写时复制克隆（零额外空间且各工作树可独立写入）
        let cp_res = hidden_command("cp")
            .args(["-cR"])
            .arg(src_canon)
            .arg(dst)
            .output();
        if let Ok(out) = cp_res {
            if out.status.success() {
                return Ok(());
            }
        }
        // 非 APFS 分区或跨卷失败时，先清理残留半成品再回落符号链接
        if fs::symlink_metadata(dst).is_ok() {
            let _ = fs::remove_dir_all(dst);
            let _ = fs::remove_file(dst);
        }
        std::os::unix::fs::symlink(src_canon, dst)
            .map_err(|e| format!("APFS 克隆失败且回落软链失败: {e}"))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::os::unix::fs::symlink(src_canon, dst).map_err(|e| format!("创建符号链接失败: {e}"))
    }

    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(src_canon, dst).is_ok() {
            return Ok(());
        }
        // Windows 非开发者模式无符号链接权限时回落 NTFS 目录联接（junction）
        let out = hidden_command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dst)
            .arg(src_canon)
            .output()
            .map_err(|e| format!("执行 mklink /J 失败: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "创建目录联接失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

/// 解析仓库根目录 `.worktreeinclude` 文件中的规则行（跳过空行与 `#` 注释）。
pub fn parse_worktree_include_file(repo_root: &Path) -> Vec<String> {
    let include_path = repo_root.join(".worktreeinclude");
    let Ok(raw) = fs::read_to_string(&include_path) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToString::to_string)
        .collect()
}

/// 校验 `.worktreeinclude` 或 `copy_paths` 中的单条规则（允许基础 glob `*`、`?`、`**`，禁止越界与 `.git`）。
fn validate_safe_copy_pattern(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("拷贝规则不能为空".into());
    }
    if trimmed.contains('\0') {
        return Err("拷贝规则包含非法空字节".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!("禁止使用绝对路径规则: `{trimmed}`"));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("禁止使用带盘符的路径规则: `{trimmed}`"));
    }
    let norm = trimmed.replace('\\', "/");
    let mut clean_segs = Vec::new();
    for seg in norm.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!("禁止包含上级目录跳转 `..`: `{trimmed}`"));
        }
        if seg.eq_ignore_ascii_case(".git") {
            return Err(format!("禁止拷贝 `.git` 目录内容: `{trimmed}`"));
        }
        clean_segs.push(seg);
    }
    if clean_segs.is_empty() {
        return Err(format!("规则不能为空或指向根目录: `{trimmed}`"));
    }
    Ok(clean_segs.join("/"))
}

/// 判断规则是否包含 glob 通配符。
fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// 单路径段通配符匹配（支持 `*` 与 `?`）。
fn glob_match_segment(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// 多段路径 glob 匹配（支持 `*`、`?`、`**` 跨层级匹配）。
fn glob_match_path(pattern: &str, rel_path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    glob_match_segments(&pat_segs, &path_segs)
}

fn glob_match_segments(pat: &[&str], path: &[&str]) -> bool {
    if pat.is_empty() {
        return path.is_empty();
    }
    if pat[0] == "**" {
        if glob_match_segments(&pat[1..], path) {
            return true;
        }
        return !path.is_empty() && glob_match_segments(pat, &path[1..]);
    }
    if path.is_empty() {
        return false;
    }
    glob_match_segment(pat[0], path[0]) && glob_match_segments(&pat[1..], &path[1..])
}

/// 按规则拷贝 `.worktreeinclude` 与项目 `copy_paths` 中的未跟踪/忽略文件到新建 Worktree：
/// - 自动叠加并去重；
/// - 严格拦截绝对路径、`..`、`.git` 与软链逃逸；
/// - 自动排除已被 Git 跟踪的文件（`git ls-files`）；
/// - 目标已存在时不覆盖。
pub fn copy_worktree_includes(
    repo_root: &Path,
    wt_dir: &Path,
    copy_paths: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut rules = parse_worktree_include_file(repo_root);
    for p in copy_paths {
        let t = p.trim();
        if !t.is_empty() {
            rules.push(t.to_string());
        }
    }

    // 保序去重
    let mut dedup_rules = Vec::new();
    let mut seen_rule = HashSet::new();
    for r in rules {
        if seen_rule.insert(r.clone()) {
            dedup_rules.push(r);
        }
    }
    if dedup_rules.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut copied_files = Vec::new();
    let mut copied_set = HashSet::new();
    let mut warnings = Vec::new();

    let Ok(repo_root_canon) = fs::canonicalize(repo_root) else {
        warnings.push("无法规范化主仓库根目录，已跳过附加文件拷贝".into());
        return (copied_files, warnings);
    };
    let tracked_files = load_git_tracked_files(repo_root);

    for raw_rule in dedup_rules {
        let safe_pattern = match validate_safe_copy_pattern(&raw_rule) {
            Ok(p) => p,
            Err(err) => {
                warnings.push(format!("拷贝规则 `{raw_rule}` 已被拦截：{err}"));
                continue;
            }
        };

        let mut matched_rel_paths: Vec<PathBuf> = Vec::new();
        if !is_glob_pattern(&safe_pattern) {
            let rel = PathBuf::from(&safe_pattern);
            let src = repo_root.join(&rel);
            if fs::symlink_metadata(&src).is_ok() {
                matched_rel_paths.push(rel);
            }
        } else {
            collect_glob_matches(
                repo_root,
                &repo_root_canon,
                &safe_pattern,
                &mut matched_rel_paths,
                &mut warnings,
            );
        }

        for rel in matched_rel_paths {
            let src = repo_root.join(&rel);
            // 先执行安全校验（防软链逃逸）
            let src_canon = match ensure_within_repo_root(&repo_root_canon, &src) {
                Ok(c) => c,
                Err(err) => {
                    warnings.push(format!("路径 `{}` 已被拦截：{err}", path_to_slash_string(&rel)));
                    continue;
                }
            };
            if src_canon.is_file() {
                copy_single_untracked_file(
                    &src_canon,
                    &rel,
                    wt_dir,
                    &tracked_files,
                    &mut copied_set,
                    &mut copied_files,
                    &mut warnings,
                );
            } else if src_canon.is_dir() {
                copy_untracked_dir_recursive(
                    repo_root,
                    &repo_root_canon,
                    &rel,
                    wt_dir,
                    &tracked_files,
                    &mut copied_set,
                    &mut copied_files,
                    &mut warnings,
                );
            }
        }
    }

    (copied_files, warnings)
}

fn copy_single_untracked_file(
    src_canon: &Path,
    rel: &Path,
    wt_dir: &Path,
    tracked_files: &HashSet<String>,
    copied_set: &mut HashSet<String>,
    copied_files: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    let rel_key = path_to_slash_string(rel);
    if tracked_files.contains(&rel_key) {
        return;
    }
    if copied_set.contains(&rel_key) {
        return;
    }
    let dst = wt_dir.join(rel);
    if fs::symlink_metadata(&dst).is_ok() {
        return;
    }
    if let Some(parent) = dst.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            warnings.push(format!("无法为 `{rel_key}` 创建父目录: {e}"));
            return;
        }
    }
    match fs::copy(src_canon, &dst) {
        Ok(_) => {
            copied_set.insert(rel_key.clone());
            copied_files.push(rel_key);
        }
        Err(e) => warnings.push(format!("拷贝文件 `{rel_key}` 失败: {e}")),
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_untracked_dir_recursive(
    repo_root: &Path,
    repo_root_canon: &Path,
    rel_dir: &Path,
    wt_dir: &Path,
    tracked_files: &HashSet<String>,
    copied_set: &mut HashSet<String>,
    copied_files: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    let mut stack = vec![rel_dir.to_path_buf()];
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    while let Some(cur_rel) = stack.pop() {
        let abs = repo_root.join(&cur_rel);
        let Ok(canon_dir) = ensure_within_repo_root(repo_root_canon, &abs) else {
            warnings.push(format!(
                "目录 `{}` 指向仓库外部，已拦截",
                path_to_slash_string(&cur_rel)
            ));
            continue;
        };
        if !visited_dirs.insert(canon_dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&abs) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.eq_ignore_ascii_case(".git") {
                continue;
            }
            let child_rel = cur_rel.join(&name);
            let child_abs = repo_root.join(&child_rel);
            let child_canon = match ensure_within_repo_root(repo_root_canon, &child_abs) {
                Ok(c) => c,
                Err(err) => {
                    warnings.push(format!(
                        "路径 `{}` 已被拦截：{err}",
                        path_to_slash_string(&child_rel)
                    ));
                    continue;
                }
            };
            if child_canon.is_dir() {
                stack.push(child_rel);
            } else if child_canon.is_file() {
                copy_single_untracked_file(
                    &child_canon,
                    &child_rel,
                    wt_dir,
                    tracked_files,
                    copied_set,
                    copied_files,
                    warnings,
                );
            }
        }
    }
}

fn collect_glob_matches(
    repo_root: &Path,
    repo_root_canon: &Path,
    pattern: &str,
    out: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
) {
    let segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return;
    }

    if !segs.contains(&"**") {
        // 无 `**` 时按路径段精准逐层展开，避免扫描无关大目录
        let mut current_dirs: Vec<PathBuf> = vec![PathBuf::new()];
        for (idx, seg) in segs.iter().enumerate() {
            let is_last = idx + 1 == segs.len();
            let mut next_level = Vec::new();
            for rel_parent in current_dirs {
                let abs_parent = if rel_parent.as_os_str().is_empty() {
                    repo_root.to_path_buf()
                } else {
                    repo_root.join(&rel_parent)
                };
                if !is_glob_pattern(seg) {
                    let candidate_rel = rel_parent.join(seg);
                    let candidate_abs = repo_root.join(&candidate_rel);
                    if fs::symlink_metadata(&candidate_abs).is_ok() {
                        if is_last {
                            out.push(candidate_rel);
                        } else if candidate_abs.is_dir() {
                            next_level.push(candidate_rel);
                        }
                    }
                } else if let Ok(entries) = fs::read_dir(&abs_parent) {
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        let name_str = name.to_string_lossy();
                        if name_str.eq_ignore_ascii_case(".git") {
                            continue;
                        }
                        if glob_match_segment(seg, &name_str) {
                            let candidate_rel = rel_parent.join(&name);
                            let candidate_abs = repo_root.join(&candidate_rel);
                            if is_last {
                                out.push(candidate_rel);
                            } else if candidate_abs.is_dir() {
                                next_level.push(candidate_rel);
                            }
                        }
                    }
                }
            }
            current_dirs = next_level;
            if current_dirs.is_empty() {
                break;
            }
        }
        return;
    }

    // 含 `**` 时先推进静态前缀目录，再做有上限的安全递归扫描
    let mut prefix = PathBuf::new();
    for seg in &segs {
        if *seg == "**" || is_glob_pattern(seg) {
            break;
        }
        prefix.push(seg);
    }
    let start_abs = if prefix.as_os_str().is_empty() {
        repo_root.to_path_buf()
    } else {
        repo_root.join(&prefix)
    };
    if !start_abs.is_dir() {
        return;
    }

    let allow_node_modules = pattern.contains("node_modules");
    let allow_target = pattern.contains("target");
    let mut stack = vec![prefix];
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut walked = 0usize;

    while let Some(cur_rel) = stack.pop() {
        let abs_dir = if cur_rel.as_os_str().is_empty() {
            repo_root.to_path_buf()
        } else {
            repo_root.join(&cur_rel)
        };
        let canon_dir = if cur_rel.as_os_str().is_empty() {
            repo_root_canon.to_path_buf()
        } else {
            match ensure_within_repo_root(repo_root_canon, &abs_dir) {
                Ok(c) => c,
                Err(_) => continue,
            }
        };
        if !visited_dirs.insert(canon_dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&abs_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            walked += 1;
            if walked > MAX_GLOB_WALK_ENTRIES {
                warnings.push(format!("拷贝规则 `{pattern}` 扫描文件过多，已截断扫描"));
                return;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.eq_ignore_ascii_case(".git") || name_str == ".zeroflow" {
                continue;
            }
            if name_str == "node_modules" && !allow_node_modules {
                continue;
            }
            if name_str == "target" && !allow_target {
                continue;
            }
            let child_rel = if cur_rel.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                cur_rel.join(&name)
            };
            let child_slash = path_to_slash_string(&child_rel);
            let child_abs = repo_root.join(&child_rel);
            let is_dir = fs::symlink_metadata(&child_abs)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if glob_match_path(pattern, &child_slash) {
                out.push(child_rel.clone());
            }
            if is_dir {
                stack.push(child_rel);
            }
        }
    }
}

// ============================================================================
// 异步 Setup 执行器与 WorktreeSetupHub
// ============================================================================

/// UTF-8 安全地向日志缓冲尾部追加文本，并确保总字节数不超过 `max_bytes`。
pub fn append_log_tail(buf: &mut String, chunk: &str, max_bytes: usize) {
    if chunk.is_empty() || max_bytes == 0 {
        return;
    }
    buf.push_str(chunk);
    if buf.len() > max_bytes {
        let mut cut = buf.len() - max_bytes;
        while cut < buf.len() && !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

#[cfg(unix)]
extern "C" {
    #[link_name = "setsid"]
    fn libc_setsid() -> i32;
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// 跨平台配置异步子进程隔离（Unix 独立进程组，Windows 禁止弹出控制台窗口）。
fn configure_setup_command(cmd: &mut tokio::process::Command) {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            if libc_setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    #[cfg(windows)]
    cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW);
}

/// 跨平台回收异步 Setup 子进程树，防止超时后子进程孤儿滞留或锁住目录。
async fn kill_setup_process_tree(child: &mut tokio::process::Child) {
    let Some(pid) = child.id() else {
        let _ = child.wait().await;
        return;
    };
    #[cfg(unix)]
    {
        if let Some(pgid) = i32::try_from(pid).ok().filter(|&p| p > 1).map(|p| -p) {
            unsafe {
                let _ = libc_kill(pgid, 15);
            }
            if tokio::time::timeout(Duration::from_millis(800), child.wait())
                .await
                .is_err()
            {
                unsafe {
                    let _ = libc_kill(pgid, 9);
                }
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(400), child.wait()).await;
            }
            return;
        }
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(400), child.wait()).await;
    }
    #[cfg(windows)]
    {
        let mut killer = tokio::process::Command::new("taskkill");
        killer
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(zf_vault::proc::CREATE_NO_WINDOW);
        let _ = tokio::time::timeout(Duration::from_secs(3), killer.status()).await;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(400), child.wait()).await;
    }
}

/// 向前端广播 `zeroflow://worktree-setup-updated` 事件。
pub fn broadcast_setup_state(
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    state: &WorktreeSetupState,
) {
    let _ = event_tx.send(WorkbenchEvent {
        event: EVENT_WORKTREE_SETUP_UPDATED.to_string(),
        payload: serde_json::to_value(state).unwrap_or_default(),
    });
}

/// 管理全部 Worktree 的异步 Setup 初始化任务与尾部日志状态。
#[derive(Clone, Default)]
pub struct WorktreeSetupHub {
    states: Arc<std::sync::Mutex<HashMap<String, WorktreeSetupState>>>,
    running: Arc<std::sync::Mutex<HashMap<String, (u64, tokio::task::JoinHandle<()>)>>>,
    seq: Arc<AtomicU64>,
}

impl WorktreeSetupHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 读取指定 Worktree 的 Setup 状态与尾部日志；无记录时返回 `Idle`。
    pub fn get_state(&self, worktree_path: &Path) -> WorktreeSetupState {
        let key = normalize_worktree_path_key(worktree_path);
        let guard = self.states.lock().unwrap();
        guard.get(&key).cloned().unwrap_or(WorktreeSetupState {
            worktree_path: key,
            state: WorktreeSetupStatus::Idle,
            command: None,
            log_tail: String::new(),
            error: None,
            started_at_ms: None,
            finished_at_ms: None,
        })
    }

    /// 按字符串路径查询 Setup 状态。
    pub fn get_state_by_str(&self, worktree_path: &str) -> WorktreeSetupState {
        self.get_state(Path::new(worktree_path))
    }

    /// 将当前 Setup 状态映射为对应的 `WorktreeState`（`Idle` 返回 `None`）。
    pub fn get_worktree_state_override(&self, worktree_path: &Path) -> Option<WorktreeState> {
        let st = self.get_state(worktree_path);
        match st.state {
            WorktreeSetupStatus::Idle => None,
            WorktreeSetupStatus::Preparing => Some(WorktreeState::Preparing),
            WorktreeSetupStatus::Ready => Some(WorktreeState::Ready),
            WorktreeSetupStatus::SetupFailed => Some(WorktreeState::SetupFailed),
        }
    }

    /// 返回当前全部非 Idle 状态的快照（按规范路径映射为 `WorktreeState`）。
    pub fn snapshot_worktree_states(&self) -> HashMap<String, WorktreeState> {
        let guard = self.states.lock().unwrap();
        let mut out = HashMap::new();
        for (k, st) in guard.iter() {
            let mapped = match st.state {
                WorktreeSetupStatus::Idle => continue,
                WorktreeSetupStatus::Preparing => WorktreeState::Preparing,
                WorktreeSetupStatus::Ready => WorktreeState::Ready,
                WorktreeSetupStatus::SetupFailed => WorktreeState::SetupFailed,
            };
            out.insert(k.clone(), mapped);
        }
        out
    }

    /// 取消指定 Worktree 正在运行的 Setup 任务（用于安全删除前解除目录占用）。
    pub fn cancel(&self, worktree_path: &Path) {
        let key = normalize_worktree_path_key(worktree_path);
        if let Some((_, handle)) = self.running.lock().unwrap().remove(&key) {
            handle.abort();
        }
    }

    /// 清除指定 Worktree 的 Setup 缓存并取消运行中的任务。
    pub fn remove_state(&self, worktree_path: &Path) {
        let key = normalize_worktree_path_key(worktree_path);
        if let Some((_, handle)) = self.running.lock().unwrap().remove(&key) {
            handle.abort();
        }
        self.states.lock().unwrap().remove(&key);
    }

    /// 在后台异步执行 Setup 命令，保留尾部 64 KiB 日志、支持超时取消并通过 `on_update` 实时推送状态。
    pub fn spawn_setup<F>(
        &self,
        worktree_dir: PathBuf,
        command: String,
        timeout_secs: u64,
        on_update: F,
    ) -> WorktreeSetupState
    where
        F: Fn(WorktreeSetupState) + Send + Sync + 'static,
    {
        let key = normalize_worktree_path_key(&worktree_dir);
        let run_seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let initial = WorktreeSetupState {
            worktree_path: key.clone(),
            state: WorktreeSetupStatus::Preparing,
            command: Some(command.clone()),
            log_tail: String::new(),
            error: None,
            started_at_ms: Some(Utc::now().timestamp_millis()),
            finished_at_ms: None,
        };

        // 若同一目录有旧任务在跑，先中止旧任务
        if let Some((_, prev)) = self.running.lock().unwrap().remove(&key) {
            prev.abort();
        }
        self.states
            .lock()
            .unwrap()
            .insert(key.clone(), initial.clone());

        let callback = Arc::new(on_update);
        callback(initial.clone());

        let states = Arc::clone(&self.states);
        let running = Arc::clone(&self.running);
        let key_task = key.clone();
        let effective_timeout = Duration::from_secs(timeout_secs.max(1));

        let handle = tokio::spawn(async move {
            let mut cmd = {
                #[cfg(windows)]
                {
                    let mut c = tokio::process::Command::new("cmd");
                    c.args(["/C", &command]);
                    c
                }
                #[cfg(not(windows))]
                {
                    let mut c = tokio::process::Command::new("sh");
                    c.args(["-lc", &command]);
                    c
                }
            };
            cmd.current_dir(&worktree_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            configure_setup_command(&mut cmd);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let final_state = {
                        let mut map = states.lock().unwrap();
                        let entry = map.entry(key_task.clone()).or_insert_with(|| {
                            WorktreeSetupState {
                                worktree_path: key_task.clone(),
                                ..Default::default()
                            }
                        });
                        entry.state = WorktreeSetupStatus::SetupFailed;
                        entry.error = Some(format!("无法启动 Setup 命令: {e}"));
                        entry.finished_at_ms = Some(Utc::now().timestamp_millis());
                        entry.clone()
                    };
                    callback(final_state);
                    cleanup_running_entry(&running, &key_task, run_seq);
                    return;
                }
            };

            let (tx, mut rx) = mpsc::channel::<String>(64);
            if let Some(stdout) = child.stdout.take() {
                let tx_out = tx.clone();
                tokio::spawn(async move {
                    stream_reader_to_channel(stdout, tx_out).await;
                });
            }
            if let Some(stderr) = child.stderr.take() {
                let tx_err = tx.clone();
                tokio::spawn(async move {
                    stream_reader_to_channel(stderr, tx_err).await;
                });
            }
            drop(tx);

            let deadline = tokio::time::sleep(effective_timeout);
            tokio::pin!(deadline);

            let mut last_broadcast = Instant::now();
            let mut timed_out = false;
            let mut exit_result: Option<std::io::Result<std::process::ExitStatus>> = None;

            loop {
                tokio::select! {
                    biased;
                    _ = &mut deadline => {
                        timed_out = true;
                        kill_setup_process_tree(&mut child).await;
                        break;
                    }
                    chunk = rx.recv() => {
                        match chunk {
                            Some(text) => {
                                let snap = {
                                    let mut map = states.lock().unwrap();
                                    let entry = map.entry(key_task.clone()).or_insert_with(|| {
                                        WorktreeSetupState {
                                            worktree_path: key_task.clone(),
                                            ..Default::default()
                                        }
                                    });
                                    append_log_tail(&mut entry.log_tail, &text, WORKTREE_SETUP_LOG_MAX_BYTES);
                                    entry.clone()
                                };
                                if last_broadcast.elapsed() >= Duration::from_millis(SETUP_BROADCAST_INTERVAL_MS) {
                                    last_broadcast = Instant::now();
                                    callback(snap);
                                }
                            }
                            None => {
                                // 输出管道均关闭，等待进程退出
                                exit_result = Some(child.wait().await);
                                break;
                            }
                        }
                    }
                    status = child.wait() => {
                        exit_result = Some(status);
                        // 排空短暂缓冲的剩余日志
                        let drain_deadline = tokio::time::sleep(Duration::from_millis(120));
                        tokio::pin!(drain_deadline);
                        loop {
                            tokio::select! {
                                _ = &mut drain_deadline => break,
                                rest = rx.recv() => {
                                    match rest {
                                        Some(text) => {
                                            let mut map = states.lock().unwrap();
                                            if let Some(entry) = map.get_mut(&key_task) {
                                                append_log_tail(&mut entry.log_tail, &text, WORKTREE_SETUP_LOG_MAX_BYTES);
                                            }
                                        }
                                        None => break,
                                    }
                                }
                            }
                        }
                        break;
                    }
                }
            }

            let final_state = {
                let mut map = states.lock().unwrap();
                let entry = map.entry(key_task.clone()).or_insert_with(|| WorktreeSetupState {
                    worktree_path: key_task.clone(),
                    ..Default::default()
                });
                entry.finished_at_ms = Some(Utc::now().timestamp_millis());
                if timed_out {
                    entry.state = WorktreeSetupStatus::SetupFailed;
                    entry.error = Some(format!("Setup 命令执行超时（{} 秒）", timeout_secs.max(1)));
                } else {
                    match exit_result {
                        Some(Ok(st)) if st.success() => {
                            entry.state = WorktreeSetupStatus::Ready;
                            entry.error = None;
                        }
                        Some(Ok(st)) => {
                            entry.state = WorktreeSetupStatus::SetupFailed;
                            entry.error = Some(format!(
                                "Setup 命令执行失败（退出码 {}）",
                                st.code()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "信号中止".into())
                            ));
                        }
                        Some(Err(e)) => {
                            entry.state = WorktreeSetupStatus::SetupFailed;
                            entry.error = Some(format!("等待 Setup 进程失败: {e}"));
                        }
                        None => {
                            entry.state = WorktreeSetupStatus::SetupFailed;
                            entry.error = Some("Setup 进程异常中断".into());
                        }
                    }
                }
                entry.clone()
            };

            callback(final_state);
            cleanup_running_entry(&running, &key_task, run_seq);
        });

        self.running
            .lock()
            .unwrap()
            .insert(key, (run_seq, handle));

        initial
    }
}

fn cleanup_running_entry(
    running: &Arc<std::sync::Mutex<HashMap<String, (u64, tokio::task::JoinHandle<()>)>>>,
    key: &str,
    expected_seq: u64,
) {
    let mut map = running.lock().unwrap();
    if map.get(key).is_some_and(|(seq, _)| *seq == expected_seq) {
        map.remove(key);
    }
}

async fn stream_reader_to_channel<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    tx: mpsc::Sender<String>,
) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        if tx.send(text).await.is_err() {
            break;
        }
    }
}

// ============================================================================
// Worktree 创建、列表查询、删除前体检、安全删除与文件管理器打开
// ============================================================================

/// `create_worktree_on_disk` 的参数包。
#[derive(Debug, Clone)]
pub struct CreateWorktreeParams<'a> {
    pub workspace_id: &'a str,
    pub workspace_name: &'a str,
    pub repo_root: &'a Path,
    pub effective_root: &'a Path,
    pub config: &'a WorkspaceWorktreeConfig,
    pub spec: &'a WorktreeCreateSpec,
}

/// 磁盘上创建并物化完成后的工作树产物（供上层服务决定是否拉起异步 Setup 并组装 `WorktreeCreateResult`）。
#[derive(Debug, Clone)]
pub struct CreatedWorktreeArtifacts {
    pub worktree: WorktreeInfo,
    pub copied_files: Vec<String>,
    pub shared_dirs: Vec<String>,
    pub warnings: Vec<String>,
    pub setup_command: Option<String>,
    pub setup_timeout_secs: u64,
}

/// 在磁盘上创建 Worktree 并完成 `shared_directories` 物化与 `.worktreeinclude` / `copy_paths` 安全拷贝。
pub fn create_worktree_on_disk(
    params: CreateWorktreeParams<'_>,
) -> Result<CreatedWorktreeArtifacts, String> {
    let snapshot = list_workspace_branches(
        params.repo_root,
        params.config.default_base_branch.as_deref(),
    )?;
    if !snapshot.is_git_repo {
        return Err("当前项目目录不是有效的 Git 仓库，无法创建 Worktree".into());
    }
    if snapshot.head_oid.is_empty() {
        return Err("当前 Git 仓库尚无任何提交记录，请先完成首次提交后再创建 Worktree".into());
    }

    let explicit_base = params
        .spec
        .base_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let base_ref = explicit_base
        .map(ToString::to_string)
        .or_else(|| {
            params
                .config
                .default_base_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && git_rev_exists(params.repo_root, s))
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| snapshot.default_base.clone());

    if !git_rev_exists(params.repo_root, &base_ref) {
        return Err(format!("基准分支或引用 `{base_ref}` 不存在"));
    }

    let project_slug = sanitize_project_slug(params.workspace_name, params.workspace_id);
    let explicit_branch = params
        .spec
        .branch_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    enum AddMode {
        CreateNew { branch: String, track_remote: bool },
        CheckoutExistingLocal { branch: String },
    }

    let (add_mode, target_dir) = if let Some(raw_branch) = explicit_branch {
        let clean = sanitize_branch_name(raw_branch)?;
        if git_local_branch_exists(params.repo_root, &clean) {
            // 若该本地分支已被其他 Worktree 检出则拒绝重复检出
            if let Some(occupied) = snapshot
                .local_branches
                .iter()
                .find(|b| b.name == clean)
                .and_then(|b| b.checked_out_in_worktree.as_ref())
            {
                return Err(format!(
                    "本地分支 `{clean}` 已在工作树 `{occupied}` 中检出，请直接复用或更换分支名"
                ));
            }
            if let Some(user_base) = explicit_base {
                if user_base != clean {
                    return Err(format!(
                        "本地分支 `{clean}` 已存在，无法再基于 `{user_base}` 新建同名分支"
                    ));
                }
            }
            let dir = allocate_unique_worktree_dir(params.effective_root, &project_slug, &clean)?;
            (AddMode::CheckoutExistingLocal { branch: clean }, dir)
        } else {
            let dir = allocate_unique_worktree_dir(params.effective_root, &project_slug, &clean)?;
            let track_remote = git_remote_ref_exists(params.repo_root, &base_ref);
            (
                AddMode::CreateNew {
                    branch: clean,
                    track_remote,
                },
                dir,
            )
        }
    } else {
        let candidate = fill_branch_template(
            &params.config.branch_template,
            params.spec.hint_text.as_deref(),
            None,
            None,
        );
        let (unique_branch, dir) = resolve_unique_branch_and_dir(
            params.repo_root,
            params.effective_root,
            &project_slug,
            &candidate,
        )?;
        let track_remote = git_remote_ref_exists(params.repo_root, &base_ref);
        (
            AddMode::CreateNew {
                branch: unique_branch,
                track_remote,
            },
            dir,
        )
    };

    if let Some(parent) = target_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建 Worktree 根目录 `{}`: {e}", parent.display()))?;
    }

    let final_branch = match &add_mode {
        AddMode::CreateNew {
            branch,
            track_remote,
        } => {
            let mut cmd = hidden_command("git");
            cmd.arg("-C").arg(params.repo_root).args(["worktree", "add"]);
            if *track_remote {
                cmd.arg("--track");
            }
            cmd.args(["-b", branch]).arg(&target_dir).arg(&base_ref);
            let out = cmd
                .output()
                .map_err(|e| format!("执行 git worktree add 失败: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "创建 Worktree 失败: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            branch.clone()
        }
        AddMode::CheckoutExistingLocal { branch } => {
            let out = hidden_command("git")
                .arg("-C")
                .arg(params.repo_root)
                .args(["worktree", "add"])
                .arg(&target_dir)
                .arg(branch)
                .output()
                .map_err(|e| format!("执行 git worktree add 失败: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "检出已有分支 `{branch}` 到 Worktree 失败: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            branch.clone()
        }
    };

    let canon_wt_str = normalize_worktree_path_key(&target_dir);
    let canon_wt_path = Path::new(&canon_wt_str);

    // 1. 物化共享大目录
    let (shared_dirs, mut warnings) = materialize_shared_directories(
        params.repo_root,
        canon_wt_path,
        &params.config.shared_directories,
    );

    // 2. 拷贝 .worktreeinclude 与项目 copy_paths 中的未跟踪/忽略文件
    let (copied_files, copy_warnings) =
        copy_worktree_includes(params.repo_root, canon_wt_path, &params.config.copy_paths);
    warnings.extend(copy_warnings);

    // 3. 收集新建 Worktree 的实时 Git 元信息
    let head_oid = hidden_command("git")
        .arg("-C")
        .arg(canon_wt_path)
        .args(["rev-parse", "--short=10", "HEAD"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    let (dirty_files_count, dirty_preview, has_conflict) =
        git_probe_dirty_status(canon_wt_path, 10);
    let (ahead_commits, unpushed_commits, merged_into_base) = git_probe_branch_progress(
        params.repo_root,
        &final_branch,
        true,
        &head_oid,
        &base_ref,
        false,
    );

    let should_run_setup = params.spec.run_setup.unwrap_or(true);
    let setup_command = if should_run_setup {
        params
            .config
            .setup_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };
    let setup_state = if setup_command.is_some() {
        Some(WorktreeState::Preparing)
    } else {
        Some(WorktreeState::Ready)
    };
    let (flow_id, task_key) = parse_legacy_branch_flow_task(&final_branch);

    let worktree = WorktreeInfo {
        workspace_id: params.workspace_id.to_string(),
        path: canon_wt_str,
        branch: final_branch,
        head_oid,
        is_main: false,
        is_zeroflow: true,
        flow_id,
        task_key,
        dirty_files_count,
        dirty_preview,
        ahead_commits,
        has_conflict,
        workspace_name: params.workspace_name.to_string(),
        base_branch: base_ref,
        unpushed_commits,
        merged_into_base,
        bound_sessions: Vec::new(),
        setup_state,
    };

    Ok(CreatedWorktreeArtifacts {
        worktree,
        copied_files,
        shared_dirs,
        warnings,
        setup_command,
        setup_timeout_secs: params.config.setup_timeout_secs.max(1),
    })
}

/// 列出仓库 Worktree 列表的可选上下文参数。
#[derive(Debug, Clone)]
pub struct ListRepoWorktreesOptions<'a> {
    pub workspace_id: &'a str,
    pub workspace_name: &'a str,
    pub repo_root: &'a Path,
    pub effective_root: &'a Path,
    pub default_base_branch: Option<&'a str>,
    pub include_external: bool,
    pub bound_sessions_by_path: HashMap<String, Vec<WorktreeBoundSession>>,
    pub recorded_base_by_path: HashMap<String, String>,
    pub setup_state_by_path: HashMap<String, WorktreeState>,
}

/// 列出指定 Git 仓库下的 Worktree 列表（兼容集中托管目录、历史 `.zeroflow/worktrees` 与外部 Worktree）。
pub fn list_repo_worktrees(opts: ListRepoWorktreesOptions<'_>) -> Result<Vec<WorktreeInfo>, String> {
    if !opts.repo_root.exists() || !git_is_repo(opts.repo_root) {
        return Ok(Vec::new());
    }
    let parsed = git_list_porcelain_worktrees(opts.repo_root)?;
    if parsed.is_empty() {
        return Ok(Vec::new());
    }

    let main_branch = parsed
        .first()
        .map(|w| w.branch.clone())
        .filter(|b| !b.is_empty() && b != "(detached)")
        .unwrap_or_else(|| "main".to_string());

    let default_base = opts
        .default_base_branch
        .map(str::trim)
        .filter(|s| !s.is_empty() && git_rev_exists(opts.repo_root, s))
        .map(ToString::to_string)
        .unwrap_or_else(|| main_branch.clone());

    let mut out = Vec::new();
    for (idx, item) in parsed.into_iter().enumerate() {
        let is_main = idx == 0;
        let wt_path = PathBuf::from(&item.path);
        let norm_key = normalize_worktree_path_key(&wt_path);
        let is_zeroflow = !is_main
            && is_zeroflow_managed_worktree(
                &wt_path,
                &item.branch,
                opts.repo_root,
                opts.effective_root,
            );
        if !opts.include_external && !is_main && !is_zeroflow {
            continue;
        }

        let base_branch = opts
            .recorded_base_by_path
            .get(&norm_key)
            .filter(|b| !b.trim().is_empty() && git_rev_exists(opts.repo_root, b))
            .cloned()
            .unwrap_or_else(|| default_base.clone());

        let branch_exists = !item.detached
            && !item.branch.is_empty()
            && item.branch != "(detached)"
            && git_local_branch_exists(opts.repo_root, &item.branch);

        let (dirty_files_count, dirty_preview, has_conflict) =
            git_probe_dirty_status(&wt_path, 10);
        let (ahead_commits, unpushed_commits, merged_into_base) = git_probe_branch_progress(
            opts.repo_root,
            &item.branch,
            branch_exists,
            &item.head_oid,
            &base_branch,
            is_main,
        );

        let bound_sessions = opts
            .bound_sessions_by_path
            .get(&norm_key)
            .cloned()
            .unwrap_or_default();

        let (legacy_flow, legacy_task) = parse_legacy_branch_flow_task(&item.branch);
        let flow_id = bound_sessions
            .first()
            .map(|s| s.flow_id.clone())
            .or(legacy_flow);
        let setup_state = if !wt_path.exists() {
            Some(WorktreeState::Missing)
        } else {
            opts.setup_state_by_path.get(&norm_key).copied()
        };

        out.push(WorktreeInfo {
            workspace_id: opts.workspace_id.to_string(),
            path: norm_key,
            branch: item.branch,
            head_oid: item.head_oid,
            is_main,
            is_zeroflow,
            flow_id,
            task_key: legacy_task,
            dirty_files_count,
            dirty_preview,
            ahead_commits,
            has_conflict,
            workspace_name: opts.workspace_name.to_string(),
            base_branch,
            unpushed_commits,
            merged_into_base,
            bound_sessions,
            setup_state,
        });
    }
    Ok(out)
}

/// 删除前全面体检指定 Worktree：
/// 计算未提交改动数与预览、领先提交、未推送提交、是否已合并进基线、冲突态、`at_stake` 风险判定，
/// 并合并外部传入的 `bound_sessions` 与 `open_terminals_count`。
#[allow(clippy::too_many_arguments)]
pub fn inspect_worktree_on_disk(
    workspace_id: &str,
    repo_root: &Path,
    effective_root: &Path,
    worktree_path: &str,
    recorded_branch: Option<&str>,
    recorded_base_branch: Option<&str>,
    bound_sessions: Vec<WorktreeBoundSession>,
    open_terminals_count: usize,
) -> Result<WorktreeInspection, String> {
    if !git_is_repo(repo_root) {
        return Err("当前项目目录不是有效的 Git 仓库".into());
    }

    let wt_path = PathBuf::from(worktree_path.trim());
    let norm_path = normalize_worktree_path_key(&wt_path);
    let porcelain = git_list_porcelain_worktrees(repo_root)?;

    let main_branch = porcelain
        .first()
        .map(|w| w.branch.clone())
        .filter(|b| !b.is_empty() && b != "(detached)")
        .unwrap_or_else(|| "main".to_string());

    let matched_idx_item = porcelain
        .iter()
        .enumerate()
        .find(|(_, w)| worktree_paths_equal(Path::new(&w.path), &wt_path));

    let is_main = matched_idx_item.is_some_and(|(idx, _)| idx == 0)
        || worktree_paths_equal(&wt_path, repo_root);

    let exists = wt_path.exists();

    let branch = matched_idx_item
        .map(|(_, w)| w.branch.clone())
        .filter(|b| !b.is_empty())
        .or_else(|| {
            recorded_branch
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .or_else(|| {
            if exists {
                hidden_command("git")
                    .arg("-C")
                    .arg(&wt_path)
                    .args(["symbolic-ref", "--short", "-q", "HEAD"])
                    .output()
                    .ok()
                    .and_then(|o| {
                        if o.status.success() {
                            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                            if s.is_empty() {
                                None
                            } else {
                                Some(s)
                            }
                        } else {
                            None
                        }
                    })
            } else {
                None
            }
        })
        .unwrap_or_default();

    let branch_exists =
        !branch.is_empty() && branch != "(detached)" && git_local_branch_exists(repo_root, &branch);

    let head_oid = matched_idx_item
        .map(|(_, w)| w.head_oid.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if branch_exists {
                hidden_command("git")
                    .arg("-C")
                    .arg(repo_root)
                    .args(["rev-parse", "--short=10", &format!("refs/heads/{branch}")])
                    .output()
                    .ok()
                    .and_then(|o| {
                        if o.status.success() {
                            Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                        } else {
                            None
                        }
                    })
            } else if exists {
                hidden_command("git")
                    .arg("-C")
                    .arg(&wt_path)
                    .args(["rev-parse", "--short=10", "HEAD"])
                    .output()
                    .ok()
                    .and_then(|o| {
                        if o.status.success() {
                            Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                        } else {
                            None
                        }
                    })
            } else {
                None
            }
        })
        .unwrap_or_default();

    let base_branch = recorded_base_branch
        .map(str::trim)
        .filter(|s| !s.is_empty() && git_rev_exists(repo_root, s))
        .map(ToString::to_string)
        .unwrap_or(main_branch);

    let is_zeroflow =
        !is_main && is_zeroflow_managed_worktree(&wt_path, &branch, repo_root, effective_root);

    let (uncommitted_count, uncommitted_preview, has_conflict) =
        git_probe_dirty_status(&wt_path, 12);

    let (ahead_commits, unpushed_commits, merged_into_base) = git_probe_branch_progress(
        repo_root,
        &branch,
        branch_exists,
        &head_oid,
        &base_branch,
        is_main,
    );

    let at_stake =
        uncommitted_count > 0 || (ahead_commits > 0 && !merged_into_base) || has_conflict;

    Ok(WorktreeInspection {
        workspace_id: workspace_id.to_string(),
        path: norm_path,
        branch,
        base_branch,
        head_oid,
        exists,
        branch_exists,
        is_main,
        is_zeroflow,
        uncommitted_count,
        uncommitted_preview,
        ahead_commits,
        unpushed_commits,
        merged_into_base,
        has_conflict,
        bound_sessions,
        open_terminals_count,
        at_stake,
    })
}

fn shell_quote_path(path: &Path) -> String {
    let raw = path.display().to_string();
    if raw.contains(' ') || raw.contains('"') || raw.contains('\'') {
        format!("\"{}\"", raw.replace('"', "\\\""))
    } else {
        raw
    }
}

/// 安全移除指定 Worktree 目录并按 `branch_action` 处理本地分支：
/// - 严禁删除主仓库目录；
/// - `ForceDelete` 且未合并进基线时，先通过 `git update-ref refs/zeroflow/saved/<ts>-<slug> <head_oid>` 写入恢复保护引用；
/// - `DeleteIfMerged` 仅执行安全的 `git branch -d`，若分支尚未合并则自动保留并置 `branch_preserved = true`。
#[allow(clippy::too_many_arguments)]
pub fn remove_worktree_on_disk(
    workspace_id: &str,
    repo_root: &Path,
    effective_root: &Path,
    worktree_path: &str,
    recorded_branch: Option<&str>,
    recorded_base_branch: Option<&str>,
    branch_action: WorktreeBranchAction,
    force_remove_dir: bool,
    closed_terminals: usize,
) -> Result<WorktreeRemoveResult, String> {
    let insp = inspect_worktree_on_disk(
        workspace_id,
        repo_root,
        effective_root,
        worktree_path,
        recorded_branch,
        recorded_base_branch,
        Vec::new(),
        closed_terminals,
    )?;

    if insp.is_main {
        return Err("严禁删除主仓库根目录 Worktree".into());
    }

    // 第一步：ForceDelete 且未合并时，先行写入保护 ref，确保 30 天内可一键恢复提交
    let mut saved_ref: Option<String> = None;
    let mut recover_command: Option<String> = None;
    if branch_action == WorktreeBranchAction::ForceDelete
        && insp.branch_exists
        && !insp.merged_into_base
    {
        let full_oid = hidden_command("git")
            .arg("-C")
            .arg(repo_root)
            .args([
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", insp.branch),
            ])
            .output()
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| insp.head_oid.clone());

        if !full_oid.is_empty() {
            let ts = Utc::now().format("%Y%m%d%H%M%S");
            let slug = sanitize_slug_segment(&insp.branch, "branch", 36);
            let ref_name = format!("refs/zeroflow/saved/{ts}-{slug}");
            let update = hidden_command("git")
                .arg("-C")
                .arg(repo_root)
                .args(["update-ref", &ref_name, &full_oid])
                .output()
                .map_err(|e| format!("写入分支恢复保护引用失败: {e}"))?;
            if !update.status.success() {
                return Err(format!(
                    "写入分支恢复保护引用失败，已中止强删以防数据丢失: {}",
                    String::from_utf8_lossy(&update.stderr).trim()
                ));
            }
            let short_oid: String = full_oid.chars().take(12).collect();
            let repo_quoted = shell_quote_path(repo_root);
            recover_command = Some(format!(
                "git -C {repo_quoted} branch recovered-{slug} {short_oid}"
            ));
            saved_ref = Some(ref_name);
        }
    }

    // 第二步：移除 Worktree 目录并执行 git worktree prune
    let porcelain = git_list_porcelain_worktrees(repo_root)?;
    let wt_path_obj = PathBuf::from(&insp.path);
    let registered_in_git = porcelain
        .iter()
        .any(|w| worktree_paths_equal(Path::new(&w.path), &wt_path_obj));

    let mut removed_dir = false;
    if insp.exists && registered_in_git {
        let mut cmd = hidden_command("git");
        cmd.arg("-C").arg(repo_root).args(["worktree", "remove"]);
        if force_remove_dir {
            cmd.arg("--force");
        }
        cmd.arg(&insp.path);
        let out = cmd
            .output()
            .map_err(|e| format!("执行 git worktree remove 失败: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if insp.uncommitted_count > 0 && !force_remove_dir {
                format!("工作树包含未提交改动，若确认丢弃请勾选强制移除目录（{stderr}）")
            } else {
                format!("移除工作树目录失败: {stderr}")
            });
        }
        removed_dir = true;
    } else if insp.exists && !registered_in_git {
        // 仅清理位于 ZeroFlow 托管范围内的孤立残留目录
        if is_zeroflow_managed_worktree(&wt_path_obj, &insp.branch, repo_root, effective_root) {
            fs::remove_dir_all(&wt_path_obj)
                .map_err(|e| format!("清理孤立工作树目录失败: {e}"))?;
            removed_dir = true;
        }
    } else if !insp.exists && registered_in_git {
        // 磁盘已被外部移除，prune 会清理 git 记录
        removed_dir = true;
    }

    let _ = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(["worktree", "prune"])
        .output();

    // 若位于集中托管目录下，顺带清理已空的项目父目录（非空时 OS 会安全忽略）
    if is_path_under_dir(&wt_path_obj, effective_root) {
        if let Some(parent) = wt_path_obj.parent() {
            if is_path_under_dir(parent, effective_root) {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    // 第三步：按策略处理本地分支
    let mut deleted_branch = false;
    let mut branch_preserved = false;
    if insp.branch_exists && !insp.branch.is_empty() && insp.branch != "(detached)" {
        match branch_action {
            WorktreeBranchAction::Keep => {
                branch_preserved = true;
            }
            WorktreeBranchAction::DeleteIfMerged => {
                // 严格仅使用安全的 `git branch -d`，未合并时绝不强删，而是自动保留
                let out = hidden_command("git")
                    .arg("-C")
                    .arg(repo_root)
                    .args(["branch", "-d", &insp.branch])
                    .output()
                    .map_err(|e| format!("执行 git branch -d 失败: {e}"))?;
                if out.status.success() {
                    deleted_branch = true;
                } else {
                    branch_preserved = true;
                }
            }
            WorktreeBranchAction::ForceDelete => {
                let out = hidden_command("git")
                    .arg("-C")
                    .arg(repo_root)
                    .args(["branch", "-D", &insp.branch])
                    .output()
                    .map_err(|e| format!("执行 git branch -D 失败: {e}"))?;
                if out.status.success() {
                    deleted_branch = true;
                } else {
                    branch_preserved = true;
                }
            }
        }
    }

    let message = match (deleted_branch, branch_preserved, saved_ref.as_deref()) {
        (true, _, Some(sref)) => format!(
            "已移除工作树并强制删除分支 `{}`，恢复快照已保存至 `{sref}`",
            insp.branch
        ),
        (true, _, None) => format!("已移除工作树并删除分支 `{}`", insp.branch),
        (false, true, _) => format!("已移除工作树目录，分支 `{}` 已保留", insp.branch),
        (false, false, _) => "已移除工作树目录".to_string(),
    };

    Ok(WorktreeRemoveResult {
        removed_dir,
        deleted_branch,
        branch_preserved,
        closed_terminals,
        saved_ref,
        recover_command,
        message,
    })
}

/// 使用当前操作系统的系统文件管理器打开指定本地路径（全部走 `hidden_command`）。
pub fn open_path_in_file_manager(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("路径不存在，无法打开文件管理器: {}", path.display()));
    }
    #[cfg(target_os = "macos")]
    {
        hidden_command("open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("无法拉起 Finder: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        hidden_command("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| format!("无法拉起资源管理器: {e}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        hidden_command("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("无法拉起系统文件管理器: {e}"))?;
        Ok(())
    }
}

// ============================================================================
// 真实 Git 仓库单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let out = hidden_command("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("运行 git 失败");
        assert!(
            out.status.success(),
            "git {:?} 在 {} 失败:\nstdout={}\nstderr={}",
            args,
            dir.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_test_repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]);
        run_git(&repo, &["config", "user.name", "ZeroFlow Test"]);
        run_git(&repo, &["config", "user.email", "test@zeroflow.local"]);
        run_git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("README.md"), "# Demo Repo\n").unwrap();
        fs::write(
            repo.join(".gitignore"),
            ".env\n.env.*\nnode_modules/\n.cache/\nignored_dir/\n",
        )
        .unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "initial commit"]);
        (tmp, repo)
    }

    #[test]
    fn branch_template_fill_and_collision_avoidance() {
        assert_eq!(
            fill_branch_template("zf/{slug}", Some("Auth Login Flow"), None, None),
            "zf/auth-login-flow"
        );
        assert_eq!(
            fill_branch_template(
                "{type}/{issue}-{slug}",
                Some("Add OAuth"),
                Some("feature"),
                Some("ZF-42")
            ),
            "feature/zf-42-add-oauth"
        );
        // 缺少 issue 时不应残留前置短横线或双斜杠
        assert_eq!(
            fill_branch_template("zf/{type}/{issue}-{slug}", Some("Fix Bug"), Some("fix"), None),
            "zf/fix/fix-bug"
        );
        // 纯中文输入稳定生成 ASCII 合法分支名
        let zh_branch = fill_branch_template("zf/{slug}", Some("登录流程重构"), None, None);
        assert!(zh_branch.starts_with("zf/task-"), "got {zh_branch}");
        assert!(sanitize_branch_name(&zh_branch).is_ok());

        // 防本地分支重名与目录重名：自动追加 -2、-3
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");
        let (b1, d1) = resolve_unique_branch_and_dir(&repo, &wt_root, "demo", "zf/auth").unwrap();
        assert_eq!(b1, "zf/auth");
        assert!(d1.ends_with(Path::new("demo/zf-auth")));

        // 占用本地分支 zf/auth -> 自动避让为 zf/auth-2
        run_git(&repo, &["branch", "zf/auth"]);
        let (b2, d2) = resolve_unique_branch_and_dir(&repo, &wt_root, "demo", "zf/auth").unwrap();
        assert_eq!(b2, "zf/auth-2");
        assert!(d2.ends_with(Path::new("demo/zf-auth-2")));

        // 同时占用目录 demo/zf-auth-2 -> 自动避让为 zf/auth-3
        fs::create_dir_all(&d2).unwrap();
        let (b3, d3) = resolve_unique_branch_and_dir(&repo, &wt_root, "demo", "zf/auth").unwrap();
        assert_eq!(b3, "zf/auth-3");
        assert!(d3.ends_with(Path::new("demo/zf-auth-3")));
    }

    #[test]
    fn list_and_switch_workspace_branches_works_and_blocks_occupied_branch() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");

        let snap = list_workspace_branches(&repo, None).unwrap();
        assert!(snap.is_git_repo);
        assert_eq!(snap.current_branch.as_deref(), Some("main"));
        assert_eq!(snap.default_base, "main");
        assert!(!snap.is_detached);
        assert_eq!(snap.local_branches.len(), 1);
        assert!(snap.local_branches[0].is_current);

        // 新建并切到 dev 分支
        let switched = switch_workspace_branch(&repo, "dev", true).unwrap();
        assert_eq!(switched, "dev");
        let snap2 = list_workspace_branches(&repo, Some("main")).unwrap();
        assert_eq!(snap2.current_branch.as_deref(), Some("dev"));
        assert_eq!(snap2.default_base, "main");

        // 在独立 Worktree 中检出 feat-a，主目录试图切换到 feat-a 时应报明确冲突
        let created = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "My App",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &WorkspaceWorktreeConfig::default(),
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("feat-a".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();

        let snap3 = list_workspace_branches(&repo, None).unwrap();
        let feat_a = snap3
            .local_branches
            .iter()
            .find(|b| b.name == "feat-a")
            .unwrap();
        assert_eq!(
            feat_a.checked_out_in_worktree.as_deref(),
            Some(created.worktree.path.as_str())
        );
        let err = switch_workspace_branch(&repo, "feat-a", false).unwrap_err();
        assert!(err.contains("检出"), "unexpected err: {err}");
    }

    #[test]
    fn path_security_validation_blocks_escape_and_git_dir() {
        assert!(validate_safe_relative_path("../secret").is_err());
        assert!(validate_safe_relative_path("a/../../etc/passwd").is_err());
        assert!(validate_safe_relative_path("/etc/passwd").is_err());
        assert!(validate_safe_relative_path(r"C:\Windows\System32").is_err());
        assert!(validate_safe_relative_path(".git/config").is_err());
        assert!(validate_safe_relative_path("sub/.GIT/hooks").is_err());
        assert!(validate_safe_relative_path("a\0b").is_err());
        assert_eq!(
            validate_safe_relative_path("./config/.env.local").unwrap(),
            PathBuf::from("config/.env.local")
        );
    }

    #[test]
    fn copy_worktree_includes_and_shared_directories_enforce_security_and_skip_tracked() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");

        // 准备未跟踪/被忽略的本地私密文件与嵌套配置
        fs::write(repo.join(".env"), "API_KEY=secret\n").unwrap();
        fs::write(repo.join(".env.local"), "DEBUG=1\n").unwrap();
        fs::create_dir_all(repo.join("ignored_dir")).unwrap();
        fs::write(repo.join("ignored_dir/token.txt"), "tok-123\n").unwrap();

        // 准备被 git 跟踪的普通文件（即便被 glob 匹配也绝不能被拷贝逻辑重复覆写）
        fs::write(repo.join("tracked.json"), "{\"v\":1}\n").unwrap();
        run_git(&repo, &["add", "tracked.json"]);
        run_git(&repo, &["commit", "-m", "add tracked.json"]);

        // 准备仓库外部文件及指向外部的恶意符号链接
        let outside_file = tmp.path().join("outside_secret.txt");
        fs::write(&outside_file, "TOP_SECRET").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_file, repo.join(".env.evil")).unwrap();

        // 准备 .worktreeinclude（含注释、通配符、恶意越界规则）
        fs::write(
            repo.join(".worktreeinclude"),
            "# 忽略注释\n.env*\n*.json\n../outside_secret.txt\n.git/config\n",
        )
        .unwrap();

        // 准备被忽略的共享大目录 node_modules 与未被忽略的源码目录 src
        fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        fs::write(repo.join("node_modules/pkg/index.js"), "module.exports = 1;\n").unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();

        let cfg = WorkspaceWorktreeConfig {
            default_base_branch: Some("main".into()),
            branch_template: "zf/{slug}".into(),
            shared_directories: vec![
                "node_modules".into(),
                "src".into(),
                "../escape_dir".into(),
            ],
            copy_paths: vec!["ignored_dir".into()],
            setup_command: None,
            setup_timeout_secs: 60,
        };

        let created = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-sec",
            workspace_name: "Demo Project",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: None,
                hint_text: Some("Security Pipeline".into()),
                run_setup: Some(false),
            },
        })
        .unwrap();

        let wt_dir = PathBuf::from(&created.worktree.path);
        assert!(wt_dir.exists());
        assert_eq!(created.worktree.branch, "zf/security-pipeline");
        assert!(created.worktree.is_zeroflow);

        // 验证未跟踪忽略文件已拷贝
        assert_eq!(
            fs::read_to_string(wt_dir.join(".env")).unwrap(),
            "API_KEY=secret\n"
        );
        assert_eq!(
            fs::read_to_string(wt_dir.join(".env.local")).unwrap(),
            "DEBUG=1\n"
        );
        assert_eq!(
            fs::read_to_string(wt_dir.join("ignored_dir/token.txt")).unwrap(),
            "tok-123\n"
        );
        assert!(created.copied_files.contains(&".env".to_string()));
        assert!(created.copied_files.contains(&".env.local".to_string()));
        assert!(created
            .copied_files
            .contains(&"ignored_dir/token.txt".to_string()));

        // 验证 git 跟踪文件不在 copied_files 中
        assert!(!created.copied_files.contains(&"tracked.json".to_string()));

        // 验证指向仓库外的软链被严格拦截，没有拷贝出 .env.evil
        #[cfg(unix)]
        {
            assert!(!wt_dir.join(".env.evil").exists());
            assert!(
                created.warnings.iter().any(|w| w.contains(".env.evil")),
                "warnings={:?}",
                created.warnings
            );
        }
        assert!(created
            .warnings
            .iter()
            .any(|w| w.contains("../outside_secret.txt")));
        assert!(created.warnings.iter().any(|w| w.contains(".git/config")));

        // 验证共享目录：node_modules 成功物化，未忽略的 src 与越界路径被拦截记入 warnings
        assert_eq!(created.shared_dirs, vec!["node_modules".to_string()]);
        assert_eq!(
            fs::read_to_string(wt_dir.join("node_modules/pkg/index.js")).unwrap(),
            "module.exports = 1;\n"
        );
        assert!(created.warnings.iter().any(|w| w.contains("src")));
        assert!(created.warnings.iter().any(|w| w.contains("../escape_dir")));
    }

    #[test]
    fn inspect_and_safe_remove_preserve_merge_and_save_recovery_ref() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");
        let cfg = WorkspaceWorktreeConfig::default();

        // 1) 创建并产生未合并提交 + 未提交改动，验证体检与强删写入恢复 ref
        let wt_unmerged = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/unmerged-work".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        let wt_u_path = PathBuf::from(&wt_unmerged.worktree.path);
        fs::write(wt_u_path.join("feature.txt"), "commit-1\n").unwrap();
        run_git(&wt_u_path, &["add", "feature.txt"]);
        run_git(&wt_u_path, &["commit", "-m", "feat work"]);
        let saved_tip = run_git(&wt_u_path, &["rev-parse", "HEAD"]);
        fs::write(wt_u_path.join("dirty.txt"), "uncommitted\n").unwrap();

        let insp = inspect_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_unmerged.worktree.path,
            Some("zf/unmerged-work"),
            Some("main"),
            vec![WorktreeBoundSession {
                flow_id: "flow-1".into(),
                workspace_id: "ws-1".into(),
                title: "功能开发".into(),
                status: "running".into(),
                is_running: true,
                is_plain_chat: false,
            }],
            2,
        )
        .unwrap();
        assert!(insp.exists);
        assert!(insp.branch_exists);
        assert!(!insp.is_main);
        assert!(insp.is_zeroflow);
        assert_eq!(insp.uncommitted_count, 1);
        assert_eq!(insp.ahead_commits, 1);
        assert_eq!(insp.unpushed_commits, 1);
        assert!(!insp.merged_into_base);
        assert!(insp.at_stake);
        assert_eq!(insp.bound_sessions.len(), 1);
        assert_eq!(insp.open_terminals_count, 2);

        // 不强制移除含未提交改动的目录必须报错拒绝
        let reject = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_unmerged.worktree.path,
            Some("zf/unmerged-work"),
            Some("main"),
            WorktreeBranchAction::Keep,
            false,
            0,
        );
        assert!(reject.is_err());

        // 强制删除未合并分支：必须先写入 refs/zeroflow/saved/... 保护引用并返回恢复命令
        let force_res = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_unmerged.worktree.path,
            Some("zf/unmerged-work"),
            Some("main"),
            WorktreeBranchAction::ForceDelete,
            true,
            2,
        )
        .unwrap();
        assert!(force_res.removed_dir);
        assert!(force_res.deleted_branch);
        assert!(!force_res.branch_preserved);
        assert_eq!(force_res.closed_terminals, 2);
        let sref = force_res.saved_ref.expect("强删未合并分支必须写入恢复保护 ref");
        assert!(sref.starts_with("refs/zeroflow/saved/"), "got {sref}");
        assert!(force_res.recover_command.is_some());
        assert!(!wt_u_path.exists());
        assert!(!git_local_branch_exists(&repo, "zf/unmerged-work"));
        // 保护 ref 精确指向原分支最新提交
        assert_eq!(run_git(&repo, &["rev-parse", &sref]), saved_tip);

        // 2) DeleteIfMerged 在未合并时必须自动保护保留分支
        let wt_preserve = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/keep-unmerged".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        let wt_p_path = PathBuf::from(&wt_preserve.worktree.path);
        fs::write(wt_p_path.join("wip.txt"), "wip\n").unwrap();
        run_git(&wt_p_path, &["add", "wip.txt"]);
        run_git(&wt_p_path, &["commit", "-m", "wip commit"]);

        let preserved_res = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_preserve.worktree.path,
            Some("zf/keep-unmerged"),
            Some("main"),
            WorktreeBranchAction::DeleteIfMerged,
            false,
            0,
        )
        .unwrap();
        assert!(preserved_res.removed_dir);
        assert!(!preserved_res.deleted_branch);
        assert!(preserved_res.branch_preserved);
        assert!(git_local_branch_exists(&repo, "zf/keep-unmerged"));

        // 3) 已合并分支在 DeleteIfMerged 下应安全删除
        let wt_merged = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/merged-clean".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        let wt_m_path = PathBuf::from(&wt_merged.worktree.path);
        fs::write(wt_m_path.join("done.txt"), "done\n").unwrap();
        run_git(&wt_m_path, &["add", "done.txt"]);
        run_git(&wt_m_path, &["commit", "-m", "done commit"]);
        run_git(&repo, &["merge", "--no-ff", "zf/merged-clean", "-m", "merge clean"]);

        let insp_merged = inspect_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_merged.worktree.path,
            Some("zf/merged-clean"),
            Some("main"),
            Vec::new(),
            0,
        )
        .unwrap();
        assert!(insp_merged.merged_into_base);
        assert!(!insp_merged.at_stake);

        let merged_res = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_merged.worktree.path,
            Some("zf/merged-clean"),
            Some("main"),
            WorktreeBranchAction::DeleteIfMerged,
            false,
            0,
        )
        .unwrap();
        assert!(merged_res.removed_dir);
        assert!(merged_res.deleted_branch);
        assert!(!merged_res.branch_preserved);
        assert!(!git_local_branch_exists(&repo, "zf/merged-clean"));

        // 4) 严禁删除主目录 Worktree
        let main_err = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &repo.display().to_string(),
            Some("main"),
            Some("main"),
            WorktreeBranchAction::Keep,
            true,
            0,
        );
        assert!(main_err.is_err());
    }

    #[test]
    fn list_repo_worktrees_classifies_managed_legacy_and_external() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");

        // 1. 集中托管目录
        let managed = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &WorkspaceWorktreeConfig::default(),
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("feature-managed".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();

        // 2. 历史 .zeroflow/worktrees 路径
        let legacy_dir = repo.join(".zeroflow/worktrees/legacy-1");
        fs::create_dir_all(legacy_dir.parent().unwrap()).unwrap();
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "legacy-branch",
                &legacy_dir.display().to_string(),
                "main",
            ],
        );

        // 3. 外部手动创建的 Worktree
        let external_dir = tmp.path().join("external_wt");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "external-branch",
                &external_dir.display().to_string(),
                "main",
            ],
        );

        let all = list_repo_worktrees(ListRepoWorktreesOptions {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            default_base_branch: Some("main"),
            include_external: true,
            bound_sessions_by_path: HashMap::new(),
            recorded_base_by_path: HashMap::new(),
            setup_state_by_path: HashMap::new(),
        })
        .unwrap();
        assert_eq!(all.len(), 4);
        assert!(all.iter().any(|w| w.is_main));
        assert!(all
            .iter()
            .any(|w| w.path == managed.worktree.path && w.is_zeroflow));
        assert!(all
            .iter()
            .any(|w| w.branch == "legacy-branch" && w.is_zeroflow));
        assert!(all
            .iter()
            .any(|w| w.branch == "external-branch" && !w.is_zeroflow && !w.is_main));

        // 关闭 include_external 时应隐藏外部 Worktree，保留主目录与托管项
        let managed_only = list_repo_worktrees(ListRepoWorktreesOptions {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            default_base_branch: Some("main"),
            include_external: false,
            bound_sessions_by_path: HashMap::new(),
            recorded_base_by_path: HashMap::new(),
            setup_state_by_path: HashMap::new(),
        })
        .unwrap();
        assert_eq!(managed_only.len(), 3);
        assert!(!managed_only.iter().any(|w| w.branch == "external-branch"));
    }

    #[tokio::test]
    async fn worktree_setup_hub_runs_streams_handles_failure_and_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let hub = WorktreeSetupHub::new();

        // 1. 成功执行并捕获输出 + 广播
        let events = Arc::new(Mutex::new(Vec::<WorktreeSetupState>::new()));
        let events_cb = Arc::clone(&events);
        let init = hub.spawn_setup(
            dir.clone(),
            "echo hello-worktree-setup".into(),
            10,
            move |st| {
                events_cb.lock().unwrap().push(st);
            },
        );
        assert_eq!(init.state, WorktreeSetupStatus::Preparing);

        for _ in 0..80 {
            if hub.get_state(&dir).state != WorktreeSetupStatus::Preparing {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let done = hub.get_state(&dir);
        assert_eq!(done.state, WorktreeSetupStatus::Ready);
        assert!(done.log_tail.contains("hello-worktree-setup"));
        assert!(done.error.is_none());
        assert!(done.finished_at_ms.is_some());
        assert!(!events.lock().unwrap().is_empty());

        // 2. 非零退出码进入 SetupFailed
        hub.spawn_setup(dir.clone(), "echo err-line >&2; exit 3".into(), 10, |_| {});
        for _ in 0..80 {
            if hub.get_state(&dir).state != WorktreeSetupStatus::Preparing {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let failed = hub.get_state(&dir);
        assert_eq!(failed.state, WorktreeSetupStatus::SetupFailed);
        assert!(failed.log_tail.contains("err-line"));
        assert!(failed.error.as_deref().unwrap_or("").contains("3"));

        // 3. 超时自动中止并标记 SetupFailed
        #[cfg(unix)]
        {
            hub.spawn_setup(dir.clone(), "sleep 15".into(), 1, |_| {});
            for _ in 0..120 {
                if hub.get_state(&dir).state != WorktreeSetupStatus::Preparing {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let timed = hub.get_state(&dir);
            assert_eq!(timed.state, WorktreeSetupStatus::SetupFailed);
            assert!(timed.error.as_deref().unwrap_or("").contains("超时"));
        }

        // 4. 日志尾部 64 KiB UTF-8 安全截断
        let mut buf = String::new();
        let repeated = "中".repeat(30_000); // 90,000 字节
        append_log_tail(&mut buf, &repeated, WORKTREE_SETUP_LOG_MAX_BYTES);
        assert!(buf.len() <= WORKTREE_SETUP_LOG_MAX_BYTES);
        assert!(buf.chars().all(|c| c == '中'));
    }

    #[test]
    fn copy_does_not_overwrite_existing_and_supports_double_star_glob() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");
        fs::create_dir_all(repo.join("apps/web")).unwrap();
        fs::write(repo.join("apps/web/.env.local"), "WEB_SECRET=1\n").unwrap();
        fs::write(repo.join(".env"), "ORIG=1\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "**/.env.local\n.env\n").unwrap();

        let created = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-glob",
            workspace_name: "GlobDemo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &WorkspaceWorktreeConfig::default(),
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/glob-test".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        let wt_dir = PathBuf::from(&created.worktree.path);
        assert_eq!(
            fs::read_to_string(wt_dir.join("apps/web/.env.local")).unwrap(),
            "WEB_SECRET=1\n"
        );
        assert_eq!(fs::read_to_string(wt_dir.join(".env")).unwrap(), "ORIG=1\n");

        // 修改目标 .env 后再次执行拷贝，绝不可覆盖目标已有文件
        fs::write(wt_dir.join(".env"), "USER_MODIFIED=999\n").unwrap();
        let (copied_again, _) = copy_worktree_includes(&repo, &wt_dir, &[".env".into()]);
        assert!(copied_again.is_empty());
        assert_eq!(
            fs::read_to_string(wt_dir.join(".env")).unwrap(),
            "USER_MODIFIED=999\n"
        );
    }

    #[test]
    fn keep_branch_action_and_externally_deleted_worktree_inspect_and_prune() {
        let (tmp, repo) = init_test_repo();
        let wt_root = tmp.path().join("wt_root");
        let cfg = WorkspaceWorktreeConfig::default();

        // 1. Keep 策略：移除目录但保留分支
        let wt_keep = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/keep-only".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        let keep_res = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_keep.worktree.path,
            Some("zf/keep-only"),
            Some("main"),
            WorktreeBranchAction::Keep,
            false,
            0,
        )
        .unwrap();
        assert!(keep_res.removed_dir);
        assert!(!keep_res.deleted_branch);
        assert!(keep_res.branch_preserved);
        assert!(git_local_branch_exists(&repo, "zf/keep-only"));

        // 2. 磁盘目录被外部误删后，仍可正常体检并通过安全删除 prune 清理
        let wt_gone = create_worktree_on_disk(CreateWorktreeParams {
            workspace_id: "ws-1",
            workspace_name: "Demo",
            repo_root: &repo,
            effective_root: &wt_root,
            config: &cfg,
            spec: &WorktreeCreateSpec {
                base_ref: Some("main".into()),
                branch_name: Some("zf/gone-dir".into()),
                hint_text: None,
                run_setup: Some(false),
            },
        })
        .unwrap();
        fs::remove_dir_all(&wt_gone.worktree.path).unwrap();

        let insp = inspect_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_gone.worktree.path,
            Some("zf/gone-dir"),
            Some("main"),
            Vec::new(),
            0,
        )
        .unwrap();
        assert!(!insp.exists);
        assert!(insp.branch_exists);

        let prune_res = remove_worktree_on_disk(
            "ws-1",
            &repo,
            &wt_root,
            &wt_gone.worktree.path,
            Some("zf/gone-dir"),
            Some("main"),
            WorktreeBranchAction::DeleteIfMerged,
            false,
            0,
        )
        .unwrap();
        assert!(prune_res.removed_dir);
        assert!(prune_res.deleted_branch);
        assert!(!git_local_branch_exists(&repo, "zf/gone-dir"));
    }

    #[test]
    fn global_settings_and_effective_workdir_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("zf_home");
        let store = Store::open_in_memory().unwrap();

        // 默认生效路径为 <data_dir>/worktrees
        let default_settings = load_worktree_global_settings(&store, &data_dir).unwrap();
        assert_eq!(default_settings.root_dir, None);
        assert_eq!(
            PathBuf::from(&default_settings.effective_root_dir),
            data_dir.join("worktrees")
        );
        assert!(default_settings.show_external_worktrees);

        // 自定义根目录持久化往返
        let custom_root = tmp.path().join("custom_wt");
        let saved = save_worktree_global_settings(
            &store,
            &data_dir,
            WorktreeGlobalSettings {
                root_dir: Some(custom_root.display().to_string()),
                effective_root_dir: String::new(),
                show_external_worktrees: false,
            },
        )
        .unwrap();
        assert_eq!(
            PathBuf::from(&saved.effective_root_dir),
            custom_root
        );
        assert!(!saved.show_external_worktrees);
        let reloaded = load_worktree_global_settings(&store, &data_dir).unwrap();
        assert_eq!(reloaded, saved);

        // 有效工作目录解析：存在且活跃时走 Worktree，removed/missing 或不存在时回落主目录
        let main_dir = tmp.path().join("main_repo");
        let wt_dir = tmp.path().join("wt_session");
        fs::create_dir_all(&main_dir).unwrap();
        fs::create_dir_all(&wt_dir).unwrap();
        let now = Utc::now().to_rfc3339();
        let mut flow = FlowRecord {
            flow_id: "f1".into(),
            workspace_id: "ws-1".into(),
            workflow_id: "wf".into(),
            workflow_name: "WF".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: String::new(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: Some(wt_dir.display().to_string()),
            worktree_branch: Some("zf/s1".into()),
            worktree_base: Some("main".into()),
            worktree_state: Some("ready".into()),
            created_at: now.clone(),
            updated_at: now,
        };
        assert_eq!(resolve_flow_effective_workdir(&main_dir, &flow), wt_dir);
        flow.worktree_state = Some("removed".into());
        assert_eq!(resolve_flow_effective_workdir(&main_dir, &flow), main_dir);
        flow.worktree_state = Some("ready".into());
        fs::remove_dir_all(&wt_dir).unwrap();
        assert_eq!(resolve_flow_effective_workdir(&main_dir, &flow), main_dir);
    }
}
