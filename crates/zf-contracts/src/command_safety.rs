//! 确定性命令高危红线与路径符号链接安全校验（供 `PermissionGateway` 与 Runtime Hook 共享）。

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};

/// 符号链接递归展开上限，避免循环软链导致死循环。
const MAX_SYMLINK_HOPS: u8 = 16;

/// 判断首词是否属于常见 Shell 解释器（避免将 `grep -c` 等普通参数误判为 Shell 包裹）。
fn is_shell_binary(token: &str) -> bool {
    let lower = token
        .trim_matches(|c| c == '\'' || c == '"')
        .to_ascii_lowercase();
    let name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(lower.as_str());
    matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ksh"
            | "ash"
            | "fish"
            | "pwsh"
            | "powershell"
            | "powershell.exe"
    )
}

/// 拆解 `sh -c '...'` / `bash -lc "..."` / `zsh -lc '...'` / `powershell -Command "..."` 外壳以暴露真实内层命令。
fn unwrap_shell_segments(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((command.trim().to_string(), 0u8));

    while let Some((cur, depth)) = queue.pop_front() {
        if cur.is_empty() || out.contains(&cur) {
            continue;
        }
        out.push(cur.clone());
        if depth >= 4 {
            continue;
        }
        // 仅展开常见 Shell 解释器的命令参数，并按段再尝试识别 `&& / ; / |` 后的子 Shell
        let first_tok = cur.split_whitespace().next().unwrap_or("");
        if !is_shell_binary(first_tok) {
            continue;
        }
        let lower = cur.to_ascii_lowercase();
        for flag in ["-lc ", "-c ", "-command "] {
            if let Some(idx) = lower.find(flag) {
                let rest = cur[idx + flag.len()..].trim();
                let unquoted = rest
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .or_else(|| rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                    .unwrap_or(rest);
                if !unquoted.is_empty() {
                    queue.push_back((unquoted.to_string(), depth + 1));
                }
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
                for expanded in unwrap_shell_segments(s) {
                    let raw_tokens: Vec<&str> = expanded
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
    }
    None
}

fn is_env_assignment(token: &str) -> bool {
    if let Some((key, _)) = token.split_once('=') {
        !key.is_empty()
            && !token.starts_with('-')
            && !key.starts_with(|c: char| c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    } else {
        false
    }
}

fn check_destructive_tokens(raw_tokens: &[&str]) -> Option<&'static str> {
    // 跳过前置 `KEY=VAL` 环境变量赋值，避免绕过真实命令名识别
    let mut start = 0;
    while start < raw_tokens.len() && is_env_assignment(raw_tokens[start]) {
        start += 1;
    }
    let effective_raw = &raw_tokens[start..];
    if effective_raw.is_empty() {
        return None;
    }

    let tokens: Vec<String> = effective_raw
        .iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let cmd = Path::new(&tokens[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(tokens[0].as_str());
    let args = &tokens[1..];
    let raw_args = &effective_raw[1..];

    if matches!(cmd, "sudo" | "su" | "doas") {
        return Some("提权命令禁止自动放行");
    }
    if matches!(cmd, "mkfs" | "shred" | "rimraf" | "fdisk" | "diskutil") || cmd.starts_with("mkfs.")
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
                .any(|a| a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f')))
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
    let ws_canon =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let mut candidate = {
        let p = Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            ws_canon.join(p)
        }
    };

    let mut hops = 0u8;
    loop {
        let mut existing = candidate.as_path();
        let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
        let mut dangling_link: Option<PathBuf> = None;

        while !existing.exists() {
            // 若未存在段本身是悬空符号链接，继续解开目标路径以防止逃逸工作区
            if let Ok(meta) = std::fs::symlink_metadata(existing) {
                if meta.file_type().is_symlink() {
                    if let Ok(target) = std::fs::read_link(existing) {
                        let base = existing.parent().unwrap_or(&ws_canon);
                        let resolved_link = if target.is_absolute() {
                            target
                        } else {
                            base.join(target)
                        };
                        dangling_link = Some(resolved_link);
                        break;
                    }
                }
            }
            let Some(name) = existing.file_name() else {
                break;
            };
            missing_tail.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                break;
            };
            existing = parent;
        }

        if let Some(mut link_target) = dangling_link {
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return Err(format!("符号链接解析层级过深: {raw_path}"));
            }
            for seg in missing_tail.into_iter().rev() {
                link_target.push(seg);
            }
            candidate = link_target;
            continue;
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
        return Ok(resolved);
    }
}

/// 判断目标路径（规范化并解开符号链接后）是否严格位于工作区根目录内。
pub fn is_path_within_workspace(workspace_root: &Path, raw_path: &str) -> bool {
    let Ok(ws_canon) = std::fs::canonicalize(workspace_root) else {
        return false;
    };
    let Ok(target) = resolve_canonical_target_path(&ws_canon, raw_path) else {
        return false;
    };
    target.starts_with(&ws_canon)
}

/// 判断目标路径（字面量或规范化后）是否触碰 `.git` 目录。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_destructive_commands_including_shell_wrappers() {
        assert!(is_destructive_command("rm -rf ./dist").is_some());
        assert!(is_destructive_command("git push --force origin main").is_some());
        assert!(is_destructive_command("git reset --hard HEAD~1").is_some());
        assert!(
            is_destructive_command("/bin/zsh -lc 'echo ok && sudo rm -f /etc/hosts'").is_some()
        );
        assert!(is_destructive_command("find . -name '*.tmp' -delete").is_some());
        assert!(is_destructive_command("dd if=/dev/zero of=/dev/disk2").is_some());
        assert!(is_destructive_command("cargo test -p zf-contracts").is_none());
        assert!(is_destructive_command("git status --short").is_none());
        // 验证嵌套外壳、前置环境变量及避免长参数与普通 grep -c 误判
        assert!(is_destructive_command("bash -c 'sh -c \"rm -rf /tmp/x\"'").is_some());
        assert!(is_destructive_command("echo hi && /bin/zsh -lc 'sudo rm -f /etc/hosts'").is_some());
        assert!(is_destructive_command("FOO=1 rm -rf ./dist").is_some());
        assert!(is_destructive_command("git clean -fd").is_some());
        assert!(is_destructive_command("git clean --dry-run --exclude=foo").is_none());
        assert!(is_destructive_command("grep -c 'rm -rf'").is_none());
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
        std::os::unix::fs::symlink(outside.join("missing_dir"), ws.join("dangling_link")).unwrap();

        assert!(is_path_within_workspace(&ws, "src/new_dir/file.rs"));
        assert!(!is_path_within_workspace(&ws, "escape_link/pwned.txt"));
        assert!(!is_path_within_workspace(&ws, "dangling_link/pwned.txt"));
        assert!(!is_path_within_workspace(&ws, "../outside/pwned.txt"));
        assert!(touches_dot_git(&ws, ".git/config"));
        assert!(touches_dot_git(&ws, "./.git/hooks/pre-commit"));
        assert!(!touches_dot_git(&ws, "src/git_helper.rs"));
    }
}
