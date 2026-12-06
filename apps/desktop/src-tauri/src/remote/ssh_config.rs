//! `~/.ssh/config` 解析器：自动发现用户已配置的 SSH 主机别名与连接参数。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use zf_workbench::state::user_home_dir;

use super::SshConfigHost;

pub fn discover_ssh_config_hosts() -> Vec<SshConfigHost> {
    let Some(home) = user_home_dir() else {
        return Vec::new();
    };
    let config_path = home.join(".ssh").join("config");
    if !config_path.is_file() {
        return Vec::new();
    }
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    parse_ssh_config_file(&config_path, &home.join(".ssh"), &mut visited, &mut out, 0);
    // 按别名去重（保留先出现的定义，符合 OpenSSH first-match 语义）
    let mut seen = HashSet::new();
    out.retain(|h| seen.insert(h.alias.clone()));
    out
}

pub fn parse_ssh_config_str(content: &str, source_file: &str) -> Vec<SshConfigHost> {
    let mut out = Vec::new();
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
            "host" => {
                flush(
                    &mut current_aliases,
                    &mut hostname,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                    &mut proxy_jump,
                    &mut out,
                );
                current_aliases = val
                    .split_whitespace()
                    .map(unquote)
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "match" => {
                flush(
                    &mut current_aliases,
                    &mut hostname,
                    &mut user,
                    &mut port,
                    &mut identity_file,
                    &mut proxy_jump,
                    &mut out,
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
        &mut out,
    );

    out
}

fn parse_ssh_config_file(
    path: &Path,
    ssh_dir: &Path,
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

    // 先解析 Include 指令（支持简单相对路径及单层 `*` 通配）
    for raw_line in raw.lines() {
        let line = strip_comment(raw_line).trim();
        let Some((k, v)) = split_directive(line) else {
            continue;
        };
        if k.eq_ignore_ascii_case("include") {
            for pat in v.split_whitespace() {
                for inc in expand_include_pattern(pat, ssh_dir) {
                    if inc.is_file() {
                        parse_ssh_config_file(&inc, ssh_dir, visited, out, depth + 1);
                    }
                }
            }
        }
    }

    let source = path.display().to_string();
    out.extend(parse_ssh_config_str(&raw, &source));
}

fn expand_include_pattern(pattern: &str, ssh_dir: &Path) -> Vec<PathBuf> {
    let cleaned = unquote(pattern);
    let base_path = if let Some(rest) = cleaned.strip_prefix("~/") {
        user_home_dir()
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

    if !cleaned.contains('*') {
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
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 {
            let Some(after) = rest.strip_prefix(part) else {
                return false;
            };
            rest = after;
        } else if idx == parts.len() - 1 {
            if !rest.ends_with(part) {
                return false;
            }
            return true;
        } else {
            let Some(pos) = rest.find(part) else {
                return false;
            };
            rest = &rest[pos + part.len()..];
        }
    }
    true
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

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_ssh_config_and_skips_wildcards() {
        let cfg = r#"
# Global defaults
Host *
    ServerAliveInterval 60
    IdentityFile ~/.ssh/id_ed25519

Host prod-dev gpu-box
    HostName 10.0.0.42
    User alice
    Port 2222
    IdentityFile "~/.ssh/prod key"
    ProxyJump bastion

Host staging
    HostName=staging.internal
    User=deploy # inline comment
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
}
