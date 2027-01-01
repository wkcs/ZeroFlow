//! 会话标题自动总结：在用户发送首条消息时，结合工作流带入信息总结简短标题。
//!
//! 本模块提供纯函数用于构造总结提示词、解析模型输出与生成确定性回退标题；
//! 实际 Runtime 调用由 `OrchestratorService::summarize_session_title` 完成。

use zf_contracts::dsl::EffectiveNodeConfig;
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, InteractionMode, SessionOpenSpec, ToolPolicySpec, TurnRequest,
};

/// 会话标题最大字符数（超出时安全截断并追加省略号）。
pub const MAX_SESSION_TITLE_CHARS: usize = 32;
/// 注入提示词的工作流说明最大字符数。
const MAX_WORKFLOW_DESC_CHARS: usize = 400;
/// 注入提示词的工作流带入信息最大字符数。
const MAX_INPUTS_CHARS: usize = 2400;
/// 注入提示词的首条用户消息最大字符数。
const MAX_FIRST_MESSAGE_CHARS: usize = 1600;

/// 会话标题总结器的系统提示词。
pub const SESSION_TITLE_SYSTEM_PROMPT: &str = "你是 ZeroFlow 的会话标题总结器。请根据工作流带入信息与用户发送的首条消息，用简洁、准确、可辨识的中文概括本次会话要完成的任务。要求：只输出一行标题纯文本，长度 6-20 个汉字（最多不超过 24 个字符），不要加引号、书名号、Markdown 标记、编号或句末标点，不要输出解释、前缀，也不要复述提示词。";

/// 构造发送给 Runtime 的标题总结提示词（包含工作流名称/说明、带入信息与首条用户消息）。
pub fn build_session_title_prompt(
    workflow_name: &str,
    workflow_description: Option<&str>,
    inputs_json: &str,
    first_message: &str,
) -> String {
    let name = workflow_name.trim();
    let desc = workflow_description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, MAX_WORKFLOW_DESC_CHARS))
        .unwrap_or_else(|| "（无）".to_string());
    let inputs_block = format_inputs_for_prompt(inputs_json);
    let message_block = {
        let trimmed = first_message.trim();
        if trimmed.is_empty() {
            "（无）".to_string()
        } else {
            truncate_chars(trimmed, MAX_FIRST_MESSAGE_CHARS)
        }
    };

    let mut out = String::new();
    out.push_str("【工作流名称】\n");
    out.push_str(if name.is_empty() { "（无）" } else { name });
    out.push_str("\n\n【工作流说明】\n");
    out.push_str(&desc);
    out.push_str("\n\n【工作流带入信息】\n");
    out.push_str(&inputs_block);
    out.push_str("\n\n【用户首条消息】\n");
    out.push_str(&message_block);
    out.push_str("\n\n请输出本次会话的标题：");
    out
}

/// 解析模型输出为可用标题；自动剥离代码围栏、Markdown 标记、标签前缀与包裹引号。
pub fn parse_generated_session_title(raw: &str) -> Option<String> {
    let text = strip_code_fences(raw);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    for (idx, line) in lines.iter().enumerate() {
        // 跳过「标题如下：」「好的：」这类引出语，继续读取下一行真实标题
        if (line.ends_with(':') || line.ends_with('：')) && idx + 1 < lines.len() {
            continue;
        }
        if let Some(title) = normalize_title_line(line) {
            return Some(title);
        }
    }
    None
}

/// 生成确定性回退标题：优先取工作流带入的主需求首行，其次取首条消息首行，最后回退工作流名称。
pub fn derive_fallback_session_title(
    inputs_json: &str,
    first_message: &str,
    workflow_name: &str,
) -> String {
    let from_inputs = extract_primary_input(inputs_json);
    let from_message = first_non_empty_line(first_message);
    let raw = from_inputs
        .or(from_message)
        .unwrap_or_else(|| workflow_name.trim().to_string());
    normalize_title_line(&raw)
        .or_else(|| normalize_title_line(workflow_name))
        .unwrap_or_else(|| "未命名会话".to_string())
}

/// 构造轻量单轮标题总结的 `SessionOpenSpec` 与 `TurnRequest`（禁用 Shell 与文件写入，不挂载任何 MCP/Hook/Skill）。
pub fn build_title_session_request(
    cwd: &str,
    stage_dir: &str,
    eff: &EffectiveNodeConfig,
    system_prompt: &str,
    prompt: &str,
) -> (SessionOpenSpec, TurnRequest) {
    let env: Vec<EnvPair> = eff
        .env
        .iter()
        .map(|(key, value)| EnvPair {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    let open_spec = SessionOpenSpec {
        cwd: cwd.to_string(),
        stage_dir: stage_dir.to_string(),
        model: eff.model.clone().unwrap_or_default(),
        reasoning_effort: None,
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: Vec::new(),
        binary_path: eff.binary_path.clone(),
        extra_args: eff.extra_args.clone(),
        system_prompt: system_prompt.to_string(),
        env,
        mcp_servers: Vec::new(),
        hooks: Vec::new(),
        skill_roots: Vec::new(),
        tool_policy: ToolPolicySpec {
            allow_shell: false,
            allow_file_write: false,
            allowed_tools: Vec::new(),
            disallowed_tools: eff.disallowed_tools.clone(),
            zf_bin_path: String::new(),
        },
        resume_session_id: None,
    };
    let turn_req = TurnRequest {
        prompt: prompt.to_string(),
        attachments: Vec::new(),
        model_override: None,
        reasoning_effort_override: None,
        permission_mode_override: None,
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    };
    (open_spec, turn_req)
}

fn format_inputs_for_prompt(inputs_json: &str) -> String {
    let trimmed = inputs_json.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return "（无）".to_string();
    }
    let formatted = match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(val) => serde_json::to_string_pretty(&val).unwrap_or_else(|_| trimmed.to_string()),
        Err(_) => trimmed.to_string(),
    };
    truncate_chars(&formatted, MAX_INPUTS_CHARS)
}

fn extract_primary_input(inputs_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(inputs_json).ok()?;
    for key in ["user_request", "requirement", "bug_report"] {
        if let Some(text) = val.get(key).and_then(|v| v.as_str()) {
            if let Some(line) = first_non_empty_line(text) {
                return Some(line);
            }
        }
    }
    None
}

fn first_non_empty_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToString::to_string)
}

fn strip_code_fences(raw: &str) -> &str {
    let mut text = raw.trim();
    if let Some(rest) = text.strip_prefix("```") {
        text = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        if let Some(end) = text.rfind("```") {
            text = &text[..end];
        }
    }
    text.trim()
}

fn normalize_title_line(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }

    // 剥离 Markdown 块级前缀（# 标题 / > 引用 / - 列表 / * 列表 / • 列表）
    for prefix in ["###", "##", "#", ">", "-", "*", "•"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let rest_trim = rest.trim_start();
            if prefix == ">" || rest.starts_with(char::is_whitespace) {
                s = rest_trim;
            }
        }
    }
    s = strip_ordered_list_prefix(s).trim();
    s = strip_label_prefix(s).trim();
    s = trim_trailing_sentence_punctuation(s);
    s = strip_title_wrapping(s);
    s = trim_trailing_sentence_punctuation(s);
    if s.is_empty() {
        return None;
    }

    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = trim_trailing_sentence_punctuation(&collapsed);
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("无法生成") || lower.contains("cannot generate") {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_SESSION_TITLE_CHARS))
}

fn strip_ordered_list_prefix(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i >= bytes.len() {
        return s;
    }
    let rest = &s[i..];
    for sep in [".", ")", "、", "．"] {
        if let Some(after) = rest.strip_prefix(sep) {
            if sep == "、" || after.starts_with(char::is_whitespace) {
                return after.trim_start();
            }
        }
    }
    s
}

fn strip_label_prefix(s: &str) -> &str {
    const LABELS: &[&str] = &[
        "会话标题",
        "会话名称",
        "标题",
        "session title",
        "session name",
        "title",
        "name",
    ];
    let lower = s.to_ascii_lowercase();
    for label in LABELS {
        let matched = if label.is_ascii() {
            lower.starts_with(label)
        } else {
            s.starts_with(label)
        };
        if !matched {
            continue;
        }
        let rest = &s[label.len()..];
        let rest_trim = rest.trim_start();
        if let Some(after) = rest_trim
            .strip_prefix('：')
            .or_else(|| rest_trim.strip_prefix(':'))
        {
            return after.trim();
        }
    }
    // 兼容「好的，标题是：xxx」这类非行首标签，截取标签后的正文
    for marker in [
        "会话标题：",
        "会话标题:",
        "标题：",
        "标题:",
        "Session Title:",
        "session title:",
        "Title:",
        "title:",
    ] {
        if let Some(idx) = s.find(marker) {
            let after = s[idx + marker.len()..].trim();
            if !after.is_empty() {
                return after;
            }
        }
    }
    s
}

fn trim_trailing_sentence_punctuation(s: &str) -> &str {
    s.trim_end_matches(|c: char| {
        matches!(
            c,
            '。' | '.' | '!' | '！' | '?' | '？' | ';' | '；' | ':' | '：' | ',' | '，' | '、'
        )
    })
    .trim()
}

fn strip_title_wrapping(mut s: &str) -> &str {
    loop {
        let mut chars = s.chars();
        let Some(first) = chars.next() else {
            return s;
        };
        let Some(last) = chars.next_back() else {
            return s;
        };
        let paired = matches!(
            (first, last),
            ('"', '"')
                | ('\'', '\'')
                | ('`', '`')
                | ('“', '”')
                | ('‘', '’')
                | ('「', '」')
                | ('『', '』')
                | ('《', '》')
                | ('【', '】')
                | ('（', '）')
                | ('(', ')')
        );
        if paired && s.len() >= first.len_utf8() + last.len_utf8() {
            s = s[first.len_utf8()..s.len() - last.len_utf8()].trim();
            continue;
        }
        break;
    }
    s.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\''
                | '`'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '「'
                | '」'
                | '『'
                | '』'
                | '《'
                | '》'
                | '【'
                | '】'
                | '*'
        )
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn prompt_includes_workflow_inputs_and_first_message() {
        let prompt = build_session_title_prompt(
            "Superpowers 工程研发交付流",
            Some("端到端研发交付"),
            r#"{"user_request":"重构桌面端主题引擎","target_branch":"main"}"#,
            "请先分析现有主题令牌",
        );
        assert!(prompt.contains("Superpowers 工程研发交付流"));
        assert!(prompt.contains("端到端研发交付"));
        assert!(prompt.contains("重构桌面端主题引擎"));
        assert!(prompt.contains("target_branch"));
        assert!(prompt.contains("请先分析现有主题令牌"));
    }

    #[test]
    fn parse_title_strips_wrappers_and_labels() {
        assert_eq!(
            parse_generated_session_title("标题：「重构桌面端主题引擎」。"),
            Some("重构桌面端主题引擎".to_string())
        );
        assert_eq!(
            parse_generated_session_title("```markdown\n## 修复 Windows 命名管道超时\n```"),
            Some("修复 Windows 命名管道超时".to_string())
        );
        assert_eq!(
            parse_generated_session_title("好的，标题如下：\n**登录页闪退排查**"),
            Some("登录页闪退排查".to_string())
        );
        assert_eq!(
            parse_generated_session_title("Session Title: \"Theme tokens refactor\""),
            Some("Theme tokens refactor".to_string())
        );
        assert_eq!(parse_generated_session_title("无法生成标题"), None);
    }

    #[test]
    fn parse_title_clips_overlong_output() {
        let long = "一".repeat(80);
        let parsed = parse_generated_session_title(&long).unwrap();
        assert_eq!(parsed.chars().count(), MAX_SESSION_TITLE_CHARS);
        assert!(parsed.ends_with('…'));
    }

    #[test]
    fn fallback_prefers_inputs_then_message_then_workflow_name() {
        assert_eq!(
            derive_fallback_session_title(
                r#"{"requirement":"重构桌面端主题引擎"}"#,
                "开始吧",
                "Superpowers"
            ),
            "重构桌面端主题引擎"
        );
        assert_eq!(
            derive_fallback_session_title("{}", "修复登录页闪退", "Superpowers"),
            "修复登录页闪退"
        );
        assert_eq!(
            derive_fallback_session_title("{}", "", "Superpowers 工程研发交付流"),
            "Superpowers 工程研发交付流"
        );
    }

    #[test]
    fn title_exec_request_disables_shell_and_file_write() {
        let eff = EffectiveNodeConfig {
            runtime: "stub".into(),
            model: Some("stub/v1".into()),
            reasoning_effort: None,
            agent: None,
            skills: Vec::new(),
            hooks: Vec::new(),
            custom_hooks: Vec::new(),
            mcp: Vec::new(),
            cli: Vec::new(),
            env: BTreeMap::from([("FOO".into(), "bar".into())]),
            disallowed_tools: vec!["Bash".into()],
            tools_policy: Default::default(),
            capabilities: Default::default(),
            role_contract: None,
            binary_path: Some("/usr/bin/stub".into()),
            extra_args: vec!["--flag".into()],
            system_prompt_override: None,
        };
        let (open_spec, turn_req) = build_title_session_request(
            "/tmp/ws",
            "/tmp/stage",
            &eff,
            SESSION_TITLE_SYSTEM_PROMPT,
            "prompt",
        );
        assert_eq!(open_spec.model, "stub/v1");
        assert!(!open_spec.tool_policy.allow_shell);
        assert!(!open_spec.tool_policy.allow_file_write);
        assert_eq!(open_spec.env.len(), 1);
        assert!(open_spec.mcp_servers.is_empty());
        assert!(open_spec.resume_session_id.is_none());
        assert_eq!(turn_req.prompt, "prompt");
    }
}
