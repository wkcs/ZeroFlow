//! ZeroFlow 内置提示词模板（`prompts/*.md` 编译期嵌入 + `{{变量}}` 渲染器）。
//!
//! 所有面向 Agent 的 ZeroFlow 内置提示词（系统提示词、派发提示词、Agent 间通知、
//! 会话 Hook 注入、CLI 横幅与本地 Hook 提示）均以 Markdown 模板文件形式维护在
//! `crates/zf-contracts/prompts/`，由本模块在编译期 [`include_str!`] 嵌入。
//!
//! 模板文件以 `<!-- @section: 名称 -->` 分段，每段为一条完整提示词；`{{key}}`
//! 占位符由 [`render`] 替换，列表类内容由调用方预先渲染为单个变量传入。
//! 详见 `crates/zf-contracts/prompts/README.md`。

use std::collections::BTreeMap;

/// 内置模板文件（均位于 `crates/zf-contracts/prompts/`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TemplateFile {
    /// 系统提示词（L2 节点契约 / L3 技能导航 / L4 动态上下文 / 恢复态增量 / 会话纪律）。
    System,
    /// 派发与启动用户提示词。
    Dispatch,
    /// Agent 间消息通知。
    Notify,
    /// SessionStart / PreCompact Hook 注入。
    Session,
    /// CLI 角色横幅与本地 Hook 提示。
    Cli,
}

impl TemplateFile {
    pub const ALL: [TemplateFile; 5] = [
        TemplateFile::System,
        TemplateFile::Dispatch,
        TemplateFile::Notify,
        TemplateFile::Session,
        TemplateFile::Cli,
    ];

    /// 返回编译期嵌入的模板文件原文。
    pub fn source(self) -> &'static str {
        match self {
            TemplateFile::System => include_str!("../prompts/system.md"),
            TemplateFile::Dispatch => include_str!("../prompts/dispatch.md"),
            TemplateFile::Notify => include_str!("../prompts/notify.md"),
            TemplateFile::Session => include_str!("../prompts/session.md"),
            TemplateFile::Cli => include_str!("../prompts/cli.md"),
        }
    }

    /// 返回模板文件名（供审计与桌面端展示）。
    pub fn file_name(self) -> &'static str {
        match self {
            TemplateFile::System => "system.md",
            TemplateFile::Dispatch => "dispatch.md",
            TemplateFile::Notify => "notify.md",
            TemplateFile::Session => "session.md",
            TemplateFile::Cli => "cli.md",
        }
    }
}

const SECTION_PREFIX: &str = "<!-- @section: ";
const SECTION_END: &str = "<!-- @end -->";

/// 提取模板文件中指定分段正文（首尾空白已裁剪，顶部的 `<!-- 变量：… -->` 注释行已剥离）。
///
/// 分段名均为编译期常量，缺失即编程错误：debug 构建断言失败，release 构建返回空串。
pub fn section(file: TemplateFile, name: &str) -> String {
    let src = file.source();
    let marker = format!("{SECTION_PREFIX}{name} -->");
    let Some(start) = src.find(&marker) else {
        debug_assert!(false, "模板 {:?} 缺少分段 `{name}`", file.file_name());
        return String::new();
    };
    let rest = &src[start + marker.len()..];
    let Some(end) = rest.find(SECTION_END) else {
        debug_assert!(false, "模板 {:?} 分段 `{name}` 缺少结束标记", file.file_name());
        return String::new();
    };
    // 剥离分段顶部的 `<!-- 变量：… -->` 注释行与首尾空行，保留正文行的缩进（如列表项的前导空格）
    let lines: Vec<&str> = rest[..end].lines().collect();
    let mut start = 0;
    while start < lines.len() && (is_doc_comment(lines[start]) || lines[start].trim().is_empty()) {
        start += 1;
    }
    let mut stop = lines.len();
    while stop > start && lines[stop - 1].trim().is_empty() {
        stop -= 1;
    }
    lines[start..stop].join("\n")
}

fn is_doc_comment(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("<!--") && t.ends_with("-->")
}

/// 渲染 `{{key}}` 占位符；未提供的变量渲染为空串。
pub fn render(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            // 没有闭合括号：按字面量保留
            out.push_str(&rest[open..]);
            return out;
        };
        let key = after_open[..close].trim();
        let value = vars
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
            .unwrap_or("");
        out.push_str(value);
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    out
}

/// 模板变量集合（按插入顺序无关的 BTreeMap 存储，便于测试与审计）。
#[derive(Debug, Default, Clone)]
pub struct Vars {
    map: BTreeMap<&'static str, String>,
}

impl Vars {
    pub fn new() -> Self {
        Self::default()
    }

    /// 写入变量（链式调用）。
    pub fn set(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.map.insert(key, value.into());
        self
    }

    /// 写入可选变量（`None` 渲染为空串）。
    pub fn set_opt(self, key: &'static str, value: Option<impl Into<String>>) -> Self {
        self.set(key, value.map(Into::into).unwrap_or_default())
    }

    /// 渲染任意模板文本。
    pub fn render(&self, template: &str) -> String {
        let pairs: Vec<(&str, &str)> = self
            .map
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        render(template, &pairs)
    }

    /// 渲染指定分段（首尾空白已裁剪，不含末尾换行）。
    pub fn section(&self, file: TemplateFile, name: &str) -> String {
        self.render(&section(file, name))
    }

    /// 渲染指定分段并追加末尾换行（用于逐行拼接场景）。
    pub fn section_line(&self, file: TemplateFile, name: &str) -> String {
        let mut s = self.section(file, name);
        s.push('\n');
        s
    }
}

/// 列出模板文件中的全部分段名（按出现顺序）。
pub fn list_sections(file: TemplateFile) -> Vec<&'static str> {
    let src = file.source();
    let mut names = Vec::new();
    let mut rest = src;
    while let Some(idx) = rest.find(SECTION_PREFIX) {
        let after = &rest[idx + SECTION_PREFIX.len()..];
        let Some(end) = after.find(" -->") else { break };
        names.push(&after[..end]);
        rest = &after[end..];
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_replaces_known_and_blanks_unknown_vars() {
        let out = render(
            "节点 `{{node_key}}`（{{title}}）{{missing}}",
            &[("node_key", "intake"), ("title", "分诊")],
        );
        assert_eq!(out, "节点 `intake`（分诊）");

        let out = render("无占位符 {{ 未闭合", &[("a", "b")]);
        assert_eq!(out, "无占位符 {{ 未闭合");

        let out = render("{{ a }}", &[("a", "x")]);
        assert_eq!(out, "x");
    }

    #[test]
    fn vars_builder_renders_sections() {
        let out = Vars::new()
            .set("flow_id", "f1")
            .set("node_key", "n1")
            .section(TemplateFile::System, "node_contract_identity_bare");
        assert_eq!(
            out,
            "## 节点身份\n- flow_id: `f1` | node_key: `n1`"
        );
    }

    #[test]
    fn every_declared_section_exists_and_is_non_empty() {
        for file in TemplateFile::ALL {
            let names = list_sections(file);
            assert!(!names.is_empty(), "{} 无分段", file.file_name());
            for name in names {
                let body = section(file, name);
                assert!(!body.is_empty(), "{} 分段 `{name}` 为空", file.file_name());
            }
        }
    }

    #[test]
    fn every_placeholder_is_declared_in_section_variable_comment() {
        for file in TemplateFile::ALL {
            let src = file.source();
            let mut rest = src;
            while let Some(idx) = rest.find(SECTION_PREFIX) {
                let after = &rest[idx..];
                let Some(end) = after.find(SECTION_END) else { break };
                let block = &after[..end];
                let name_start = SECTION_PREFIX.len();
                let name_end = block[name_start..]
                    .find(" -->")
                    .map(|i| name_start + i)
                    .unwrap_or(name_start);
                let name = &block[name_start..name_end];
                let body = section(file, name);

                let declared: std::collections::BTreeSet<&str> = block
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("<!-- 变量："))
                    .and_then(|l| l.strip_suffix("-->"))
                    .map(|l| {
                        l.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != "无")
                            .collect()
                    })
                    .unwrap_or_default();

                let mut used = std::collections::BTreeSet::new();
                let mut scan = body.as_str();
                while let Some(open) = scan.find("{{") {
                    let after = &scan[open + 2..];
                    let Some(close) = after.find("}}") else { break };
                    used.insert(after[..close].trim());
                    scan = &after[close + 2..];
                }
                assert_eq!(
                    used, declared,
                    "{} 分段 `{name}` 的变量注释与实际占位符不一致",
                    file.file_name()
                );
                rest = &after[end..];
            }
        }
    }

    #[test]
    fn section_names_are_unique_per_file() {
        for file in TemplateFile::ALL {
            let names = list_sections(file);
            let mut dedup = names.clone();
            dedup.sort_unstable();
            dedup.dedup();
            assert_eq!(names.len(), dedup.len(), "{} 存在重复分段名", file.file_name());
        }
    }
}
