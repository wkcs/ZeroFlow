//! Bot 透明文件化长期记忆（`One-Memory-Per-Bot`）与安全读写管理。
//!
//! 目录结构（位于 `$ZF_HOME/bots/<bot_id>/`）：
//! - `SOUL.md` / `USER.md` / `POLICY.md` / `MEMORY.md` / `HEARTBEAT.md`
//! - `memory/YYYY-MM-DD.md`（每日情景日志）
//! - `extra_instructions/*.md`（用户自定义附加说明）
//! - `runtime/`（受管会话映射与短期缓存）

use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use zf_contracts::bot::BotConfig;

/// 核心顶层记忆文件清单（初始化时写入中性空白骨架，绝不预设业务角色）。
pub const CORE_MEMORY_FILES: &[&str] = &[
    "SOUL.md",
    "USER.md",
    "POLICY.md",
    "MEMORY.md",
    "HEARTBEAT.md",
];

/// 初始化新建 Bot 的宿主目录与中性空白记忆文件（幂等：不覆盖已有内容）。
pub fn init_bot_home_files(bot_dir: &Path, cfg: &BotConfig) -> Result<(), String> {
    fs::create_dir_all(bot_dir.join("memory"))
        .map_err(|e| format!("创建 Bot memory 目录失败: {e}"))?;
    fs::create_dir_all(bot_dir.join("extra_instructions"))
        .map_err(|e| format!("创建 Bot extra_instructions 目录失败: {e}"))?;
    fs::create_dir_all(bot_dir.join("runtime"))
        .map_err(|e| format!("创建 Bot runtime 目录失败: {e}"))?;

    let defaults: [(&str, String); 5] = [
        (
            "SOUL.md",
            format!(
                "# {}\n\n（在此自由定义该助手的身份、语气、沟通风格与关注重点。ZeroFlow 不预设固定角色。）\n",
                cfg.name
            ),
        ),
        (
            "USER.md",
            "# 协作对象偏好\n\n（记录主人的工作习惯、偏好表达方式、常用术语与关键联系人。）\n"
                .to_string(),
        ),
        (
            "POLICY.md",
            "# 行为准则与决策边界\n\n（在此补充语义层面的自主判断原则；硬性权限边界以 bot.toml 中的 `[autonomy]` 与 `[scopes]` 为准。）\n"
                .to_string(),
        ),
        (
            "MEMORY.md",
            "# 长期记忆\n\n（记录跨会话持续有效的事实、约定与项目上下文。）\n".to_string(),
        ),
        (
            "HEARTBEAT.md",
            "# 周期自检清单\n\n（仅在启用 heartbeat 模式时读取。若无需打扰用户，回复 `HEARTBEAT_OK`。）\n"
                .to_string(),
        ),
    ];

    for (name, content) in defaults {
        let p = bot_dir.join(name);
        if !p.exists() {
            fs::write(&p, content).map_err(|e| format!("初始化 {name} 失败: {e}"))?;
        }
    }
    Ok(())
}

/// 严格校验相对记忆文件路径，防止 `..`、绝对路径或访问 `runtime/`/`bot.toml` 以外的宿主文件。
pub fn validate_memory_rel_path(rel_path: &str) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err("记忆文件路径不能为空".into());
    }
    if trimmed.starts_with('/') || trimmed.contains('\0') {
        return Err(format!("非法记忆文件路径 `{rel_path}`：禁止绝对路径或空字符"));
    }
    let path = Path::new(&trimmed);
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => normalized.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("非法记忆文件路径 `{rel_path}`：禁止目录逃逸"));
            }
        }
    }
    let norm_str = normalized.to_string_lossy().replace('\\', "/");
    let allowed = CORE_MEMORY_FILES.contains(&norm_str.as_str())
        || norm_str.starts_with("memory/")
        || norm_str.starts_with("extra_instructions/");
    if !allowed {
        return Err(format!(
            "路径 `{norm_str}` 不在允许的记忆范围内（仅支持核心 .md 文件、`memory/` 与 `extra_instructions/`）"
        ));
    }
    if !norm_str.ends_with(".md") {
        return Err(format!("记忆文件 `{norm_str}` 必须为 `.md` 文本文件"));
    }
    Ok(normalized)
}

/// 列出 Bot 目录下全部可读记忆文件（相对路径有序）。
pub fn list_memory_files(bot_dir: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for name in CORE_MEMORY_FILES {
        if bot_dir.join(name).is_file() {
            files.push((*name).to_string());
        }
    }
    for sub in ["memory", "extra_instructions"] {
        let dir = bot_dir.join(sub);
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut sub_files = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                            if fname.ends_with(".md") {
                                sub_files.push(format!("{sub}/{fname}"));
                            }
                        }
                    }
                }
                sub_files.sort();
                files.extend(sub_files);
            }
        }
    }
    Ok(files)
}

/// 读取指定记忆文件。
pub fn read_memory_file(bot_dir: &Path, rel_path: &str) -> Result<String, String> {
    let rel = validate_memory_rel_path(rel_path)?;
    let full = bot_dir.join(rel);
    if !full.is_file() {
        return Err(format!("记忆文件 `{rel_path}` 不存在"));
    }
    fs::read_to_string(&full).map_err(|e| format!("读取记忆文件 `{rel_path}` 失败: {e}"))
}

/// 写入指定记忆文件（父目录自动创建，校验防越界）。
pub fn write_memory_file(bot_dir: &Path, rel_path: &str, content: &str) -> Result<(), String> {
    let rel = validate_memory_rel_path(rel_path)?;
    let full = bot_dir.join(&rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建记忆目录失败: {e}"))?;
    }
    fs::write(&full, content).map_err(|e| format!("写入记忆文件 `{rel_path}` 失败: {e}"))
}

/// 追加一条当日情景日志到 `memory/YYYY-MM-DD.md`。
pub fn append_daily_log(bot_dir: &Path, entry: &str) -> Result<String, String> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let ts = Utc::now().format("%H:%M:%S").to_string();
    let rel = format!("memory/{today}.md");
    let full = bot_dir.join(&rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 memory 目录失败: {e}"))?;
    }
    let mut existing = if full.is_file() {
        fs::read_to_string(&full).unwrap_or_default()
    } else {
        format!("# {today} 日志\n\n")
    };
    existing.push_str(&format!("- [{ts}] {}\n", entry.trim()));
    fs::write(&full, existing).map_err(|e| format!("写入当日日志失败: {e}"))?;
    Ok(rel)
}

/// 组装 Bot 系统提示词：将核心透明记忆与额外说明拼装为高信噪比上下文。
/// 遵守零写死角色原则：仅注入用户自身编写的内容与客观运行边界。
pub fn assemble_system_prompt(bot_dir: &Path, cfg: &BotConfig, session_scope: &str) -> String {
    let mut sections = Vec::new();
    sections.push(format!(
        "你运行在 ZeroFlow Bot 底座上。\n- Bot ID: `{}`\n- 显示名称: `{}`\n- 当前会话作用域: `{}`\n- 作用域提示: 仅在授权工作区与工作流范围内操作；不得擅自绕过策略或调用原生提问工具。{}",
        cfg.id,
        cfg.name,
        session_scope,
        if session_scope.starts_with("room:") {
            "\n- 群聊对等协作规则: 群聊中人类成员与助手角色对等。需要人类确认、查看或决策时，请直接在回复中使用 `@显示名称`（例如 `@主人`）提及对方；需要其他助手接力时同样使用 `@助手显示名称`，不要在回复中裸露内部 ID。"
        } else {
            ""
        }
    ));

    if !cfg.description.trim().is_empty() {
        sections.push(format!("## 简介\n{}", cfg.description.trim()));
    }
    if let Some(style) = cfg
        .work_mode
        .response_style
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(format!("## 表达风格偏好\n{style}"));
    }

    for (file, heading) in [
        ("SOUL.md", "身份与风格（SOUL.md）"),
        ("USER.md", "协作对象偏好（USER.md）"),
        ("POLICY.md", "行为准则（POLICY.md）"),
        ("MEMORY.md", "长期记忆（MEMORY.md）"),
    ] {
        if let Ok(content) = read_memory_file(bot_dir, file) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                sections.push(format!("## {heading}\n{trimmed}"));
            }
        }
    }

    // 注入 `extra_instructions/*.md`
    let extra_dir = bot_dir.join("extra_instructions");
    if extra_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&extra_dir) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for p in paths {
                if let Ok(content) = fs::read_to_string(&p) {
                    let trimmed = content.trim();
                    if !trimmed.is_empty() {
                        let name = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("extra.md");
                        sections.push(format!("## 附加说明（{name}）\n{trimmed}"));
                    }
                }
            }
        }
    }

    if !cfg.channel_bindings.is_empty() {
        let mut ch_lines = vec!["## 已绑定的外部 IM 通道账号".to_string()];
        for cb in &cfg.channel_bindings {
            ch_lines.push(format!(
                "- `{}`（私聊策略: `{:?}`，群聊策略: `{:?}`，主通道: {}）",
                cb.account_id, cb.dm_policy, cb.group_policy, cb.is_primary
            ));
        }
        sections.push(ch_lines.join("\n"));
    }

    sections.push(
        "## 可用控制面能力（<zeroflow_bot_capabilities>）\n\
         - 全局态势与推进：`zf ctl overview` / `flows` / `inspect-flow` / `start-flow` / `steer-flow` / `recover-flow` / `approvals`\n\
         - 工作流优化闭环：`zf ctl optimize-workflow --bot <id> --workflow <wf_id>` / `metrics` / `rsi`\n\
         - 行动项与群聊协同：`zf action add/list/update/done`、`zf room create/invite/send/delegate/archive`\n\
         - 外部 IM 主动联系与发消息（`--to` 支持 `ou_` 用户 ID 私聊或 `oc_` 群 ID 群聊）：\n\
           - `zf channel contacts [--account <id>]`（查看最近互动过的外部联系人与已批准配对用户）\n\
           - `zf channel lookup-users --account <id> <姓名或关键词>`（查询通讯录中的 `open_id`）\n\
           - `zf channel pairing list`（查看陌生私聊配对记录与 `external_user_id`）\n\
           - `zf channel send --account <id> --to <open_id|chat_id> \"<消息内容>\"`（或用 `--bot <bot_id>` 自动选用主绑定账号直接发送）\n\
         - 涉及外部建群、发消息、审批或修改工作流时必须经策略护栏与人工确认。"
            .to_string(),
    );

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_path_traversal_and_non_memory_files() {
        assert!(validate_memory_rel_path("../secret.md").is_err());
        assert!(validate_memory_rel_path("memory/../../etc/passwd").is_err());
        assert!(validate_memory_rel_path("/abs/SOUL.md").is_err());
        assert!(validate_memory_rel_path("bot.toml").is_err());
        assert!(validate_memory_rel_path("runtime/sessions.json").is_err());
        assert!(validate_memory_rel_path("memory/note.txt").is_err());

        assert!(validate_memory_rel_path("SOUL.md").is_ok());
        assert!(validate_memory_rel_path("memory/2026-12-30.md").is_ok());
        assert!(validate_memory_rel_path("extra_instructions/domain.md").is_ok());
    }

    #[test]
    fn init_read_write_and_assemble_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = BotConfig::new_blank("helper", "测试助手");
        init_bot_home_files(dir.path(), &cfg).unwrap();

        let files = list_memory_files(dir.path()).unwrap();
        assert_eq!(files.len(), CORE_MEMORY_FILES.len());

        write_memory_file(dir.path(), "SOUL.md", "简洁、直接、以事实为依据。").unwrap();
        write_memory_file(dir.path(), "extra_instructions/rule.md", "优先检查日志。").unwrap();
        let log_rel = append_daily_log(dir.path(), "完成 M1 骨架初始化").unwrap();
        assert!(log_rel.starts_with("memory/"));

        let prompt = assemble_system_prompt(dir.path(), &cfg, "desktop:main");
        assert!(prompt.contains("简洁、直接、以事实为依据。"));
        assert!(prompt.contains("优先检查日志。"));
        assert!(prompt.contains("desktop:main"));
    }
}
