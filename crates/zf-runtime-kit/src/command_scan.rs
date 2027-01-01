//! 本地 Markdown 命令与 Prompt 递归扫描器、YAML Frontmatter 轻量解析及命令分类。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor;

/// 命令扫描最大目录深度。
pub const MAX_SCAN_DEPTH: usize = 4;

/// 单个命令文件体积上限（256 KB）。
pub const MAX_COMMAND_FILE_BYTES: u64 = 256 * 1024;

/// 递归扫描时跳过的构建/依赖/版本控制目录。
const SKIPPED_DIR_NAMES: &[&str] = &[".git", "node_modules", "target", "dist", "__pycache__"];

/// 命令扫描根目录描述符。
#[derive(Debug, Clone)]
pub struct CommandScanRoot {
    pub dir: PathBuf,
    pub source: String,
    pub is_project: bool,
    pub default_kind: String,
}

impl CommandScanRoot {
    /// 构造项目级命令扫描目录（优先级高于用户级同名命令）。
    pub fn project(dir: impl Into<PathBuf>, source: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            source: source.into(),
            is_project: true,
            default_kind: "command".to_string(),
        }
    }

    /// 构造用户级命令扫描目录。
    pub fn user(dir: impl Into<PathBuf>, source: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            source: source.into(),
            is_project: false,
            default_kind: "command".to_string(),
        }
    }
}

#[derive(Debug, Default)]
struct ParsedFrontmatter {
    description: Option<String>,
    argument_hint: Option<String>,
    aliases: Vec<String>,
    #[allow(dead_code)]
    disable_model_invocation: bool,
}

/// 判断名称是否匹配 `mcp__<srv>__<prompt>` 或 `mcp:<srv>:<prompt>` 约定。
fn is_mcp_prompt_name(norm_name: &str) -> bool {
    if let Some(rest) = norm_name.strip_prefix("mcp__") {
        if let Some((srv, prompt)) = rest.split_once("__") {
            return !srv.is_empty() && !prompt.is_empty();
        }
    }
    if let Some(rest) = norm_name.strip_prefix("mcp:") {
        if let Some((srv, prompt)) = rest.split_once(':') {
            return !srv.is_empty() && !prompt.is_empty();
        }
    }
    false
}

/// 标准化斜杠命令分类：将 `mcp__srv__prompt`、`mcp:<srv>:<prompt>` 或 `source` 含 `mcp` 统一标为 `"mcp_prompt"`。
pub fn classify_slash_command_kind(
    name: &str,
    source: Option<&str>,
    current_kind: Option<&str>,
) -> String {
    let norm_name = name
        .trim()
        .trim_start_matches('/')
        .to_ascii_lowercase();
    let source_is_mcp = source.is_some_and(|raw| {
        let s = raw.trim().to_ascii_lowercase();
        s == "mcp"
            || s.starts_with("mcp:")
            || s.starts_with("mcp_")
            || s.starts_with("mcp-")
            || s.starts_with("mcp/")
            || s.ends_with(":mcp")
    });
    if source_is_mcp || is_mcp_prompt_name(&norm_name) {
        return "mcp_prompt".to_string();
    }
    let norm_kind = current_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    match norm_kind.as_deref() {
        Some("mcp_prompt" | "mcp-prompt" | "mcp") => "mcp_prompt".to_string(),
        Some("skill") => "skill".to_string(),
        Some(other) => other.to_string(),
        None => "command".to_string(),
    }
}

/// 检测文本是否包含 `{{...}}`、`$ARGUMENTS` 或 `$1..$9` 位置槽位占位符。
fn text_has_template_placeholder(text: &str) -> bool {
    // 1. 匹配闭合且非空的 {{...}} 槽位。
    let mut search = text;
    while let Some(open) = search.find("{{") {
        let after = &search[open + 2..];
        if let Some(close) = after.find("}}") {
            let inner = after[..close].trim();
            if !inner.is_empty() && !inner.contains('\n') {
                return true;
            }
            search = &after[close + 2..];
        } else {
            break;
        }
    }

    // 2. 匹配 $ARGUMENTS 或 $1..$9（要求词边界且不被反斜杠转义）。
    let bytes = text.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let prev_ok = i == 0 || (!is_ident(bytes[i - 1]) && bytes[i - 1] != b'\\' && bytes[i - 1] != b'$');
            if prev_ok {
                let tail = &text[i + 1..];
                if tail.starts_with("ARGUMENTS") {
                    let end = i + 1 + "ARGUMENTS".len();
                    if end == bytes.len() || !is_ident(bytes[end]) {
                        return true;
                    }
                } else if let Some(&digit) = bytes.get(i + 1) {
                    if (b'1'..=b'9').contains(&digit) {
                        let end = i + 2;
                        if end == bytes.len() || !is_ident(bytes[end]) {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// 检测命令正文或参数提示是否包含需插入编辑器填充的占位符（`{{...}}`、`$ARGUMENTS`、`$1..$9`）。
pub fn detect_insert_only_template(body: &str, argument_hint: Option<&str>) -> bool {
    text_has_template_placeholder(body)
        || argument_hint.is_some_and(text_has_template_placeholder)
}

/// 去除首尾成对单引号或双引号。
fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return trimmed[1..trimmed.len() - 1].trim().to_string();
        }
    }
    trimmed.to_string()
}

/// 规整别名并去重（剥离前导 `/` 与空白，忽略空项及与自身重复项）。
fn push_unique_alias(aliases: &mut Vec<String>, raw: &str) {
    let cleaned = unquote_yaml_scalar(raw)
        .trim_start_matches('/')
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return;
    }
    if !aliases.iter().any(|a| a.eq_ignore_ascii_case(&cleaned)) {
        aliases.push(cleaned);
    }
}

/// 拆分 YAML frontmatter 与正文（无合法分隔符时返回空 frontmatter 与全文正文）。
fn parse_markdown_frontmatter(content: &str) -> (ParsedFrontmatter, &str) {
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(content);
    let after_open = if let Some(rest) = stripped.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = stripped.strip_prefix("---\n") {
        rest
    } else {
        return (ParsedFrontmatter::default(), stripped);
    };

    let mut offset = 0usize;
    let mut fm_end = None;
    let mut body_start = 0usize;
    for chunk in after_open.split_inclusive('\n') {
        let line = chunk.trim_end_matches(&['\r', '\n'][..]).trim();
        if line == "---" {
            fm_end = Some(offset);
            body_start = offset + chunk.len();
            break;
        }
        offset += chunk.len();
    }
    let Some(end) = fm_end else {
        return (ParsedFrontmatter::default(), stripped);
    };

    let fm_text = &after_open[..end];
    let body = &after_open[body_start..];
    let lines: Vec<&str> = fm_text.lines().collect();
    let mut fm = ParsedFrontmatter::default();
    let mut idx = 0usize;
    while idx < lines.len() {
        let raw_line = lines[idx];
        let trimmed = raw_line.trim();
        idx += 1;
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key_raw, val_raw)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().to_ascii_lowercase().replace('-', "_");
        let val = val_raw.trim();

        match key.as_str() {
            "description" => {
                if val == "|" || val == ">" || val == "|-" || val == ">-" {
                    let mut parts = Vec::new();
                    while idx < lines.len() {
                        let next = lines[idx];
                        if next.starts_with(' ') || next.starts_with('\t') {
                            let part = next.trim();
                            if !part.is_empty() {
                                parts.push(part);
                            }
                            idx += 1;
                        } else if next.trim().is_empty() {
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                    let joined = parts.join(" ");
                    if !joined.is_empty() {
                        fm.description = Some(joined);
                    }
                } else {
                    let s = unquote_yaml_scalar(val);
                    if !s.is_empty() {
                        fm.description = Some(s);
                    }
                }
            }
            "argument_hint" | "argumenthint" => {
                let s = unquote_yaml_scalar(val);
                if !s.is_empty() {
                    fm.argument_hint = Some(s);
                }
            }
            "aliases" => {
                if val.is_empty() {
                    while idx < lines.len() {
                        let next = lines[idx].trim();
                        if let Some(item) = next.strip_prefix("- ") {
                            push_unique_alias(&mut fm.aliases, item);
                            idx += 1;
                        } else if next.is_empty() {
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                } else if let Some(inner) = val.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
                {
                    for item in inner.split(',') {
                        push_unique_alias(&mut fm.aliases, item);
                    }
                } else {
                    push_unique_alias(&mut fm.aliases, val);
                }
            }
            "disable_model_invocation" => {
                fm.disable_model_invocation = val.eq_ignore_ascii_case("true");
            }
            _ => {}
        }
    }
    (fm, body)
}

fn should_skip_subdir(name: &str) -> bool {
    SKIPPED_DIR_NAMES.contains(&name) || name.starts_with('.')
}

fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    prefix: &[String],
    root: &CommandScanRoot,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<SlashCommandDescriptor>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(String, PathBuf)> = read_dir
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((name, e.path()))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (entry_name, path) in entries {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if should_skip_subdir(&entry_name) {
                continue;
            }
            if depth < MAX_SCAN_DEPTH {
                let mut next_prefix = prefix.to_vec();
                next_prefix.push(entry_name);
                scan_dir_recursive(&path, depth + 1, &next_prefix, root, visited, out);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_COMMAND_FILE_BYTES {
            continue;
        }
        let stem = if let Some(s) = entry_name
            .strip_suffix(".md")
            .or_else(|| entry_name.strip_suffix(".MD"))
        {
            s.trim()
        } else {
            continue;
        };
        if stem.is_empty() {
            continue;
        }
        let Ok(raw_text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (fm, body) = parse_markdown_frontmatter(&raw_text);
        let cmd_name = if prefix.is_empty() {
            stem.to_string()
        } else {
            format!("{}:{stem}", prefix.join(":"))
        };
        let aliases: Vec<String> = fm
            .aliases
            .into_iter()
            .filter(|a| !a.eq_ignore_ascii_case(&cmd_name))
            .collect();
        let insert_only = detect_insert_only_template(body, fm.argument_hint.as_deref());
        let kind = classify_slash_command_kind(
            &cmd_name,
            Some(&root.source),
            Some(&root.default_kind),
        );
        out.push(SlashCommandDescriptor {
            name: cmd_name,
            description: fm.description,
            argument_hint: fm.argument_hint,
            kind,
            source: Some(root.source.clone()),
            aliases,
            insert_only,
        });
    }
}

/// 递归扫描项目级与用户级 Markdown 命令目录，返回去重合并后的描述符列表。
pub fn scan_markdown_commands(roots: &[CommandScanRoot]) -> Vec<SlashCommandDescriptor> {
    let mut merged: BTreeMap<String, SlashCommandDescriptor> = BTreeMap::new();

    // 先处理用户级目录，再处理项目级目录，保证无论入参顺序如何项目级都覆写用户级。
    for is_project_pass in [false, true] {
        for root in roots.iter().filter(|r| r.is_project == is_project_pass) {
            if !root.dir.is_dir() {
                continue;
            }
            let mut visited = HashSet::new();
            let mut found = Vec::new();
            scan_dir_recursive(&root.dir, 0, &[], root, &mut visited, &mut found);
            for cmd in found {
                let key = cmd.name.to_ascii_lowercase();
                if let Some(existing) = merged.get_mut(&key) {
                    if is_project_pass {
                        // 项目级覆写用户级：保留缺失的描述/参数提示并合并去重别名。
                        let mut aliases = cmd.aliases;
                        for old_alias in &existing.aliases {
                            if !old_alias.eq_ignore_ascii_case(&cmd.name)
                                && !aliases.iter().any(|a| a.eq_ignore_ascii_case(old_alias))
                            {
                                aliases.push(old_alias.clone());
                            }
                        }
                        existing.name = cmd.name;
                        existing.description = cmd.description.or_else(|| existing.description.take());
                        existing.argument_hint =
                            cmd.argument_hint.or_else(|| existing.argument_hint.take());
                        existing.kind = cmd.kind;
                        existing.source = cmd.source;
                        existing.aliases = aliases;
                        existing.insert_only = cmd.insert_only;
                    }
                } else {
                    merged.insert(key, cmd);
                }
            }
        }
    }

    merged.into_values().collect()
}

/// 合并主命令（ACP / 运行时原生）与次命令（本地 Markdown），规范化 `kind` 且绝不从次命令翻转主命令 `insert_only`。
pub fn merge_slash_commands(
    primary: Vec<SlashCommandDescriptor>,
    secondary: Vec<SlashCommandDescriptor>,
) -> Vec<SlashCommandDescriptor> {
    let mut merged: BTreeMap<String, SlashCommandDescriptor> = BTreeMap::new();
    for mut cmd in primary {
        let name = cmd.name.trim().trim_start_matches('/');
        if name.is_empty() {
            continue;
        }
        cmd.name = name.to_string();
        cmd.kind = classify_slash_command_kind(&cmd.name, cmd.source.as_deref(), Some(&cmd.kind));
        merged.entry(cmd.name.to_ascii_lowercase()).or_insert(cmd);
    }
    for mut cmd in secondary {
        let name = cmd.name.trim().trim_start_matches('/');
        if name.is_empty() {
            continue;
        }
        cmd.name = name.to_string();
        cmd.kind = classify_slash_command_kind(&cmd.name, cmd.source.as_deref(), Some(&cmd.kind));
        let key = cmd.name.to_ascii_lowercase();
        if let Some(existing) = merged.get_mut(&key) {
            if existing.description.is_none() && cmd.description.is_some() {
                existing.description = cmd.description;
            }
            if existing.argument_hint.is_none() && cmd.argument_hint.is_some() {
                existing.argument_hint = cmd.argument_hint;
            }
            if existing.source.is_none() && cmd.source.is_some() {
                existing.source = cmd.source;
            }
            for alias in cmd.aliases {
                if !alias.eq_ignore_ascii_case(&existing.name)
                    && !existing.aliases.iter().any(|a| a.eq_ignore_ascii_case(&alias))
                {
                    existing.aliases.push(alias);
                }
            }
        } else {
            merged.insert(key, cmd);
        }
    }
    let mut out: Vec<SlashCommandDescriptor> = merged.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_recursive_frontmatter_aliases_overrides_and_skips_unsafe_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let user_root = tmp.path().join("user");
        let proj_root = tmp.path().join("project");
        std::fs::create_dir_all(user_root.join("sub")).unwrap();
        std::fs::create_dir_all(proj_root.join("sub")).unwrap();
        std::fs::create_dir_all(proj_root.join(".git")).unwrap();
        std::fs::create_dir_all(proj_root.join("node_modules/pkg")).unwrap();

        // 用户级子目录命令，带 aliases 与占位符。
        std::fs::write(
            user_root.join("sub/review.md"),
            "---\ndescription: User review\nargument-hint: \"<target>\"\naliases: [rv, rev]\n---\nCheck {{target}} carefully\n",
        )
        .unwrap();
        // 用户级独有命令，正文含 $ARGUMENTS。
        std::fs::write(
            user_root.join("deploy.md"),
            "---\ndescription: Deploy service\n---\nDeploy $ARGUMENTS now\n",
        )
        .unwrap();
        // 普通非模板命令（含 $100 金额文本不应误判为槽位）。
        std::fs::write(
            user_root.join("budget.md"),
            "---\ndescription: Check budget\n---\nSave $100 every month\n",
        )
        .unwrap();
        // 项目级覆写用户级同名命令（保留别名并在无描述时保留用户描述）。
        std::fs::write(
            proj_root.join("sub/review.md"),
            "---\nargument-hint: \"[pr]\"\n---\nProject review $1\n",
        )
        .unwrap();
        // 应跳过的目录与超大文件。
        std::fs::write(proj_root.join(".git/secret.md"), "ignored").unwrap();
        std::fs::write(proj_root.join("node_modules/pkg/skip.md"), "ignored").unwrap();
        std::fs::write(
            proj_root.join("huge.md"),
            "x".repeat((MAX_COMMAND_FILE_BYTES as usize) + 16),
        )
        .unwrap();
        // 超过深度上限 4 的文件应跳过。
        let deep = proj_root.join("a/b/c/d/e");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("too-deep.md"), "ignored").unwrap();

        // 传入顺序故意把项目级放前面，验证仍保证项目级覆写用户级。
        let cmds = scan_markdown_commands(&[
            CommandScanRoot::project(&proj_root, "project"),
            CommandScanRoot::user(&user_root, "user"),
        ]);

        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["budget", "deploy", "sub:review"]);

        let review = cmds.iter().find(|c| c.name == "sub:review").unwrap();
        assert_eq!(review.source.as_deref(), Some("project"));
        assert_eq!(review.description.as_deref(), Some("User review"));
        assert_eq!(review.argument_hint.as_deref(), Some("[pr]"));
        assert_eq!(review.aliases, vec!["rv", "rev"]);
        assert!(review.insert_only);

        let deploy = cmds.iter().find(|c| c.name == "deploy").unwrap();
        assert!(deploy.insert_only);

        let budget = cmds.iter().find(|c| c.name == "budget").unwrap();
        assert!(!budget.insert_only);
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlink_loops() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("cmds");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("ok.md"), "---\ndescription: Ok\n---\nRun\n").unwrap();
        std::os::unix::fs::symlink(&root, sub.join("loop")).unwrap();

        let cmds = scan_markdown_commands(&[CommandScanRoot::project(&root, "project")]);
        assert!(cmds.iter().any(|c| c.name == "ok"));
    }

    #[test]
    fn classifies_mcp_prompts_and_detects_template_placeholders() {
        assert_eq!(
            classify_slash_command_kind("mcp__srv__prompt", None, Some("command")),
            "mcp_prompt"
        );
        assert_eq!(
            classify_slash_command_kind("mcp:github:pr", Some("acp"), Some("command")),
            "mcp_prompt"
        );
        assert_eq!(
            classify_slash_command_kind("review", Some("mcp"), Some("command")),
            "mcp_prompt"
        );
        assert_eq!(
            classify_slash_command_kind("pr", Some("mcp:github"), Some("command")),
            "mcp_prompt"
        );
        assert_eq!(
            classify_slash_command_kind("pr", Some("claude:mcp"), Some("command")),
            "mcp_prompt"
        );
        assert_eq!(
            classify_slash_command_kind("notes", Some("project-mcp-notes"), Some("command")),
            "command"
        );
        assert_eq!(
            classify_slash_command_kind("plan", Some("acp"), Some("command")),
            "command"
        );
        assert_eq!(
            classify_slash_command_kind("lint", Some("skill"), Some("skill")),
            "skill"
        );

        assert!(detect_insert_only_template("Review {{target}}", None));
        assert!(detect_insert_only_template("Use $ARGUMENTS", None));
        assert!(detect_insert_only_template("Pass $1", None));
        assert!(detect_insert_only_template("plain", Some("{{file}}")));
        assert!(!detect_insert_only_template("Price is $100", None));
        assert!(!detect_insert_only_template("Unclosed {{ token", None));
    }
}
