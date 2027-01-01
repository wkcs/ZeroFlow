//! 本机 SSH 配置（`~/.ssh/config`）与 Windows WSL 发行版自动发现模块。
//!
//! Windows 子进程红线：调用 `wsl.exe` 必须统一经过 `zf_vault::proc::hidden_command`，
//! 严禁裸 `std::process::Command::new`，避免 release GUI 桌面端弹出黑色命令行窗口。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zf_workbench::state::user_home_dir;

/// 从 `~/.ssh/config` 发现的主机别名与常用连接参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshConfigHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub source_file: String,
}

/// 从 `wsl.exe --list --verbose` 解析出的 WSL 发行版信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslDistroInfo {
    pub name: String,
    pub state: String,
    pub version: u32,
    pub is_default: bool,
}

/// 发现当前用户 `~/.ssh/config`（含递归 `Include`）中定义的所有具体 SSH 主机别名。
pub fn discover_ssh_config_hosts() -> Vec<SshConfigHost> {
    let Some(home) = user_home_dir() else {
        return Vec::new();
    };
    let ssh_dir = home.join(".ssh");
    let config_path = ssh_dir.join("config");
    discover_ssh_config_hosts_from(&config_path, &ssh_dir, Some(&home))
}

/// 从指定配置文件路径解析 SSH 主机定义（便于测试隔离，避免修改进程 `HOME`）。
pub fn discover_ssh_config_hosts_from(
    config_path: &Path,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
) -> Vec<SshConfigHost> {
    if !config_path.is_file() {
        return Vec::new();
    }
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    parse_ssh_config_file(config_path, ssh_dir, home_dir, &mut visited, &mut out, 0);
    // 按别名去重（保留先出现的定义，符合 OpenSSH first-match 语义）
    let mut seen = HashSet::new();
    out.retain(|h| seen.insert(h.alias.clone()));
    out
}

/// 解析单段 SSH 配置文本（跳过通配符、否定模式、`Match` 块及行内注释）。
pub fn parse_ssh_config_str(content: &str, source_file: &str) -> Vec<SshConfigHost> {
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    parse_ssh_config_content(content, source_file, None, None, &mut visited, &mut out, 0);
    out
}

fn parse_ssh_config_file(
    path: &Path,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<SshConfigHost>,
    depth: usize,
) {
    if depth > 6 {
        return;
    }
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let source = path.display().to_string();
    parse_ssh_config_content(&raw, &source, Some(ssh_dir), home_dir, visited, out, depth);
}

fn parse_ssh_config_content(
    content: &str,
    source_file: &str,
    ssh_dir: Option<&Path>,
    home_dir: Option<&Path>,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<SshConfigHost>,
    depth: usize,
) {
    let mut current_aliases: Vec<String> = Vec::new();
    let mut hostname: Option<String> = None;
    let mut user: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut identity_file: Option<String> = None;
    let mut proxy_jump: Option<String> = None;

    let flush = |aliases: &mut Vec<String>,
                 hostname: &mut Option<String>,
                 user: &mut Option<String>,
                 port: &mut Option<u16>,
                 identity_file: &mut Option<String>,
                 proxy_jump: &mut Option<String>,
                 out: &mut Vec<SshConfigHost>| {
        for alias in aliases.drain(..) {
            if is_wildcard_pattern(&alias) {
                continue;
            }
            out.push(SshConfigHost {
                alias,
                hostname: hostname.clone(),
                user: user.clone(),
                port: *port,
                identity_file: identity_file.clone(),
                proxy_jump: proxy_jump.clone(),
                source_file: source_file.to_string(),
            });
        }
        *hostname = None;
        *user = None;
        *port = None;
        *identity_file = None;
        *proxy_jump = None;
    };

    for raw_line in content.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key_raw, val_raw)) = split_directive(line) else {
            continue;
        };
        let key = key_raw.to_ascii_lowercase();
        let val = unquote(val_raw.trim());

        match key.as_str() {
            "include" => {
                // 按出现顺序展开 Include，避免后置 Include 抢占前序 Host 的 first-match 优先级
                if let Some(base_ssh_dir) = ssh_dir {
                    flush(
                        &mut current_aliases,
                        &mut hostname,
                        &mut user,
                        &mut port,
                        &mut identity_file,
                        &mut proxy_jump,
                        out,
                    );
                    for pat in split_quoted_tokens(val_raw) {
                        for inc in expand_include_pattern(&pat, base_ssh_dir, home_dir) {
                            if inc.is_file() {
                                parse_ssh_config_file(
                                    &inc,
                                    base_ssh_dir,
                                    home_dir,
                                    visited,
                                    out,
                                    depth + 1,
                                );
                            }
                        }
                    }
                }
            }
            "host" => {
                flush(
                    &mut current_aliases,
                    &mut hostname,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                    &mut proxy_jump,
                    out,
                );
                current_aliases = split_quoted_tokens(val_raw);
            }
            "match" => {
                flush(
                    &mut current_aliases,
                    &mut hostname,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                    &mut proxy_jump,
                    out,
                );
            }
            "hostname" if hostname.is_none() => hostname = Some(val),
            "user" if user.is_none() => user = Some(val),
            "port" if port.is_none() => port = val.parse::<u16>().ok(),
            "identityfile" if identity_file.is_none() => identity_file = Some(val),
            "proxyjump" if proxy_jump.is_none() => proxy_jump = Some(val),
            _ => {}
        }
    }

    flush(
        &mut current_aliases,
        &mut hostname,
        &mut user,
        &mut port,
        &mut identity_file,
        &mut proxy_jump,
        out,
    );
}

fn expand_include_pattern(
    pattern: &str,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let cleaned = unquote(pattern);
    let base_path = if let Some(rest) = cleaned.strip_prefix("~/") {
        home_dir
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(&cleaned))
    } else {
        let p = PathBuf::from(&cleaned);
        if p.is_absolute() {
            p
        } else {
            ssh_dir.join(p)
        }
    };

    if !cleaned.contains('*') && !cleaned.contains('?') {
        return vec![base_path];
    }

    let Some(parent) = base_path.parent() else {
        return Vec::new();
    };
    let Some(file_pat) = base_path.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matched = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if simple_glob_match(file_pat, &name) {
            matched.push(entry.path());
        }
    }
    matched.sort();
    matched
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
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

fn is_wildcard_pattern(alias: &str) -> bool {
    alias.is_empty() || alias.contains('*') || alias.contains('?') || alias.starts_with('!')
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == '#' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    if let Some((idx, _)) = line
        .char_indices()
        .find(|&(_, c)| c.is_whitespace() || c == '=')
    {
        let key = &line[..idx];
        let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        if !key.is_empty() && !rest.is_empty() {
            return Some((key, rest));
        }
    }
    None
}

fn split_quoted_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// 发现本机已安装的 WSL 发行版。返回 `(wsl_supported, distros)`。
pub fn discover_wsl_distros() -> (bool, Vec<WslDistroInfo>) {
    #[cfg(not(windows))]
    {
        (false, Vec::new())
    }

    #[cfg(windows)]
    {
        // Windows 统一经由 hidden_command 拉起，杜绝 release 桌面端闪现黑色命令行窗口
        let out = zf_vault::proc::hidden_command("wsl.exe")
            .args(["--list", "--verbose"])
            .env("WSL_UTF8", "1")
            .output();

        let Ok(output) = out else {
            return (false, Vec::new());
        };
        if !output.status.success() {
            return (true, Vec::new());
        }
        let decoded = decode_wsl_output(&output.stdout);
        (true, parse_wsl_list_verbose(&decoded))
    }
}

/// 兼容 `wsl.exe` 输出的 UTF-8（`WSL_UTF8=1`）与旧版 Windows UTF-16LE 字节流。
pub fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    // 明确 UTF-16LE BOM 或存在显著 NUL 字节占比
    let has_utf16le_bom = bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE;
    let nul_count = bytes.iter().filter(|&&b| b == 0).count();
    if has_utf16le_bom || (bytes.len() >= 4 && nul_count * 4 >= bytes.len()) {
        let start = if has_utf16le_bom { 2 } else { 0 };
        let mut u16s = Vec::with_capacity((bytes.len() - start) / 2);
        let mut i = start;
        while i + 1 < bytes.len() {
            u16s.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        return String::from_utf16_lossy(&u16s)
            .trim_start_matches('\u{feff}')
            .to_string();
    }
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .to_string()
}

/// 解析 `wsl.exe --list --verbose` 文本输出（兼容中英文表头并过滤 Docker Desktop 内部发行版）。
pub fn parse_wsl_list_verbose(raw: &str) -> Vec<WslDistroInfo> {
    let mut distros = Vec::new();
    let mut skipped_header = false;

    for line in raw.lines() {
        let cleaned = line.replace('\0', "");
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 首行通常是表头（如 `NAME STATE VERSION` 或中文 `名称 状态 版本`）
        if !skipped_header {
            skipped_header = true;
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            let looks_like_data = tokens
                .last()
                .and_then(|t| t.parse::<u32>().ok())
                .is_some();
            if !looks_like_data {
                continue;
            }
        }

        let is_default = trimmed.starts_with('*');
        let without_star = trimmed.trim_start_matches('*').trim();
        let parts: Vec<&str> = without_star.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let Ok(version) = parts[parts.len() - 1].parse::<u32>() else {
            continue;
        };
        let state = parts[parts.len() - 2].to_string();
        let name = parts[..parts.len() - 2].join(" ");
        if name.is_empty() {
            continue;
        }
        // 过滤 Docker Desktop 内部数据/代理发行版（无交互开发环境）
        let lower = name.to_ascii_lowercase();
        if lower == "docker-desktop" || lower == "docker-desktop-data" {
            continue;
        }

        distros.push(WslDistroInfo {
            name,
            state,
            version,
            is_default,
        });
    }

    distros
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_ssh_config_quotes_comments_and_wildcards() {
        let cfg = r#"
# Global defaults
Host *
    ServerAliveInterval 60
    IdentityFile ~/.ssh/id_ed25519

Host prod-dev "gpu-box"
    HostName 10.0.0.42
    User alice
    Port 2222
    IdentityFile "~/.ssh/prod key"
    ProxyJump bastion

Host *.internal !ignored-host
    User root

Host staging
    HostName=staging.internal
    User=deploy # inline comment

Match host secret-box
    HostName 192.168.99.99
"#;
        let hosts = parse_ssh_config_str(cfg, "~/.ssh/config");
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "prod-dev");
        assert_eq!(hosts[0].hostname.as_deref(), Some("10.0.0.42"));
        assert_eq!(hosts[0].user.as_deref(), Some("alice"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].identity_file.as_deref(), Some("~/.ssh/prod key"));
        assert_eq!(hosts[0].proxy_jump.as_deref(), Some("bastion"));

        assert_eq!(hosts[1].alias, "gpu-box");
        assert_eq!(hosts[1].hostname.as_deref(), Some("10.0.0.42"));

        assert_eq!(hosts[2].alias, "staging");
        assert_eq!(hosts[2].hostname.as_deref(), Some("staging.internal"));
        assert_eq!(hosts[2].user.as_deref(), Some("deploy"));
    }

    #[test]
    fn discovers_ssh_config_recursive_includes_cycle_safe_and_first_match_dedup() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ssh_dir = home.join(".ssh");
        let conf_dir = ssh_dir.join("conf.d");
        let sub_dir = ssh_dir.join("sub dir");
        fs::create_dir_all(&conf_dir).unwrap();
        fs::create_dir_all(&sub_dir).unwrap();

        // 主配置先 Include conf.d/*.conf（其中定义 alpha 与 shared），后定义 shared（应保留先出现的定义）
        let main_cfg = r#"
Include conf.d/*.conf
Include "~/.ssh/sub dir/extra.conf"

Host shared
    HostName overridden.example.com
    User wrong

Host main-only
    HostName 10.1.0.2
    User nick
"#;
        fs::write(ssh_dir.join("config"), main_cfg).unwrap();

        // 测试循环 Include 不会死循环
        fs::write(
            conf_dir.join("10-base.conf"),
            "Include config\nHost alpha\n    HostName 10.1.0.1\n    User alice\nHost shared\n    HostName first.example.com\n    User first\n",
        )
        .unwrap();
        fs::write(
            conf_dir.join("20-beta.conf"),
            "Host beta\n    HostName 10.1.0.3\n",
        )
        .unwrap();
        // 带空格路径的 Include
        fs::write(
            sub_dir.join("extra.conf"),
            "Host spaced\n    HostName 10.1.0.4\n",
        )
        .unwrap();

        let hosts = discover_ssh_config_hosts_from(&ssh_dir.join("config"), &ssh_dir, Some(home));
        let aliases: Vec<&str> = hosts.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(aliases, vec!["alpha", "shared", "beta", "spaced", "main-only"]);
        assert_eq!(
            hosts[1].hostname.as_deref(),
            Some("first.example.com"),
            "应遵循 OpenSSH first-match 语义保留先出现的定义"
        );
        assert_eq!(hosts[1].user.as_deref(), Some("first"));
    }

    #[test]
    fn parses_english_and_chinese_wsl_list_and_filters_docker() {
        let sample = "\
  NAME                   STATE           VERSION\r\n\
* Arch                   Running         2\r\n\
  Ubuntu-24.04           Stopped         2\r\n\
  docker-desktop         Running         2\r\n\
  docker-desktop-data    Stopped         2\r\n";

        let list = parse_wsl_list_verbose(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Arch");
        assert_eq!(list[0].state, "Running");
        assert_eq!(list[0].version, 2);
        assert!(list[0].is_default);

        assert_eq!(list[1].name, "Ubuntu-24.04");
        assert_eq!(list[1].state, "Stopped");
        assert!(!list[1].is_default);
    }

    #[test]
    fn decodes_utf16le_with_and_without_bom_and_chinese_header() {
        let text = "  名称       状态      版本\r\n* Debian    Running   2\r\n  DOCKER-DESKTOP Running 2\r\n";
        let mut with_bom = vec![0xFFu8, 0xFEu8];
        let mut without_bom = Vec::new();
        for cu in text.encode_utf16() {
            let le = cu.to_le_bytes();
            with_bom.extend_from_slice(&le);
            without_bom.extend_from_slice(&le);
        }

        for bytes in [&with_bom, &without_bom] {
            let decoded = decode_wsl_output(bytes);
            let list = parse_wsl_list_verbose(&decoded);
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].name, "Debian");
            assert!(list[0].is_default);
            assert_eq!(list[0].version, 2);
        }
    }
}
