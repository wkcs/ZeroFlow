//! Windows WSL 发行版发现模块（解析 `wsl.exe --list --verbose`，兼容 UTF-8 与 UTF-16LE 及中英文表头）。

use super::WslDistroInfo;

/// 发现本机已安装的 WSL 发行版。返回 `(wsl_supported, distros)`。
pub fn discover_wsl_distros() -> (bool, Vec<WslDistroInfo>) {
    #[cfg(not(windows))]
    {
        (false, Vec::new())
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let out = std::process::Command::new("wsl.exe")
            .args(["--list", "--verbose"])
            .env("WSL_UTF8", "1")
            .creation_flags(CREATE_NO_WINDOW)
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

/// 兼容 `wsl.exe` 输出的 UTF-8（WSL_UTF8=1）与旧版 Windows UTF-16LE 字节流。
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
    fn decodes_utf16le_wsl_output() {
        let text = "  名称       状态      版本\r\n* Debian    Running   2\r\n";
        let mut bytes = vec![0xFFu8, 0xFEu8];
        for cu in text.encode_utf16() {
            bytes.extend_from_slice(&cu.to_le_bytes());
        }
        let decoded = decode_wsl_output(&bytes);
        let list = parse_wsl_list_verbose(&decoded);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Debian");
        assert!(list[0].is_default);
        assert_eq!(list[0].version, 2);
    }
}
