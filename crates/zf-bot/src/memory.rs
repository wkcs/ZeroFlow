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
use zf_contracts::prompts::{
    render_prompt_with_home, BotChannelBindingVm, BotPromptSectionVm, BotSystemPromptVm,
    PromptTemplate,
};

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

/// 解析提示词模板覆写根目录（优先 `ZEROFLOW_HOME`，回退 `$data_dir/bots/<bot_id>` 上两级目录）。
pub fn resolve_prompt_home(bot_dir: &Path) -> Option<PathBuf> {
    if let Ok(home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    bot_dir.parent().and_then(|p| p.parent()).map(Path::to_path_buf)
}

/// 组装 Bot 系统提示词：通过 `bot/system_prompt.md.j2` 强类型模板渲染，支持三级覆写。
/// 遵守零写死角色原则：仅注入用户自身编写的内容与客观运行边界。
pub fn assemble_system_prompt(bot_dir: &Path, cfg: &BotConfig, session_scope: &str) -> String {
    let description = Some(cfg.description.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let response_style = cfg
        .work_mode
        .response_style
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut memory_sections = Vec::new();
    for (file, heading) in [
        ("SOUL.md", "身份与风格（SOUL.md）"),
        ("USER.md", "协作对象偏好（USER.md）"),
        ("POLICY.md", "行为准则（POLICY.md）"),
        ("MEMORY.md", "长期记忆（MEMORY.md）"),
    ] {
        if let Ok(content) = read_memory_file(bot_dir, file) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                memory_sections.push(BotPromptSectionVm {
                    heading: heading.to_string(),
                    content: trimmed.to_string(),
                });
            }
        }
    }

    // 收集 `extra_instructions/*.md`
    let mut extra_instructions = Vec::new();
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
                        extra_instructions.push(BotPromptSectionVm {
                            heading: format!("附加说明（{name}）"),
                            content: trimmed.to_string(),
                        });
                    }
                }
            }
        }
    }

    let channel_bindings = cfg
        .channel_bindings
        .iter()
        .map(|cb| BotChannelBindingVm {
            account_id: cb.account_id.clone(),
            dm_policy: format!("{:?}", cb.dm_policy),
            group_policy: format!("{:?}", cb.group_policy),
            is_primary: cb.is_primary,
        })
        .collect();

    let vm = BotSystemPromptVm {
        bot_id: cfg.id.clone(),
        bot_name: cfg.name.clone(),
        session_scope: session_scope.to_string(),
        is_room_scope: session_scope.starts_with("room:"),
        description,
        response_style,
        memory_sections,
        extra_instructions,
        channel_bindings,
    };

    let home = resolve_prompt_home(bot_dir);
    render_prompt_with_home(home.as_deref(), PromptTemplate::BotSystemPrompt, &vm).text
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

    #[test]
    fn assemble_system_prompt_respects_user_override_template() {
        let home = tempfile::tempdir().unwrap();
        let bot_dir = home.path().join("bots").join("helper-ov");
        let cfg = BotConfig::new_blank("helper-ov", "覆写测试助手");
        init_bot_home_files(&bot_dir, &cfg).unwrap();

        let tpl_path = home
            .path()
            .join("prompts")
            .join(PromptTemplate::BotSystemPrompt.rel_path());
        std::fs::create_dir_all(tpl_path.parent().unwrap()).unwrap();
        std::fs::write(
            &tpl_path,
            "CUSTOM_BOT={{ bot_name }} ({{ bot_id }}) scope={{ session_scope }}",
        )
        .unwrap();

        // 若外部设置 ZEROFLOW_HOME 会影响优先路径，这里直接通过 render_prompt_with_home 验证并测试无 env 时推导
        let prev = std::env::var_os("ZEROFLOW_HOME");
        std::env::remove_var("ZEROFLOW_HOME");
        let rendered = assemble_system_prompt(&bot_dir, &cfg, "room:r9");
        if let Some(val) = prev {
            std::env::set_var("ZEROFLOW_HOME", val);
        }
        assert_eq!(rendered, "CUSTOM_BOT=覆写测试助手 (helper-ov) scope=room:r9");
    }
}
