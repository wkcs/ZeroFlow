//! Markdown 交付件 `zf_template` Frontmatter 与章节结构校验。

use serde::Deserialize;
use thiserror::Error;
use zf_contracts::yaml::from_yaml_str;

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("读取模板 `{path}` 失败: {reason}")]
    Io { path: String, reason: String },
    #[error("模板校验失败: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TemplateSpec {
    #[serde(default)]
    required_frontmatter: Vec<String>,
    #[serde(default)]
    required_sections: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TemplateFrontmatter {
    #[serde(default)]
    zf_template: Option<TemplateSpec>,
}

pub fn validate_markdown_against_template(
    markdown: &str,
    template_raw: &str,
) -> Result<(), TemplateError> {
    let spec = parse_template_spec(template_raw)?;
    let Some(spec) = spec else {
        return Ok(());
    };

    let normalized = markdown.replace("\r\n", "\n");
    if !spec.required_frontmatter.is_empty() {
        let rest = normalized.strip_prefix("---\n").ok_or_else(|| {
            TemplateError::Validation("交付文档缺少必需的 YAML Frontmatter `---`".into())
        })?;
        let (fm_str, _body) = rest
            .split_once("\n---\n")
            .or_else(|| rest.split_once("\n---"))
            .ok_or_else(|| TemplateError::Validation("Frontmatter 未闭合".into()))?;
        let fm_val: serde_json::Value = from_yaml_str(fm_str)
            .map_err(|e| TemplateError::Validation(format!("Frontmatter 解析失败: {e}")))?;
        let map = fm_val
            .as_object()
            .ok_or_else(|| TemplateError::Validation("Frontmatter 必须为键值对映射".into()))?;
        for field in &spec.required_frontmatter {
            match map.get(field) {
                None | Some(serde_json::Value::Null) => {
                    return Err(TemplateError::Validation(format!(
                        "Frontmatter 缺少必填字段 `{field}`"
                    )));
                }
                Some(serde_json::Value::String(s)) if s.trim().is_empty() => {
                    return Err(TemplateError::Validation(format!(
                        "Frontmatter 必填字段 `{field}` 不能为空"
                    )));
                }
                _ => {}
            }
        }
    }

    for section in &spec.required_sections {
        let has = normalized.lines().any(|l| l.trim() == section.trim());
        if !has {
            return Err(TemplateError::Validation(format!(
                "Markdown 缺少模板要求的必填章节 `{section}`"
            )));
        }
    }
    Ok(())
}

fn parse_template_spec(template_raw: &str) -> Result<Option<TemplateSpec>, TemplateError> {
    let normalized = template_raw.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Ok(None);
    };
    let Some((fm_str, _)) = rest
        .split_once("\n---\n")
        .or_else(|| rest.split_once("\n---"))
    else {
        return Ok(None);
    };
    let parsed: TemplateFrontmatter = from_yaml_str(fm_str)
        .map_err(|e| TemplateError::Validation(format!("模板自身 Frontmatter 非法: {e}")))?;
    Ok(parsed.zf_template)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_checks_frontmatter_and_sections() {
        let tpl = "---\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - \"## 1. 背景\"\n---\n# {{title}}\n## 1. 背景\n";
        let good = "---\ntitle: 登录\nstatus: draft\n---\n# 登录\n## 1. 背景\n内容\n";
        assert!(validate_markdown_against_template(good, tpl).is_ok());

        let missing_sec = "---\ntitle: 登录\nstatus: draft\n---\n# 登录\n";
        assert!(validate_markdown_against_template(missing_sec, tpl).is_err());

        let missing_fm = "# 登录\n## 1. 背景\n";
        assert!(validate_markdown_against_template(missing_fm, tpl).is_err());
    }
}
