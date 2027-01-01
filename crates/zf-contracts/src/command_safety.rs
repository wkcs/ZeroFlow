//! 确定性命令高危红线与路径符号链接安全校验（供 `PermissionGateway` 与 Runtime Hook 共享）。

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// 符号链接递归展开上限，避免循环软链导致死循环。
const MAX_SYMLINK_HOPS: u8 = 16;

/// 统一规范化二进制名（去除外层引号、路径前缀与 `.exe` 后缀并转小写）。
fn normalized_binary_name(token: &str) -> String {
    let lower = token
        .trim_matches(|c| c == '\'' || c == '"')
        .to_ascii_lowercase();
    let raw_name = lower.rsplit(['/', '\\']).next().unwrap_or(lower.as_str());
    raw_name.strip_suffix(".exe").unwrap_or(raw_name).to_string()
}

/// 判断首词是否属于常见 Shell 解释器（避免将 `grep -c` 等普通参数误判为 Shell 包裹）。
fn is_shell_binary(token: &str) -> bool {
    matches!(
        normalized_binary_name(token).as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "fish" | "pwsh" | "powershell"
    )
}

/// 判断首词是否为 PowerShell 解释器（`pwsh` / `powershell`，已剥离 `.exe` 后缀）。
fn is_powershell_binary(token: &str) -> bool {
    matches!(
        normalized_binary_name(token).as_str(),
        "pwsh" | "powershell"
    )
}

/// 判断 PowerShell 选项是否需要消费紧随其后的单个参数值。
fn is_powershell_value_flag(flag_name: &str) -> bool {
    matches!(
        flag_name.to_ascii_lowercase().as_str(),
        "-executionpolicy"
            | "-ep"
            | "-windowstyle"
            | "-w"
            | "-workingdirectory"
            | "-inputformat"
            | "-if"
            | "-outputformat"
            | "-of"
            | "-configurationname"
            | "-version"
    )
}

/// 按引号与转义感知的方式读取自 `start` 起的下一个 Token 字节区间 `[tok_start, tok_end)`。
fn next_shell_token_span(s: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let tok_start = i;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && !in_single {
            if i + 1 < bytes.len() {
                let ch = s[i + 1..].chars().next().unwrap();
                i += 1 + ch.len_utf8();
                continue;
            }
            i += 1;
            break;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b.is_ascii_whitespace() {
            break;
        }
        let ch = s[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    Some((tok_start, i))
}

/// 提取 `-c` / `-lc` / `-ec` / `-Command` 紧随的脚本正文（仅剥离一对匹配的外层引号，避免误切内部 `-c`）。
fn extract_shell_payload(rest: &str) -> String {
    let s = rest.trim_start();
    if let Some(after_open) = s.strip_prefix('\'') {
        return match after_open.find('\'') {
            Some(end) => after_open[..end].to_string(),
            None => after_open.to_string(),
        };
    }
    if let Some(after_open) = s.strip_prefix('"') {
        let bytes = after_open.as_bytes();
        let mut out = String::with_capacity(after_open.len());
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                let next = bytes[i + 1];
                if matches!(next, b'"' | b'\\' | b'$' | b'`') {
                    out.push(next as char);
                    i += 2;
                    continue;
                }
            }
            if b == b'"' {
                return out;
            }
            let ch = after_open[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        return out;
    }
    s.trim().to_string()
}

/// 跳过前置 `KEY=VAL` 赋值并仅解析 Shell 自身选项，提取首个 `-c` / `-lc` / `-ec` / `-xc` / `-command` 载荷。
fn find_shell_command_payload(cur: &str) -> Option<String> {
    let mut pos = 0;
    let (bin_end, is_powershell) = loop {
        let (tok_start, tok_end) = next_shell_token_span(cur, pos)?;
        let raw_tok = &cur[tok_start..tok_end];
        let trimmed_tok = raw_tok.trim_matches(|c| c == '\'' || c == '"');
        if is_env_assignment(trimmed_tok) {
            pos = tok_end;
            continue;
        }
        if !is_shell_binary(trimmed_tok) {
            return None;
        }
        break (tok_end, is_powershell_binary(trimmed_tok));
    };

    if is_powershell {
        return find_powershell_command_payload(cur, bin_end);
    }
    find_posix_command_payload(cur, bin_end)
}

/// 解析 PowerShell 选项，仅在 `-c` / `-command`（大小写不敏感）处提取脚本载荷。
fn find_powershell_command_payload(cur: &str, opt_start: usize) -> Option<String> {
    let bytes = cur.as_bytes();
    let mut opt_pos = opt_start;
    while let Some((tok_start, tok_end)) = next_shell_token_span(cur, opt_pos) {
        if bytes[tok_start] != b'-' {
            return None;
        }
        let raw_tok = &cur[tok_start..tok_end];
        if raw_tok == "--" {
            return None;
        }
        // 在首个引号处切分选项与紧贴脚本载荷（如 `-Command"..."`）
        let flag_len = raw_tok.find(['\'', '"']).unwrap_or(raw_tok.len());
        let flag = &raw_tok[..flag_len];
        let payload_start = tok_start + flag_len;

        // PowerShell 仅 `-c` / `-command` 引入脚本载荷，避免将 `-NonInteractive` 等多字母选项误判为含 `c` 短标志
        if flag.eq_ignore_ascii_case("-c") || flag.eq_ignore_ascii_case("-command") {
            let payload = extract_shell_payload(&cur[payload_start..]);
            return (!payload.is_empty()).then_some(payload);
        }
        let flag_name = flag.split([':', '=']).next().unwrap_or(flag);
        let rest_name = &flag_name[1..];
        if rest_name.is_empty()
            || !rest_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        if is_powershell_value_flag(flag_name) && flag == flag_name && payload_start == tok_end {
            let (_, val_end) = next_shell_token_span(cur, tok_end)?;
            opt_pos = val_end;
        } else {
            opt_pos = tok_end;
        }
    }
    None
}

/// 解析 POSIX Shell 选项：支持 `-c`/`-lc`/`-ec` 布尔标志延后到 `--` 或首个位置参数取值，
/// 以及 `-o`/`+o`/`--rcfile`/`--init-file` 消费后续参数值与 `+e` 等 `+` 开关。
fn find_posix_command_payload(cur: &str, opt_start: usize) -> Option<String> {
    let bytes = cur.as_bytes();
    let mut opt_pos = opt_start;
    let mut saw_c = false;

    while let Some((tok_start, tok_end)) = next_shell_token_span(cur, opt_pos) {
        let raw_tok = &cur[tok_start..tok_end];
        if raw_tok == "--" {
            if !saw_c {
                return None;
            }
            let (arg_start, arg_end) = next_shell_token_span(cur, tok_end)?;
            let payload = extract_shell_payload(&cur[arg_start..arg_end]);
            return (!payload.is_empty()).then_some(payload);
        }

        let first_byte = bytes[tok_start];
        if (first_byte != b'-' && first_byte != b'+') || raw_tok.len() == 1 {
            if !saw_c {
                return None;
            }
            let payload = extract_shell_payload(raw_tok);
            return (!payload.is_empty()).then_some(payload);
        }

        if raw_tok.starts_with("--") {
            if matches!(raw_tok, "--rcfile" | "--init-file") {
                let (_, val_end) = next_shell_token_span(cur, tok_end)?;
                opt_pos = val_end;
            } else {
                opt_pos = tok_end;
            }
            continue;
        }

        if first_byte == b'+' {
            let plus_chars = &raw_tok[1..];
            if !plus_chars.bytes().all(|b| b.is_ascii_alphabetic()) {
                return None;
            }
            if plus_chars.bytes().any(|b| b == b'o') {
                let (_, val_end) = next_shell_token_span(cur, tok_end)?;
                opt_pos = val_end;
            } else {
                opt_pos = tok_end;
            }
            continue;
        }

        // 在首个引号处切分短选项与紧贴脚本载荷（如 `-c'rm -rf ./dist'`、`-lc"..."`）
        let flag_len = raw_tok.find(['\'', '"']).unwrap_or(raw_tok.len());
        let flag = &raw_tok[..flag_len];
        let payload_start = tok_start + flag_len;
        let short_chars = &flag[1..];
        if short_chars.is_empty() || !short_chars.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        // 仅识别小写 `-c`（`-C` 在 POSIX Shell 中为 noclobber 选项）
        let has_c = short_chars.bytes().any(|b| b == b'c');
        if flag_len < raw_tok.len() {
            if !has_c {
                return None;
            }
            let payload = extract_shell_payload(&cur[payload_start..tok_end]);
            return (!payload.is_empty()).then_some(payload);
        }

        if has_c {
            saw_c = true;
        }
        if short_chars.bytes().any(|b| b == b'o') {
            let (_, val_end) = next_shell_token_span(cur, tok_end)?;
            opt_pos = val_end;
        } else {
            opt_pos = tok_end;
        }
    }
    None
}

/// 拆解 `sh -c '...'` / `bash -lc "..."` / `bash -ec '...'` / `powershell -Command "..."` 外壳以暴露真实内层命令。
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
        if let Some(payload) = find_shell_command_payload(&cur) {
            queue.push_back((payload, depth + 1));
        }
    }
    out
}

/// 按引号与转义感知的方式切分单条命令片段 Token，避免带空格引号值（如 `FOO="a b"`）被截断。
fn tokenize_shell_segment(s: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut pos = 0;
    while let Some((tok_start, tok_end)) = next_shell_token_span(s, pos) {
        let trimmed = s[tok_start..tok_end].trim_matches(|c| c == '\'' || c == '"');
        if !trimmed.is_empty() {
            tokens.push(trimmed);
        }
        pos = tok_end;
    }
    tokens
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
                    let raw_tokens = tokenize_shell_segment(&expanded);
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
    let raw_cmd = tokens[0].rsplit(['/', '\\']).next().unwrap_or(tokens[0].as_str());
    let cmd = raw_cmd.strip_suffix(".exe").unwrap_or(raw_cmd);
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
            && rest.iter().any(|a| {
                a == "--force" || (a.starts_with('-') && !a.starts_with("--") && a.contains('f'))
            })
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

/// 拥有所有权的路径组件，用于正向逐段规范化与符号链接展开。
enum PathSeg {
    Root(OsString),
    Cur,
    Parent,
    Normal(OsString),
}

fn path_to_owned_segs(path: &Path) -> Vec<PathSeg> {
    path.components()
        .map(|c| match c {
            Component::Prefix(p) => PathSeg::Root(p.as_os_str().to_os_string()),
            Component::RootDir => PathSeg::Root(c.as_os_str().to_os_string()),
            Component::CurDir => PathSeg::Cur,
            Component::ParentDir => PathSeg::Parent,
            Component::Normal(name) => PathSeg::Normal(name.to_os_string()),
        })
        .collect()
}

/// 解析可能尚未创建的末段路径：正向逐段折叠 `.`/`..` 并沿途展开所有已存在符号链接（含悬空符号链接），
/// 避免 `new_dir/../symlink` 这类路径因回溯遇 `..` 提前中止或漏解符号链接。
pub fn resolve_canonical_target_path(
    workspace_root: &Path,
    raw_path: &str,
) -> Result<PathBuf, String> {
    let ws_canon =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let initial = {
        let p = Path::new(raw_path);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            ws_canon.join(p)
        }
    };

    let mut pending: VecDeque<PathSeg> = path_to_owned_segs(&initial).into();
    let mut resolved = PathBuf::new();
    let mut hops = 0u8;

    while let Some(seg) = pending.pop_front() {
        match seg {
            PathSeg::Root(r) => resolved.push(r),
            PathSeg::Cur => {}
            PathSeg::Parent => {
                resolved.pop();
            }
            PathSeg::Normal(name) => {
                let next = resolved.join(&name);
                let is_symlink = std::fs::symlink_metadata(&next)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);
                if is_symlink {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return Err(format!("符号链接解析层级过深: {raw_path}"));
                    }
                    let target = std::fs::read_link(&next)
                        .map_err(|e| format!("无法读取符号链接 {}: {e}", next.display()))?;
                    if target.is_absolute() {
                        resolved.clear();
                    }
                    for tseg in path_to_owned_segs(&target).into_iter().rev() {
                        pending.push_front(tseg);
                    }
                } else {
                    resolved = next;
                }
            }
        }
    }

    Ok(resolved)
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
        // 回归：前置 env + Shell 包裹、选项解析防误报、组合短标志、紧贴引号、chmod 777 与 Windows .exe
        assert!(is_destructive_command("FOO=1 /bin/sh -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash -lc 'grep -c \"rm -rf\" foo.txt'").is_none());
        assert!(is_destructive_command("bash -ec 'git branch -D feat'").is_some());
        assert!(is_destructive_command("bash -c'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("chmod -R 777 /tmp/x").is_some());
        assert!(is_destructive_command("git.exe push --force").is_some());
        // 回归：PowerShell 带参数选项解包、统一 .exe 剥离与含空格环境变量分词
        assert!(
            is_destructive_command("powershell -ExecutionPolicy Bypass -Command \"rm -rf ./dist\"")
                .is_some()
        );
        assert!(
            is_destructive_command("pwsh -NonInteractive -Command \"rm -rf ./dist\"").is_some()
        );
        assert!(is_destructive_command("bash.exe -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("sh.exe -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("pwsh.exe -Command \"rm -rf ./dist\"").is_some());
        assert!(is_destructive_command("powershell.exe -Command \"rm -rf ./dist\"").is_some());
        assert!(is_destructive_command("FOO=\"a b\" rm -rf ./dist").is_some());
        assert!(
            is_destructive_command("powershell -ExecutionPolicy Bypass -File script.ps1")
                .is_none()
        );
        assert!(is_destructive_command("pwsh -NonInteractive -NoProfile").is_none());
        // 回归：POSIX `-c` 延后位置参数、`--` 分隔符与前置 `-o`/`+o`/`+e`/`--rcfile`/`--init-file`
        assert!(is_destructive_command("bash -c -- 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash -lc -- 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash -c -l 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash -o pipefail -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash +e -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash +o errexit -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash --rcfile /tmp/rc -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash --init-file /tmp/init -c 'rm -rf ./dist'").is_some());
        assert!(is_destructive_command("bash -- 'rm -rf ./dist'").is_none());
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
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("escape_link")).unwrap();
        std::os::unix::fs::symlink(outside.join("missing_dir"), ws.join("dangling_link")).unwrap();
        std::os::unix::fs::symlink(ws.join(".git"), ws.join("link_to_dot_git")).unwrap();

        assert!(is_path_within_workspace(&ws, "src/new_dir/file.rs"));
        assert!(is_path_within_workspace(&ws, "src/new_dir/../file.rs"));
        assert!(is_path_within_workspace(&ws, "src/new_dir/../../outside.txt"));
        assert!(!is_path_within_workspace(
            &ws,
            "src/new_dir/../../../outside.txt"
        ));
        assert!(!is_path_within_workspace(&ws, "escape_link/pwned.txt"));
        assert!(!is_path_within_workspace(&ws, "dangling_link/pwned.txt"));
        assert!(!is_path_within_workspace(&ws, "../outside/pwned.txt"));
        assert!(touches_dot_git(&ws, ".git/config"));
        assert!(touches_dot_git(&ws, "./.git/hooks/pre-commit"));
        assert!(touches_dot_git(&ws, "new_dir/../link_to_dot_git/config"));
        assert!(!touches_dot_git(&ws, "src/git_helper.rs"));
    }
}
