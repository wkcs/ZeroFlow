//! 跨平台活跃监听 TCP 端口探测器（供远端端口自动发现与一键转发使用）。

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use zf_store::WorkspaceRecord;

use crate::state::WorkbenchBackend;

/// 命令预览最大字符数（按 Unicode 标量截断，避免中文/多字节字符截断出错）。
#[cfg(any(target_os = "linux", target_os = "macos"))]
const COMMAND_PREVIEW_MAX_CHARS: usize = 160;

/// 批量查询 PID 元信息时单次命令行最多携带的 PID 数。
#[cfg(target_os = "macos")]
const MACOS_PID_BATCH_SIZE: usize = 128;

/// 常见系统噪声进程名（精确忽略大小写匹配，避免误伤包含同类子串的用户业务进程）。
const SYSTEM_NOISE_PROCESSES: &[&str] = &[
    "controlce",
    "controlcenter",
    "rapportd",
    "mdnsresponder",
    "systemd-resolve",
    "systemd-resolved",
];

/// 对外暴露的监听端口传输对象。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListeningPortDto {
    pub port: u16,
    pub bind_addr: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub process_name: Option<String>,
    #[serde(default)]
    pub command_preview: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    pub protocol_hint: String,
}

/// 平台探测得到的原始监听端口条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawListeningPort {
    pub port: u16,
    pub bind_addr: String,
    pub pid: Option<u32>,
    pub process_name: Option<String>,
    pub command_preview: Option<String>,
    pub cwd: Option<String>,
}

fn matches_word_token(name: &str, token: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|seg| seg == token)
}

/// 推断端口协议提示：常见 Web 开发端口标为 `http`，已知数据库/基础设施服务及非 Web 端口标为 `tcp`。
pub fn infer_protocol_hint(port: u16, process_name: Option<&str>) -> String {
    let raw_lower = process_name.unwrap_or("").trim().to_ascii_lowercase();
    let proc_lower = raw_lower.strip_suffix(".exe").unwrap_or(&raw_lower);
    let db_proc = [
        "postgres",
        "mysqld",
        "mariadbd",
        "mongod",
        "redis-server",
        "memcached",
        "sshd",
    ]
    .iter()
    .any(|k| proc_lower.contains(k));
    if db_proc || matches!(port, 22 | 3306 | 5432 | 5433 | 6379 | 27017) {
        return "tcp".to_string();
    }
    let web_proc = [
        "node", "vite", "next", "deno", "python", "uvicorn", "gunicorn", "nginx", "caddy", "ruby",
        "rails", "php", "cargo", "trunk",
    ]
    .iter()
    .any(|k| proc_lower.contains(k))
        || matches_word_token(proc_lower, "go")
        || matches_word_token(proc_lower, "bun");
    if matches!(
        port,
        80 | 443 | 3000..=3999 | 4000..=4999 | 5000..=5999 | 8000..=8999 | 9000..=9099
    ) || web_proc
    {
        "http".to_string()
    } else {
        "tcp".to_string()
    }
}

/// 解析 Linux `/proc/net/tcp` 或 `/proc/net/tcp6` 文本，提取处于 `LISTEN`（`0A`）状态的 `(地址, 端口, inode)`。
pub fn parse_linux_proc_net_tcp(content: &str, ipv6: bool) -> Vec<(String, u16, u64)> {
    let mut results = Vec::new();
    for line in content.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 || !cols[3].eq_ignore_ascii_case("0A") {
            continue;
        }
        let Some((addr_hex, port_hex)) = cols[1].split_once(':') else {
            continue;
        };
        // 严格校验 ASCII 十六进制与十进制字节，杜绝非 UTF-8 边界切片 panic 与 `+` 前缀绕过
        if port_hex.is_empty() || !port_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        if cols[9].is_empty() || !cols[9].bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(inode) = cols[9].parse::<u64>() else {
            continue;
        };
        let bind_addr = if ipv6 {
            if addr_hex.len() != 32 || !addr_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let mut bytes = [0u8; 16];
            let mut valid = true;
            for i in 0..4 {
                let start = i * 8;
                let Ok(word) = u32::from_str_radix(&addr_hex[start..start + 8], 16) else {
                    valid = false;
                    break;
                };
                bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes());
            }
            if !valid {
                continue;
            }
            Ipv6Addr::from(bytes).to_string()
        } else {
            if addr_hex.len() != 8 || !addr_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(word) = u32::from_str_radix(addr_hex, 16) else {
                continue;
            };
            Ipv4Addr::from(word.to_le_bytes()).to_string()
        };
        results.push((bind_addr, port, inode));
    }
    results
}

/// 拆分 `host:port`、`[ipv6]:port` 或 `*:port` 端点（自动剥离尾部 ` (LISTEN)` 状态标注，拒绝裸 IPv6）。
fn split_endpoint_addr_port(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw
        .trim()
        .strip_suffix(" (LISTEN)")
        .unwrap_or_else(|| raw.trim())
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    let (addr, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split_once("]:")?
    } else {
        let (addr, port_str) = trimmed.rsplit_once(':')?;
        // 拒绝未加方括号的裸 IPv6（如 `fe80::1`），防止把末段误解析为端口
        if addr.contains(':') {
            return None;
        }
        (addr, port_str)
    };
    let port_str = port_str.trim();
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 || addr.trim().is_empty() {
        return None;
    }
    Some((addr.trim().to_string(), port))
}

/// 解析 macOS `lsof -nP -iTCP -sTCP:LISTEN -F pcn` 的机器可读输出。
pub fn parse_macos_lsof_output(content: &str) -> Vec<RawListeningPort> {
    let mut results = Vec::new();
    let mut current_pid: Option<u32> = None;
    let mut current_name: Option<String> = None;

    for line in content.lines() {
        if let Some(pid_str) = line.strip_prefix('p') {
            current_pid = pid_str.trim().parse::<u32>().ok().filter(|&p| p > 0);
            // 切换到新进程上下文时重置名称，避免缺失 c 行时误沿用上一进程名称
            current_name = None;
        } else if let Some(name) = line.strip_prefix('c') {
            let trimmed = name.trim();
            current_name = (!trimmed.is_empty()).then(|| trimmed.to_string());
        } else if let Some(endpoint) = line.strip_prefix('n') {
            if let Some((bind_addr, port)) = split_endpoint_addr_port(endpoint) {
                results.push(RawListeningPort {
                    port,
                    bind_addr,
                    pid: current_pid,
                    process_name: current_name.clone(),
                    command_preview: None,
                    cwd: None,
                });
            }
        }
    }
    results
}

fn is_windows_listening_state(state: &str) -> bool {
    state.eq_ignore_ascii_case("LISTENING")
        || matches!(state, "侦听" | "正在侦听" | "监听" | "正在监听")
}

/// 解码 Windows `netstat` 原始字节流：兼容 UTF-8 与中文 CP936/GBK 控制台中的监听状态词。
#[cfg(any(target_os = "windows", test))]
fn decode_windows_netstat_bytes(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    // 优先替换更长的「正在侦听/正在监听」，避免残余前缀产生额外空格列干扰第 4 列解析
    const GBK_LISTENING_PATTERNS: &[&[u8]] = &[
        &[0xD5, 0xFD, 0xD4, 0xDA, 0xD5, 0xEC, 0xCC, 0xFD], // 正在侦听
        &[0xD5, 0xFD, 0xD4, 0xDA, 0xBC, 0xE0, 0xCC, 0xFD], // 正在监听
        &[0xD5, 0xEC, 0xCC, 0xFD],                         // 侦听
        &[0xBC, 0xE0, 0xCC, 0xFD],                         // 监听
    ];
    let mut normalized = bytes.to_vec();
    for pattern in GBK_LISTENING_PATTERNS {
        let mut out = Vec::with_capacity(normalized.len());
        let mut idx = 0;
        while idx < normalized.len() {
            if normalized[idx..].starts_with(pattern) {
                out.extend_from_slice(b"LISTENING");
                idx += pattern.len();
            } else {
                out.push(normalized[idx]);
                idx += 1;
            }
        }
        normalized = out;
    }
    String::from_utf8_lossy(&normalized).into_owned()
}

/// 解析 Windows `netstat -ano -p TCP` 文本输出（兼容英文与中文本地化监听状态）。
pub fn parse_windows_netstat_output(content: &str) -> Vec<RawListeningPort> {
    let mut results = Vec::new();
    for line in content.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        if !cols[0].eq_ignore_ascii_case("TCP") && !cols[0].eq_ignore_ascii_case("TCPV6") {
            continue;
        }
        if !is_windows_listening_state(cols[3]) {
            continue;
        }
        let Some((bind_addr, port)) = split_endpoint_addr_port(cols[1]) else {
            continue;
        };
        let pid = (!cols[4].is_empty() && cols[4].bytes().all(|b| b.is_ascii_digit()))
            .then(|| cols[4].parse::<u32>().ok().filter(|&p| p > 0))
            .flatten();
        results.push(RawListeningPort {
            port,
            bind_addr,
            pid,
            process_name: None,
            command_preview: None,
            cwd: None,
        });
    }
    results
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_path_for_match(raw: &str) -> Option<(String, bool)> {
    let trimmed = raw.trim();
    // 剥离 Windows verbatim 路径前缀 `\\?\`
    let trimmed = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return None;
    }
    let is_windows = is_windows_drive_path(trimmed)
        || (trimmed.contains('\\') && !trimmed.starts_with('/'));
    let mut norm = if is_windows {
        trimmed.replace('\\', "/").to_ascii_lowercase()
    } else {
        trimmed.to_string()
    };

    // 去掉多余尾斜杠，同时保留 POSIX 根路径 `/` 或 Windows 盘符根 `c:/`
    let is_drive_root = |s: &str| {
        let b = s.as_bytes();
        b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
    };
    while norm.len() > 1 && norm.ends_with('/') {
        if is_windows && is_drive_root(&norm) {
            break;
        }
        norm.pop();
    }
    Some((norm, is_windows))
}

fn workspace_match_len(cwd: &str, root: &str) -> Option<usize> {
    let (norm_cwd, cwd_is_win) = normalize_path_for_match(cwd)?;
    let (norm_root, root_is_win) = normalize_path_for_match(root)?;
    if cwd_is_win != root_is_win {
        return None;
    }
    if norm_root == "/" {
        return norm_cwd.starts_with('/').then_some(1);
    }
    if root_is_win && norm_root.len() == 3 && norm_root.ends_with(":/") {
        return norm_cwd.starts_with(&norm_root).then_some(3);
    }
    if norm_cwd == norm_root
        || (norm_cwd.starts_with(&norm_root) && norm_cwd.as_bytes().get(norm_root.len()) == Some(&b'/'))
    {
        Some(norm_root.len())
    } else {
        None
    }
}

/// 按目录前缀边界安全匹配工作区；嵌套工作区同时命中时返回路径最长者。
pub(crate) fn match_workspace_id(
    cwd: Option<&str>,
    workspaces: &[WorkspaceRecord],
) -> Option<String> {
    let cwd = cwd?;
    workspaces
        .iter()
        .filter_map(|ws| workspace_match_len(cwd, &ws.root_path).map(|len| (len, ws.id.as_str())))
        .max_by_key(|(len, _)| *len)
        .map(|(_, id)| id.to_string())
}

fn is_noise_process(process_name: Option<&str>) -> bool {
    let Some(name) = process_name else {
        return false;
    };
    let lower = name.trim().to_ascii_lowercase();
    SYSTEM_NOISE_PROCESSES.iter().any(|&noise| lower == noise)
}

fn entry_score(entry: &RawListeningPort) -> (bool, bool, bool, bool, bool) {
    (
        entry.pid.is_some(),
        entry.process_name.is_some(),
        entry.cwd.is_some(),
        entry.command_preview.is_some(),
        matches!(entry.bind_addr.as_str(), "127.0.0.1" | "0.0.0.0"),
    )
}

fn merge_port_entry(existing: &mut RawListeningPort, candidate: RawListeningPort) {
    let candidate_wins = entry_score(&candidate) > entry_score(existing);
    let (primary, secondary) = if candidate_wins {
        let old = std::mem::replace(existing, candidate);
        (existing, old)
    } else {
        (existing, candidate)
    };
    // 仅在同 PID 或有一方缺少 PID 时合并辅助字段，避免跨进程拼错元数据
    let compatible_pid = primary.pid == secondary.pid || primary.pid.is_none() || secondary.pid.is_none();
    if compatible_pid {
        if primary.pid.is_none() {
            primary.pid = secondary.pid;
        }
        if primary.process_name.is_none() {
            primary.process_name = secondary.process_name;
        }
        if primary.command_preview.is_none() {
            primary.command_preview = secondary.command_preview;
        }
        if primary.cwd.is_none() {
            primary.cwd = secondary.cwd;
        }
    }
}

/// 过滤噪声进程与排除端口、按端口号升序去重并补全工作区归属与协议提示。
pub(crate) fn build_listening_ports(
    raw: Vec<RawListeningPort>,
    workspaces: &[WorkspaceRecord],
    exclude_port: Option<u16>,
) -> Vec<ListeningPortDto> {
    let mut by_port: BTreeMap<u16, RawListeningPort> = BTreeMap::new();
    for entry in raw {
        if entry.port == 0 || exclude_port == Some(entry.port) {
            continue;
        }
        if is_noise_process(entry.process_name.as_deref()) {
            continue;
        }
        match by_port.get_mut(&entry.port) {
            Some(existing) => merge_port_entry(existing, entry),
            None => {
                by_port.insert(entry.port, entry);
            }
        }
    }

    by_port
        .into_values()
        .map(|item| {
            let workspace_id = match_workspace_id(item.cwd.as_deref(), workspaces);
            let protocol_hint = infer_protocol_hint(item.port, item.process_name.as_deref());
            ListeningPortDto {
                port: item.port,
                bind_addr: item.bind_addr,
                pid: item.pid,
                process_name: item.process_name,
                command_preview: item.command_preview,
                cwd: item.cwd,
                workspace_id,
                protocol_hint,
            }
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn truncate_command_preview(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let preview: String = chars.by_ref().take(COMMAND_PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{preview}…"))
    } else {
        Some(preview)
    }
}

#[cfg(target_os = "linux")]
fn collect_raw_listening_ports() -> Vec<RawListeningPort> {
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;

    let mut listeners = Vec::new();
    if let Ok(tcp4) = fs::read_to_string("/proc/net/tcp") {
        listeners.extend(parse_linux_proc_net_tcp(&tcp4, false));
    }
    if let Ok(tcp6) = fs::read_to_string("/proc/net/tcp6") {
        listeners.extend(parse_linux_proc_net_tcp(&tcp6, true));
    }
    if listeners.is_empty() {
        return Vec::new();
    }

    let mut inode_to_pid: HashMap<u64, u32> = HashMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let fd_dir = entry.path().join("fd");
            let Ok(fds) = fs::read_dir(fd_dir) else {
                continue;
            };
            for fd in fds.flatten() {
                let Ok(target) = fs::read_link(fd.path()) else {
                    continue;
                };
                let target_str = target.to_string_lossy();
                if let Some(inode_str) = target_str
                    .strip_prefix("socket:[")
                    .and_then(|s| s.strip_suffix(']'))
                {
                    if let Ok(inode) = inode_str.parse::<u64>() {
                        inode_to_pid.entry(inode).or_insert(pid);
                    }
                }
            }
        }
    }

    let mut proc_cache: HashMap<u32, (Option<String>, Option<String>, Option<String>)> =
        HashMap::new();
    let mut results = Vec::with_capacity(listeners.len());
    for (bind_addr, port, inode) in listeners {
        let pid = inode_to_pid.get(&inode).copied();
        let (process_name, command_preview, cwd) = match pid {
            Some(p) => proc_cache
                .entry(p)
                .or_insert_with(|| {
                    let proc_dir = Path::new("/proc").join(p.to_string());
                    let comm = fs::read_to_string(proc_dir.join("comm"))
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let cmdline = fs::read(proc_dir.join("cmdline")).ok().and_then(|bytes| {
                        let joined = bytes
                            .split(|&b| b == 0)
                            .filter(|part| !part.is_empty())
                            .map(|part| String::from_utf8_lossy(part).into_owned())
                            .collect::<Vec<_>>()
                            .join(" ");
                        truncate_command_preview(&joined)
                    });
                    let cwd = fs::read_link(proc_dir.join("cwd"))
                        .ok()
                        .map(|path| path.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty());
                    (comm, cmdline, cwd)
                })
                .clone(),
            None => (None, None, None),
        };
        results.push(RawListeningPort {
            port,
            bind_addr,
            pid,
            process_name,
            command_preview,
            cwd,
        });
    }
    results
}

#[cfg(target_os = "macos")]
fn collect_raw_listening_ports() -> Vec<RawListeningPort> {
    use std::collections::{BTreeSet, HashMap};

    let Ok(output) = zf_vault::proc::hidden_command("lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])
        .output()
    else {
        return Vec::new();
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut ports = parse_macos_lsof_output(&stdout);
    let pids: Vec<u32> = ports
        .iter()
        .filter_map(|p| p.pid)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if pids.is_empty() {
        return ports;
    }

    let mut pid_to_cwd: HashMap<u32, String> = HashMap::new();
    let mut pid_to_cmd: HashMap<u32, String> = HashMap::new();
    for chunk in pids.chunks(MACOS_PID_BATCH_SIZE) {
        let pid_csv = chunk
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");

        if let Ok(cwd_out) = zf_vault::proc::hidden_command("lsof")
            .args(["-a", "-p", &pid_csv, "-d", "cwd", "-Fn"])
            .output()
        {
            let text = String::from_utf8_lossy(&cwd_out.stdout);
            let mut current_pid: Option<u32> = None;
            for line in text.lines() {
                if let Some(pid_str) = line.strip_prefix('p') {
                    current_pid = pid_str.trim().parse::<u32>().ok().filter(|&p| p > 0);
                } else if let Some(path) = line.strip_prefix('n') {
                    let trimmed = path.trim();
                    if let (Some(pid), false) = (current_pid, trimmed.is_empty()) {
                        pid_to_cwd.entry(pid).or_insert_with(|| trimmed.to_string());
                    }
                }
            }
        }

        if let Ok(ps_out) = zf_vault::proc::hidden_command("ps")
            .args(["-p", &pid_csv, "-o", "pid=,command="])
            .output()
        {
            let text = String::from_utf8_lossy(&ps_out.stdout);
            for line in text.lines() {
                let trimmed = line.trim_start();
                let Some((pid_str, cmd)) = trimmed.split_once(char::is_whitespace) else {
                    continue;
                };
                if let (Ok(pid), Some(preview)) =
                    (pid_str.parse::<u32>(), truncate_command_preview(cmd))
                {
                    pid_to_cmd.entry(pid).or_insert(preview);
                }
            }
        }
    }

    for item in &mut ports {
        if let Some(pid) = item.pid {
            item.cwd = pid_to_cwd.get(&pid).cloned();
            item.command_preview = pid_to_cmd.get(&pid).cloned();
        }
    }
    ports
}

#[cfg(target_os = "windows")]
fn parse_windows_tasklist_csv(content: &str) -> std::collections::HashMap<u32, String> {
    let mut map = std::collections::HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some((name, after_name)) = rest.split_once("\",\"") else {
            continue;
        };
        let Some((pid_str, _)) = after_name.split_once('"') else {
            continue;
        };
        if let (Ok(pid), false) = (pid_str.parse::<u32>(), name.trim().is_empty()) {
            if pid > 0 {
                map.entry(pid).or_insert_with(|| name.trim().to_string());
            }
        }
    }
    map
}

#[cfg(target_os = "windows")]
fn collect_raw_listening_ports() -> Vec<RawListeningPort> {
    let mut ports = Vec::new();
    // 同时查询 TCP 与 TCPv6，避免遗漏监听在 `[::1]` / `[::]` 的 IPv6 开发服务
    for proto in ["TCP", "TCPv6"] {
        if let Ok(output) = zf_vault::proc::hidden_command("netstat")
            .args(["-ano", "-p", proto])
            .output()
        {
            let decoded = decode_windows_netstat_bytes(&output.stdout);
            ports.extend(parse_windows_netstat_output(&decoded));
        }
    }
    if ports.is_empty() {
        return ports;
    }

    let pid_to_name = zf_vault::proc::hidden_command("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .map(|out| parse_windows_tasklist_csv(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default();

    for item in &mut ports {
        if let Some(pid) = item.pid {
            item.process_name = pid_to_name.get(&pid).cloned();
        }
    }
    ports
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn collect_raw_listening_ports() -> Vec<RawListeningPort> {
    Vec::new()
}

impl WorkbenchBackend {
    /// 探测当前主机活跃监听的 TCP 端口，按端口号升序去重并自动关联所属工作区。
    pub fn svc_ports_list(
        &self,
        exclude_port: Option<u16>,
    ) -> Result<Vec<ListeningPortDto>, String> {
        let workspaces = self.svc_list_workspaces()?;
        let raw = collect_raw_listening_ports();
        Ok(build_listening_ports(raw, &workspaces, exclude_port))
    }

    /// 异步探测活跃监听 TCP 端口，将阻塞的 OS 子进程或 `/proc` 扫描卸载到 blocking 线程池。
    pub async fn svc_ports_list_async(
        &self,
        exclude_port: Option<u16>,
    ) -> Result<Vec<ListeningPortDto>, String> {
        let workspaces = self.svc_list_workspaces()?;
        let raw = tokio::task::spawn_blocking(collect_raw_listening_ports)
            .await
            .map_err(|e| format!("监听端口探测任务执行失败: {e}"))?;
        Ok(build_listening_ports(raw, &workspaces, exclude_port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use zf_store::WorkspaceRecord;

    fn make_workspace(id: &str, root_path: &str) -> WorkspaceRecord {
        WorkspaceRecord {
            id: id.to_string(),
            name: id.to_string(),
            root_path: root_path.to_string(),
            default_runtime: "codex".to_string(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 1,
            skills: vec![],
            mcps: vec![],
            hooks: vec![],
            cli_tools: vec![],
            env: BTreeMap::new(),
            worktree_config: Default::default(),
            created_at: "2027-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn parses_linux_proc_net_tcp_listen_entries() {
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 98765 1 0000000000000000 100 0 0 10 0
   1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000000000000000 100 0 0 10 0
   2: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0
";
        let parsed = parse_linux_proc_net_tcp(sample, false);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ("127.0.0.1".to_string(), 5173, 98765));
        assert_eq!(parsed[1], ("0.0.0.0".to_string(), 3000, 12345));
    }

    #[test]
    fn parses_linux_proc_net_tcp6_listen_entries_and_edge_cases() {
        let sample = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:1F40 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 22222 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0a 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0000000000000000 100 0 0 10 0
   2: 0000000000000000FFFF00000100007F:2328 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 44444 1 0000000000000000 100 0 0 10 0
   3: 00000000000000000000000000000000:0000 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 55555 1 0000000000000000 100 0 0 10 0
   4: BADHEX:1F40 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 66666 1 0000000000000000 100 0 0 10 0
";
        let parsed = parse_linux_proc_net_tcp(sample, true);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], ("::1".to_string(), 8000, 22222));
        assert_eq!(parsed[1], ("::".to_string(), 3000, 33333));
        assert_eq!(parsed[2], ("::ffff:127.0.0.1".to_string(), 9000, 44444));
    }

    #[test]
    fn parses_macos_lsof_machine_output() {
        let sample = "p12345\ncnode\nn127.0.0.1:5173\np67890\ncpython3\nn[::1]:8000\n";
        let parsed = parse_macos_lsof_output(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].bind_addr, "127.0.0.1");
        assert_eq!(parsed[0].pid, Some(12345));
        assert_eq!(parsed[0].process_name.as_deref(), Some("node"));
        assert_eq!(parsed[1].port, 8000);
        assert_eq!(parsed[1].bind_addr, "::1");
    }

    #[test]
    fn parses_macos_lsof_wildcards_multiple_ports_and_process_switch() {
        let sample = "\
p101
cvite
f12
n*:5173
n[::]:5174
p202
n127.0.0.1:8080 (LISTEN)
";
        let parsed = parse_macos_lsof_output(sample);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].bind_addr, "*");
        assert_eq!(parsed[0].pid, Some(101));
        assert_eq!(parsed[0].process_name.as_deref(), Some("vite"));

        assert_eq!(parsed[1].port, 5174);
        assert_eq!(parsed[1].bind_addr, "::");
        assert_eq!(parsed[1].pid, Some(101));
        assert_eq!(parsed[1].process_name.as_deref(), Some("vite"));

        // 新进程未出现 c 行时不得沿用上一进程名称
        assert_eq!(parsed[2].port, 8080);
        assert_eq!(parsed[2].bind_addr, "127.0.0.1");
        assert_eq!(parsed[2].pid, Some(202));
        assert_eq!(parsed[2].process_name, None);

        // 拒绝未加方括号的裸 IPv6 与带 `+` 号的端口
        let malformed = "p303\ncssh\nnfe80::1\nn127.0.0.1:+5173\n";
        assert!(parse_macos_lsof_output(malformed).is_empty());
    }

    #[test]
    fn rejects_malformed_non_ascii_linux_ipv6_and_signed_fields() {
        // 构造恰好 32 字节的非 ASCII UTF-8 字符串，验证不会在字节切片处 panic
        let non_ascii_32 = format!("{}aa", "中".repeat(10));
        assert_eq!(non_ascii_32.len(), 32);
        let sample = format!(
            "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: {non_ascii_32}:1F40 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 10001 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000001000000:+1435 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 10002 1 0000000000000000 100 0 0 10 0
   2: 00000000000000000000000001000000:1F40 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 +10003 1 0000000000000000 100 0 0 10 0
   3: +000007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 10004 1 0000000000000000 100 0 0 10 0
"
        );
        assert!(parse_linux_proc_net_tcp(&sample, true).is_empty());
        assert!(parse_linux_proc_net_tcp(&sample, false).is_empty());
    }

    #[test]
    fn parses_windows_netstat_listening_rows() {
        let sample = "\
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       4120
  TCP    [::]:3000              [::]:0                 LISTENING       8804
  TCP    127.0.0.1:5173         127.0.0.1:52010        ESTABLISHED     4120
";
        let parsed = parse_windows_netstat_output(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].pid, Some(4120));
        assert_eq!(parsed[1].port, 3000);
        assert_eq!(parsed[1].bind_addr, "::");
    }

    #[test]
    fn parses_windows_netstat_localized_chinese_and_gbk_bytes() {
        let sample = "\
活动连接

  协议  本地地址               外部地址               状态           PID
  TCP    127.0.0.1:5173         0.0.0.0:0              正在侦听       4120
  TCP    0.0.0.0:3001           0.0.0.0:0              侦听           5100
  TCPv6  [::1]:8080             [::]:0                 正在监听       6200
  TCP    0.0.0.0:9090           0.0.0.0:0              listening      0
  TCP2   0.0.0.0:9091           0.0.0.0:0              LISTENING      9999
  TCP    127.0.0.1:5174         0.0.0.0:0              SYN_SENT       7300
  TCP    127.0.0.1:5175         127.0.0.1:52010        已建立         4120
";
        let parsed = parse_windows_netstat_output(sample);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].pid, Some(4120));
        assert_eq!(parsed[1].port, 3001);
        assert_eq!(parsed[1].pid, Some(5100));
        assert_eq!(parsed[2].port, 8080);
        assert_eq!(parsed[2].bind_addr, "::1");
        assert_eq!(parsed[3].port, 9090);
        assert_eq!(parsed[3].pid, None);

        // 模拟中文 Windows CP936/GBK 控制台输出的「正在侦听」字节序列
        let mut gbk_bytes = b"  TCP    127.0.0.1:4321         0.0.0.0:0              ".to_vec();
        gbk_bytes.extend_from_slice(&[0xD5, 0xFD, 0xD4, 0xDA, 0xD5, 0xEC, 0xCC, 0xFD]);
        gbk_bytes.extend_from_slice(b"       8888\r\n");
        let decoded = decode_windows_netstat_bytes(&gbk_bytes);
        let parsed_gbk = parse_windows_netstat_output(&decoded);
        assert_eq!(parsed_gbk.len(), 1);
        assert_eq!(parsed_gbk[0].port, 4321);
        assert_eq!(parsed_gbk[0].pid, Some(8888));
    }

    #[test]
    fn matches_workspace_path_boundaries_and_prefers_longest_prefix() {
        let workspaces = vec![
            make_workspace("ws-app", "/app"),
            make_workspace("ws-web", "/app/apps/web"),
            make_workspace("ws-win", r"C:\work\app"),
        ];

        assert_eq!(match_workspace_id(Some("/app"), &workspaces).as_deref(), Some("ws-app"));
        assert_eq!(match_workspace_id(Some("/app/"), &workspaces).as_deref(), Some("ws-app"));
        assert_eq!(match_workspace_id(Some("/app/src"), &workspaces).as_deref(), Some("ws-app"));
        // 避免前缀误匹配 /app -> /app2
        assert_eq!(match_workspace_id(Some("/app2"), &workspaces), None);
        assert_eq!(match_workspace_id(Some("/app2/src"), &workspaces), None);
        // 嵌套工作区取最长前缀
        assert_eq!(
            match_workspace_id(Some("/app/apps/web/dist"), &workspaces).as_deref(),
            Some("ws-web")
        );
        // Windows 路径边界与盘符大小写无关
        assert_eq!(
            match_workspace_id(Some(r"c:\work\app\frontend"), &workspaces).as_deref(),
            Some("ws-win")
        );
        assert_eq!(match_workspace_id(Some(r"C:\work\app2\frontend"), &workspaces), None);
        assert_eq!(
            match_workspace_id(Some(r"\\?\C:\work\app\frontend"), &workspaces).as_deref(),
            Some("ws-win")
        );
        assert_eq!(match_workspace_id(Some(r"\\?\C:\work\app2\frontend"), &workspaces), None);
        assert_eq!(match_workspace_id(None, &workspaces), None);
        assert_eq!(match_workspace_id(Some(""), &workspaces), None);
    }

    #[test]
    fn deduplicates_filters_noise_excludes_port_and_sorts_ascending() {
        let workspaces = vec![make_workspace("ws-1", "/srv/demo")];
        let raw = vec![
            // 系统噪声进程过滤
            RawListeningPort {
                port: 5000,
                bind_addr: "*".to_string(),
                pid: Some(100),
                process_name: Some("ControlCe".to_string()),
                command_preview: None,
                cwd: None,
            },
            RawListeningPort {
                port: 5353,
                bind_addr: "*".to_string(),
                pid: Some(101),
                process_name: Some("mDNSResponder".to_string()),
                command_preview: None,
                cwd: None,
            },
            RawListeningPort {
                port: 49152,
                bind_addr: "*".to_string(),
                pid: Some(102),
                process_name: Some("rapportd".to_string()),
                command_preview: None,
                cwd: None,
            },
            RawListeningPort {
                port: 53,
                bind_addr: "127.0.0.53".to_string(),
                pid: Some(103),
                process_name: Some("systemd-resolve".to_string()),
                command_preview: None,
                cwd: None,
            },
            // exclude_port 过滤
            RawListeningPort {
                port: 9527,
                bind_addr: "127.0.0.1".to_string(),
                pid: Some(200),
                process_name: Some("zf".to_string()),
                command_preview: None,
                cwd: Some("/srv/demo".to_string()),
            },
            // 同端口去重：优先保留有 PID/process_name 的记录并合并 cwd
            RawListeningPort {
                port: 8080,
                bind_addr: "::".to_string(),
                pid: None,
                process_name: None,
                command_preview: None,
                cwd: None,
            },
            RawListeningPort {
                port: 8080,
                bind_addr: "127.0.0.1".to_string(),
                pid: Some(300),
                process_name: Some("python3".to_string()),
                command_preview: Some("python3 -m http.server 8080".to_string()),
                cwd: None,
            },
            RawListeningPort {
                port: 8080,
                bind_addr: "::1".to_string(),
                pid: Some(300),
                process_name: None,
                command_preview: None,
                cwd: Some("/srv/demo/api".to_string()),
            },
            // 更小端口应排在前面，且不应误伤名称仅包含噪声词的普通进程
            RawListeningPort {
                port: 5432,
                bind_addr: "127.0.0.1".to_string(),
                pid: Some(400),
                process_name: Some("postgres".to_string()),
                command_preview: None,
                cwd: Some("/srv/demo2".to_string()),
            },
            RawListeningPort {
                port: 3000,
                bind_addr: "127.0.0.1".to_string(),
                pid: Some(500),
                process_name: Some("my-rapportd-mock".to_string()),
                command_preview: None,
                cwd: Some("/srv/demo".to_string()),
            },
        ];

        let out = build_listening_ports(raw, &workspaces, Some(9527));
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].port, 3000);
        assert_eq!(out[0].workspace_id.as_deref(), Some("ws-1"));
        assert_eq!(out[0].protocol_hint, "http");

        assert_eq!(out[1].port, 5432);
        assert_eq!(out[1].workspace_id, None);
        assert_eq!(out[1].protocol_hint, "tcp");

        assert_eq!(out[2].port, 8080);
        assert_eq!(out[2].bind_addr, "127.0.0.1");
        assert_eq!(out[2].pid, Some(300));
        assert_eq!(out[2].process_name.as_deref(), Some("python3"));
        assert_eq!(
            out[2].command_preview.as_deref(),
            Some("python3 -m http.server 8080")
        );
        assert_eq!(out[2].cwd.as_deref(), Some("/srv/demo/api"));
        assert_eq!(out[2].workspace_id.as_deref(), Some("ws-1"));
        assert_eq!(out[2].protocol_hint, "http");
    }

    #[test]
    fn infers_protocol_hint_for_web_and_tcp_ports() {
        assert_eq!(infer_protocol_hint(5173, None), "http");
        assert_eq!(infer_protocol_hint(8080, Some("custom-bin")), "http");
        assert_eq!(infer_protocol_hint(12345, Some("node")), "http");
        assert_eq!(infer_protocol_hint(5432, Some("postgres")), "tcp");
        assert_eq!(infer_protocol_hint(6379, Some("redis-server")), "tcp");
        assert_eq!(infer_protocol_hint(27017, Some("mongod")), "tcp");
        assert_eq!(infer_protocol_hint(5432, None), "tcp");
        assert_eq!(infer_protocol_hint(12345, Some("go")), "http");
        assert_eq!(infer_protocol_hint(12345, Some("go.exe")), "http");
        assert_eq!(infer_protocol_hint(12345, Some("bun")), "http");
        assert_eq!(infer_protocol_hint(12345, Some("bun.exe")), "http");
        assert_eq!(infer_protocol_hint(12345, Some("ubuntu")), "tcp");
        assert_eq!(infer_protocol_hint(12345, Some("bundle")), "tcp");
        assert_eq!(infer_protocol_hint(5432, Some("postgres.exe")), "tcp");
        assert_eq!(infer_protocol_hint(12345, Some("my-mongo-tool")), "tcp");
    }

    #[tokio::test]
    async fn dispatches_ports_list_rpc_params_validation_and_execution() {
        let tmp = tempfile::TempDir::new().unwrap();
        let data_dir = tmp.path().join("data");
        let empty_builtins = tmp.path().join("builtins");
        std::fs::create_dir_all(&empty_builtins).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, empty_builtins)
            .await
            .unwrap();

        let from_null = crate::dispatch_rpc(&backend, "ports_list", serde_json::Value::Null)
            .await
            .unwrap();
        assert!(from_null.is_array());

        let from_empty = crate::dispatch_rpc(&backend, "ports_list", serde_json::json!({}))
            .await
            .unwrap();
        assert!(from_empty.is_array());

        let excluded = crate::dispatch_rpc(
            &backend,
            "ports_list",
            serde_json::json!({ "exclude_port": 5173 }),
        )
        .await
        .unwrap();
        let items: Vec<ListeningPortDto> = serde_json::from_value(excluded).unwrap();
        assert!(items.iter().all(|item| item.port != 5173));

        let err = crate::dispatch_rpc(
            &backend,
            "ports_list",
            serde_json::json!({ "unexpected": true }),
        )
        .await
        .unwrap_err();
        assert!(err.contains("RPC 参数解析失败"));
    }
}
