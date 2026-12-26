//! 双形态 Skill 挂载包构建器：同时生成 `flat/`（Codex / OpenCode）与 `plugin/`（Claude --add-dir）。
//! 强不变量：`plugin/` 与 `flat/` 内绝不包含 `settings.json` / `CLAUDE.md` / `AGENTS.md` / `.mcp.json`；保留脚本可执行权限。

use std::fs;
use std::path::{Path, PathBuf};

use zf_contracts::zeroflow_runtime::types::SkillRootSpec;

use super::{ExecEnvError, ResolvedSkillContent};

/// 单个已打包技能的渐进披露元数据（绝不包含正文）。
#[derive(Debug, Clone)]
pub struct BundledSkillMeta {
    pub id: String,
    pub description: String,
    pub mandatory: bool,
    pub skill_md_path: PathBuf,
    pub bundled_resources: Vec<String>,
}

/// 双形态技能挂载包构建产物。
#[derive(Debug, Clone)]
pub struct BuiltSkillBundle {
    pub root_spec: SkillRootSpec,
    pub skills: Vec<BundledSkillMeta>,
}

/// 在 `stage_dir/skills-bundle/` 下构建 `flat/` 与 `plugin/` 双形态技能挂载包。
pub fn build_skill_bundle(
    stage_dir: &Path,
    mandatory_skill_ids: &[String],
    resolved_skills: &[ResolvedSkillContent],
    package_root: Option<&Path>,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Result<BuiltSkillBundle, ExecEnvError> {
    let bundle_root = stage_dir.join("skills-bundle");
    let flat_dir = bundle_root.join("flat");
    let plugin_dir = bundle_root.join("plugin");
    let claude_skills_dir = plugin_dir.join(".claude").join("skills");
    let generic_skills_dir = plugin_dir.join("skills");

    fs::create_dir_all(&flat_dir)?;
    fs::create_dir_all(&claude_skills_dir)?;
    fs::create_dir_all(&generic_skills_dir)?;

    let mut metas = Vec::new();
    let mut seen_safe_names = std::collections::HashSet::new();

    for sk in mandatory_skill_ids {
        let resolved_item = resolved_skills.iter().find(|s| s.id == *sk);
        let fallback_dir = find_skill_dir_on_disk(sk, package_root, workspace_root, builtins_root);
        let source_dir = resolved_item
            .and_then(|s| s.source_dir.as_ref())
            .filter(|d| d.is_dir())
            .cloned()
            .or(fallback_dir);

        let content_opt = resolved_item
            .map(|s| s.content_md.clone())
            .filter(|c| !c.trim().is_empty())
            .or_else(|| {
                source_dir
                    .as_ref()
                    .map(|d| d.join("SKILL.md"))
                    .filter(|p| p.is_file())
                    .and_then(|p| fs::read_to_string(&p).ok())
            });

        let Some(content) = content_opt else {
            continue;
        };

        let safe_name = sanitize_skill_dir_name(sk);
        if !seen_safe_names.insert(safe_name.clone()) {
            continue;
        }
        let dest = flat_dir.join(&safe_name);
        fs::create_dir_all(&dest)?;
        if let Some(src) = source_dir.as_ref().filter(|d| d.is_dir()) {
            copy_dir_preserving_exec(src, &dest)?;
        }
        let skill_md_path = dest.join("SKILL.md");
        fs::write(&skill_md_path, &content)?;

        // 构建双形态链接：plugin/.claude/skills/<safe_name> 与 plugin/skills/<safe_name>
        link_or_copy_dir(&dest, &claude_skills_dir.join(&safe_name))?;
        link_or_copy_dir(&dest, &generic_skills_dir.join(&safe_name))?;

        let description = extract_skill_description(&content);
        let bundled_resources = collect_bundled_resources(&dest, 16);
        metas.push(BundledSkillMeta {
            id: sk.clone(),
            description,
            mandatory: true,
            skill_md_path,
            bundled_resources,
        });
    }

    Ok(BuiltSkillBundle {
        root_spec: SkillRootSpec {
            id: "zeroflow-node-skills".into(),
            root_dir: flat_dir.display().to_string(),
            plugin_dir: plugin_dir.display().to_string(),
        },
        skills: metas,
    })
}

/// 从 SKILL.md YAML frontmatter 中提取 `description`（截取 ≤ 120 字）。
pub fn extract_skill_description(md: &str) -> String {
    let trimmed = md.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            for line in fm.lines() {
                if let Some(val) = line.trim().strip_prefix("description:") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'').trim();
                    if !clean.is_empty() {
                        return truncate_chars(clean, 120);
                    }
                }
            }
        }
    }
    for line in trimmed.lines() {
        let l = line.trim().trim_start_matches('#').trim();
        if !l.is_empty() && !l.starts_with("---") {
            return truncate_chars(l, 120);
        }
    }
    "执行前先读取该技能的 SKILL.md 并严格遵循".into()
}

/// 将技能 ID 清洗为安全的单段目录名（替换 `:` / `/` / `\`，阻断 `..` 路径穿越）。
fn sanitize_skill_dir_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push_str("__");
        }
    }
    let cleaned = out.replace("..", "__");
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "skill".into()
    } else {
        trimmed.to_string()
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn copy_dir_preserving_exec(src: &Path, dst: &Path) -> Result<(), ExecEnvError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // 绝不把外部配置类文件或巨型无关目录混入技能包
        if matches!(
            name_str.as_ref(),
            "settings.json" | "CLAUDE.md" | "AGENTS.md" | ".mcp.json" | ".git" | "node_modules"
        ) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::metadata(&src_path)?;
        if meta.is_dir() {
            copy_dir_preserving_exec(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode();
                if mode & 0o111 != 0 {
                    let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode));
                } else if is_executable_skill_file(&dst_path) {
                    let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable_skill_file(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    if norm.contains("/scripts/") || norm.ends_with(".sh") {
        return true;
    }
    if let Ok(mut f) = fs::File::open(path) {
        use std::io::Read;
        let mut head = [0u8; 2];
        if f.read(&mut head).ok() == Some(2) && head == *b"#!" {
            return true;
        }
    }
    false
}

fn link_or_copy_dir(src: &Path, dst: &Path) -> Result<(), ExecEnvError> {
    if dst.symlink_metadata().is_ok() {
        return Ok(());
    }
    let target = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, dst)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(&target, dst).is_ok() {
            return Ok(());
        }
        copy_dir_preserving_exec(src, dst)
    }
}

fn collect_bundled_resources(dir: &Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, cur: &Path, out: &mut Vec<String>, limit: usize) {
        if out.len() >= limit {
            return;
        }
        let Ok(rd) = fs::read_dir(cur) else {
            return;
        };
        let mut items: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        items.sort();
        for p in items {
            if out.len() >= limit {
                break;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                walk(base, &p, out, limit);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(base) {
                    let s = rel.display().to_string().replace('\\', "/");
                    if s != "SKILL.md" {
                        out.push(s);
                    }
                }
            }
        }
    }
    walk(dir, dir, &mut out, limit);
    out
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn find_skill_dir_on_disk(
    skill_id: &str,
    package_root: Option<&Path>,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Option<PathBuf> {
    let (_, bare) = zf_contracts::split_namespaced_id(skill_id);
    let mut candidates = Vec::new();
    if let Some(pkg) = package_root {
        candidates.push(pkg.join("skills").join(bare));
        if bare != skill_id {
            candidates.push(pkg.join("skills").join(skill_id));
        }
    }
    candidates.push(workspace_root.join(".zeroflow").join("skills").join(bare));
    candidates.push(workspace_root.join(".agents").join("skills").join(bare));
    if let Some(zf_home) = std::env::var_os("ZEROFLOW_HOME").map(PathBuf::from) {
        candidates.push(zf_home.join("skills").join(bare));
    }
    if let Some(home) = user_home_dir() {
        candidates.push(home.join(".zeroflow").join("skills").join(bare));
        candidates.push(home.join(".agents").join("skills").join(bare));
    }
    candidates.push(builtins_root.join("builtins").join("skills").join(bare));
    candidates
        .into_iter()
        .find(|d| d.is_dir() && d.join("SKILL.md").is_file())
}
