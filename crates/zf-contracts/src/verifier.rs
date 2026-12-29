//! 领域无关的四层晚绑定验证门禁（L0~L3）与被动客观证据数据结构。
//!
//! 设计原则：
//! 1. L1（工作流结构契约）、L2（`.zeroflow/project.yaml` 验证槽位）、L3（运行期动态绑定）均默认可空；
//! 2. 每次验证结果绑定当前交付件集合的 `(version, blake3)`，一旦上游/本节点改版即自动判定为 `stale`；
//! 3. 即使未声明任何主动 Verifier，也通过 `PassiveEvidenceSummary` 记录修改后是否真实执行过校验命令。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::yaml::from_yaml_str;

fn default_true() -> bool {
    true
}

/// 验证门禁所属层级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifierLayer {
    /// L0 引擎内置基础核验（交付件齐全、BLAKE3、人工审核）。
    Core,
    /// L1 工作流定义期结构契约。
    #[default]
    Workflow,
    /// L2 项目接入期验证槽位（`.zeroflow/project.yaml`）。
    Project,
    /// L3 运行期动态绑定（计划任务自带或运行期临时挂载）。
    Runtime,
}

/// 可插拔验证器类型（领域无关）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerifierKind {
    /// 命令型验证器（检查退出码与超时，保留输出尾部）。
    Command {
        command: String,
        #[serde(default)]
        timeout_secs: Option<u64>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        expect_exit_code: Option<i32>,
    },
    /// 引用 `.zeroflow/project.yaml` 中定义的抽象验证槽位名。
    Slot {
        slot: String,
        #[serde(default)]
        required_if_missing: bool,
    },
    /// 交付件结构校验（Markdown 必填标题 / JSON/YAML 必填字段 / CSV 必填列名 / 可选一致性断言表达式）。
    ArtifactSchema {
        artifact: String,
        #[serde(default)]
        required_headings: Vec<String>,
        #[serde(default)]
        required_fields: Vec<String>,
        /// 基于 `expr::eval_bool` 的结构化字段一致性断言（如 `coverage_selfcheck.sources_total == len(sources)`）
        #[serde(default)]
        assertions: Vec<String>,
    },
    /// 交付件引用校验（校验 Markdown/文本中的本地 `path:line` 或 `path:start-end` 引用文件存在且行号未越界）。
    CitationCheck {
        artifact: String,
        #[serde(default)]
        require_at_least_one: bool,
        #[serde(default)]
        ignore_prefixes: Vec<String>,
        /// 是否把工作区中找不到的引用路径也判为失败（默认 false，避免研报引用外部仓库路径误报）
        #[serde(default)]
        strict_missing_files: bool,
    },
    /// 写入范围校验（核查轨迹中的写操作未越出允许路径前缀）。
    PathScope {
        #[serde(default)]
        allowed_paths: Vec<String>,
    },
    /// 交付件非空校验。
    NonEmpty {
        artifact: String,
        #[serde(default)]
        min_bytes: Option<usize>,
    },
    /// 调用已装载的 ZPF Checker 插件执行外部/可插拔校验。
    PluginChecker {
        /// 目标插件名（如 `zf.checker.builtin`），或 `"*"` / 空串表示调用全部已装载 Checker 插件。
        plugin: String,
        /// 可选交付件短名或 `<node>.<name>`；缺省自动遍历当前节点全部最新交付件。
        #[serde(default)]
        artifact: Option<String>,
        /// 可选规则名（透传至 `CheckRequest.config_json` 的 `rule` 字段）。
        #[serde(default)]
        rule: Option<String>,
        /// 可选插件自定义配置对象（合并进 `CheckRequest.config_json`）。
        #[serde(default)]
        config: serde_json::Value,
    },
}

/// 单条验证门禁定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifierSpec {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(flatten)]
    pub kind: VerifierKind,
    #[serde(default = "default_true")]
    pub required: bool,
}

impl VerifierSpec {
    /// 返回简短的类型标签，供日志与提示词摘要展示。
    pub fn kind_label(&self) -> &'static str {
        match &self.kind {
            VerifierKind::Command { .. } => "command",
            VerifierKind::Slot { .. } => "slot",
            VerifierKind::ArtifactSchema { .. } => "artifact_schema",
            VerifierKind::CitationCheck { .. } => "citation_check",
            VerifierKind::PathScope { .. } => "path_scope",
            VerifierKind::NonEmpty { .. } => "non_empty",
            VerifierKind::PluginChecker { .. } => "plugin_checker",
        }
    }

    /// 返回面向人类与 Agent 的单行摘要。
    pub fn summary_line(&self) -> String {
        let title = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.id);
        let req = if self.required { "必填" } else { "可选" };
        match &self.kind {
            VerifierKind::Command { command, .. } => {
                format!("{title} ({req}, command): `{command}`")
            }
            VerifierKind::Slot { slot, .. } => format!("{title} ({req}, slot): `{slot}`"),
            VerifierKind::ArtifactSchema { artifact, .. } => {
                format!("{title} ({req}, artifact_schema): `{artifact}`")
            }
            VerifierKind::CitationCheck { artifact, .. } => {
                format!("{title} ({req}, citation_check): `{artifact}`")
            }
            VerifierKind::PathScope { allowed_paths } => {
                format!("{title} ({req}, path_scope): {:?}", allowed_paths)
            }
            VerifierKind::NonEmpty { artifact, .. } => {
                format!("{title} ({req}, non_empty): `{artifact}`")
            }
            VerifierKind::PluginChecker { plugin, .. } => {
                format!("{title} ({req}, plugin_checker): `{plugin}`")
            }
        }
    }
}

/// 项目级单个抽象验证槽位映射定义（支持简写字符串或详写对象双形态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProjectCheckSlot {
    /// 简写形态：`checks: { test: "cargo test" }`
    Command(String),
    /// 详写形态：支持超时、工作目录、预期退出码与说明。
    Detailed {
        command: String,
        #[serde(default)]
        timeout_secs: Option<u64>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        expect_exit_code: Option<i32>,
        #[serde(default)]
        description: Option<String>,
    },
}

impl ProjectCheckSlot {
    pub fn command(&self) -> &str {
        match self {
            Self::Command(cmd) => cmd.as_str(),
            Self::Detailed { command, .. } => command.as_str(),
        }
    }

    pub fn timeout_secs(&self) -> Option<u64> {
        match self {
            Self::Command(_) => None,
            Self::Detailed { timeout_secs, .. } => *timeout_secs,
        }
    }

    pub fn cwd(&self) -> Option<&str> {
        match self {
            Self::Command(_) => None,
            Self::Detailed { cwd, .. } => cwd.as_deref(),
        }
    }

    pub fn expect_exit_code(&self) -> Option<i32> {
        match self {
            Self::Command(_) => None,
            Self::Detailed {
                expect_exit_code, ..
            } => *expect_exit_code,
        }
    }
}

/// `.zeroflow/project.yaml` 可选项目级 Harness 配置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectHarnessConfig {
    #[serde(default)]
    pub checks: BTreeMap<String, ProjectCheckSlot>,
}

/// 解析 `.zeroflow/project.yaml` 原文。
pub fn parse_project_harness_yaml(raw: &str) -> Result<ProjectHarnessConfig, String> {
    if raw.trim().is_empty() {
        return Ok(ProjectHarnessConfig::default());
    }
    from_yaml_str(raw).map_err(|e| format!("解析 .zeroflow/project.yaml 失败: {e}"))
}

/// 绑定验证快照的单个交付件版本与内容哈希。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactDigestRef {
    pub version: u32,
    pub blake3: String,
}

/// 单条验证器执行结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifierRunStatus {
    Passed,
    Failed,
    Skipped,
    Rejected,
}

/// 单条验证器执行结果明细。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifierRunResult {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub layer: VerifierLayer,
    pub kind_label: String,
    pub required: bool,
    pub status: VerifierRunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tail: Option<String>,
}

/// 持久化至 `<node_dir>/.zf-verify/verification.latest.json` 的节点验证交付件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeVerificationDeliverable {
    pub schema: String,
    pub flow_id: String,
    pub node_key: String,
    pub attempt: u32,
    pub verified_at: String,
    pub passed: bool,
    #[serde(default)]
    pub artifact_digests: BTreeMap<String, ArtifactDigestRef>,
    #[serde(default)]
    pub results: Vec<VerifierRunResult>,
    #[serde(default)]
    pub relative_path: String,
}

impl NodeVerificationDeliverable {
    pub const SCHEMA: &'static str = "zeroflow-verify/v1";
}

/// 节点在最后一次修改之后真实执行过的命令证据条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutedCommandEvidence {
    pub tool_name: String,
    pub command: String,
    pub is_error: bool,
    pub executed_at: String,
}

/// 零配置被动客观证据汇总（嵌入 `.zf-completion.json`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveEvidenceSummary {
    pub mutation_tool_calls: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mutation_at: Option<String>,
    #[serde(default)]
    pub post_mutation_commands: Vec<ExecutedCommandEvidence>,
    pub post_mutation_checks_run: bool,
    pub unverified_mutation_warning: bool,
}

/// 对比已落盘验证报告与当前交付件集合，返回发生版本/哈希变化或新增的 `artifact_key` 列表。
pub fn detect_stale_verification_artifacts(
    report: &NodeVerificationDeliverable,
    current_digests: &BTreeMap<String, ArtifactDigestRef>,
) -> Vec<String> {
    let mut stale = Vec::new();
    for (key, recorded) in &report.artifact_digests {
        match current_digests.get(key) {
            Some(cur) if cur.version == recorded.version && cur.blake3 == recorded.blake3 => {}
            _ => stale.push(key.clone()),
        }
    }
    for key in current_digests.keys() {
        if !report.artifact_digests.contains_key(key) {
            stale.push(key.clone());
        }
    }
    stale.sort();
    stale.dedup();
    stale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_harness_yaml_supports_shorthand_and_detailed_slots() {
        let yaml = r#"
checks:
  test: "cargo test --offline"
  lint:
    command: "cargo clippy --offline"
    timeout_secs: 60
    cwd: "crates"
    expect_exit_code: 0
    description: "静态检查"
"#;
        let cfg = parse_project_harness_yaml(yaml).expect("应能解析简写与详写双形态");
        let t = cfg.checks.get("test").unwrap();
        assert_eq!(t.command(), "cargo test --offline");
        assert_eq!(t.timeout_secs(), None);
        let l = cfg.checks.get("lint").unwrap();
        assert_eq!(l.command(), "cargo clippy --offline");
        assert_eq!(l.timeout_secs(), Some(60));
        assert_eq!(l.cwd(), Some("crates"));
        assert_eq!(l.expect_exit_code(), Some(0));
    }

    #[test]
    fn stale_verification_detection_catches_version_hash_and_new_artifacts() {
        let mut recorded = BTreeMap::new();
        recorded.insert(
            "n1.report".into(),
            ArtifactDigestRef {
                version: 1,
                blake3: "aaa".into(),
            },
        );
        let report = NodeVerificationDeliverable {
            schema: NodeVerificationDeliverable::SCHEMA.into(),
            flow_id: "f1".into(),
            node_key: "n1".into(),
            attempt: 1,
            verified_at: "2026-12-29T00:00:00Z".into(),
            passed: true,
            artifact_digests: recorded,
            results: Vec::new(),
            relative_path: String::new(),
        };

        let mut same = BTreeMap::new();
        same.insert(
            "n1.report".into(),
            ArtifactDigestRef {
                version: 1,
                blake3: "aaa".into(),
            },
        );
        assert!(detect_stale_verification_artifacts(&report, &same).is_empty());

        let mut updated = BTreeMap::new();
        updated.insert(
            "n1.report".into(),
            ArtifactDigestRef {
                version: 2,
                blake3: "bbb".into(),
            },
        );
        updated.insert(
            "n1.extra".into(),
            ArtifactDigestRef {
                version: 1,
                blake3: "ccc".into(),
            },
        );
        assert_eq!(
            detect_stale_verification_artifacts(&report, &updated),
            vec!["n1.extra".to_string(), "n1.report".to_string()]
        );
    }
}
