//! `.zeroflow` 只读交付金库管理器：代理写入、版本快照、完整性审计、渐进式召回与 Diff。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use similar::TextDiff;
use thiserror::Error;
use zf_contracts::dsl::{find_node_spec, ArtifactSpec, NodeKind, NodeSpec, WorkflowSpec};
use zf_contracts::ipc::RecallLevel;
use zf_contracts::model::{
    ArtifactLineageRef, ArtifactType, CommentSeverity, DevTraceSpan, FlowEvent, HandoffPacket,
    HandoffSignalKind, IncidentRecord, InlineCommentThread, ThreadStatus,
};
use zf_contracts::verifier::{
    detect_stale_verification_artifacts, ArtifactDigestRef, NodeVerificationDeliverable,
    PassiveEvidenceSummary, VerifierRunStatus, VerifierSpec,
};
use zf_contracts::plan::extract_plan_from_markdown;
use zf_store::{ArtifactVersionRecord, Store, StoreError};

use crate::git_checkpoint::{capture_git_checkpoint, is_git_repo, GitCaptureError};
use crate::template::{validate_markdown_against_template, TemplateError};

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("模板校验失败: {0}")]
    Template(#[from] TemplateError),
    #[error("Git Checkpoint 失败: {0}")]
    Git(#[from] GitCaptureError),
    #[error("安全告警: `.zeroflow` 受管文件 `{path}` 遭到旁路篡改（预期 {expected}，实际 {actual}）")]
    TamperDetected {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("找不到交付件声明或实例 `{0}`")]
    ArtifactNotFound(String),
    #[error("节点 `{node}` 缺少必填交付件: {missing:?}")]
    MissingRequiredArtifacts { node: String, missing: Vec<String> },
    #[error("交付件版本 `{key}@v{version}` 不存在")]
    VersionNotFound { key: String, version: u32 },
    #[error("校验失败: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceToml {
    pub schema: u32,
    pub workspace_id: String,
    pub name: String,
    pub default_runtime: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    pub max_concurrency: u32,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub mcps: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub cli_tools: Vec<String>,
}

/// 登记交付件时附带的版本血缘元数据。
#[derive(Debug, Clone, Default)]
pub struct ArtifactLineageInput {
    pub produced_by_span_id: Option<String>,
    pub derived_from: Vec<ArtifactLineageRef>,
    pub template_version: Option<String>,
    pub model_id: Option<String>,
    pub active_lesson_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RegisterInput {
    pub flow_id: String,
    pub node_key: String,
    pub spec: ArtifactSpec,
    pub dir_rel_path: String,
    pub from_path: Option<PathBuf>,
    pub content: Option<String>,
    pub from_git: bool,
    pub git_cwd: Option<PathBuf>,
    pub registered_by: String,
    pub template_root: PathBuf,
    pub metadata: BTreeMap<String, serde_json::Value>,
}

fn default_true_bool() -> bool {
    true
}

/// 不可变人工审核交付件元数据（落盘至 `<node_dir>/.zf-reviews/<artifact>.review.v<ver>.r<round>.md`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanReviewDeliverable {
    pub schema: String,
    pub approval_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub artifact_key: String,
    pub artifact_name: String,
    pub reviewed_version: u32,
    pub reviewed_blake3: String,
    pub round: u32,
    /// `approved` | `request_changes` | `commented`
    pub verdict: String,
    pub summary: String,
    pub reviewer: String,
    pub reviewed_at: String,
    pub open_blockers_count: usize,
    pub threads_count: usize,
    pub relative_path: String,
}

/// 单个需人工审核交付件的核验条目（检测缺失、失效/stale、被拒绝或存在未关闭 Blocker）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanReviewCheckItem {
    pub artifact_key: String,
    pub source_node_key: String,
    pub required: bool,
    /// `approved` | `missing` | `stale` | `rejected` | `commented` | `artifact_missing`
    pub status: String,
    pub latest_artifact_version: Option<u32>,
    pub latest_artifact_blake3: Option<String>,
    pub reviewed_version: Option<u32>,
    pub reviewed_blake3: Option<String>,
    pub round: Option<u32>,
    pub review_deliverable_path: Option<String>,
    pub open_blockers_count: usize,
    pub reason: Option<String>,
}

/// 工作流节点递归核验时单个后代节点的检查结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildNodeCheckItem {
    pub node_key: String,
    pub kind: String,
    pub status: String,
    pub has_completion_deliverable: bool,
    pub completion_path: Option<String>,
    pub passed: bool,
    pub reason: Option<String>,
}

/// 标准节点完成交付件（由 `zf node finish` 直接生成，同步物化为 `.zf-completion.md` 与 `.zf-completion.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeCompletionDeliverable {
    pub schema: String,
    pub flow_id: String,
    pub node_key: String,
    pub node_title: String,
    pub node_kind: String,
    pub attempt: u32,
    pub summary: String,
    pub chosen_output: String,
    pub chosen_output_label: String,
    pub is_error_exit: bool,
    pub check_passed: bool,
    pub routed_targets: Vec<String>,
    pub check: DeliverableCompleteness,
    pub completion_md_path: String,
    pub completion_json_path: String,
    pub generated_by: String,
    pub generated_at: String,
    /// 领域无关的跨节点结构化交接包（随完成件持久化，供下游直连注入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffPacket>,
    /// 本次收口执行的 L1~L3 晚绑定验证门禁结果快照（无门禁时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<NodeVerificationDeliverable>,
    /// 零配置被动客观证据摘要（即使未配置主动 Verifier 也记录修改后是否跑过校验命令）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passive_evidence: Option<PassiveEvidenceSummary>,
}

/// 写入人工审核交付件的输入参数。
#[derive(Debug, Clone)]
pub struct WriteReviewDeliverableInput {
    pub flow_id: String,
    pub node_key: String,
    pub dir_rel_path: String,
    pub approval_id: String,
    pub artifact_key: String,
    pub artifact_name: String,
    pub reviewed_version: u32,
    pub reviewed_blake3: String,
    pub verdict: String,
    pub summary: String,
    pub reviewer: String,
    pub threads: Vec<InlineCommentThread>,
}

/// 写入标准节点完成交付件的输入参数。
#[derive(Debug, Clone)]
pub struct WriteCompletionDeliverableInput {
    pub flow_id: String,
    pub node_key: String,
    pub node_title: String,
    pub node_kind: String,
    pub dir_rel_path: String,
    pub attempt: u32,
    pub summary: String,
    pub chosen_output: String,
    pub chosen_output_label: String,
    pub is_error_exit: bool,
    pub routed_targets: Vec<String>,
    pub check: DeliverableCompleteness,
    /// 可选的结构化跨节点交接包。
    pub handoff: Option<HandoffPacket>,
    /// 可选的晚绑定验证门禁执行报告。
    pub verification: Option<NodeVerificationDeliverable>,
    /// 可选的被动客观证据摘要。
    pub passive_evidence: Option<PassiveEvidenceSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverableAcceptanceItem {
    pub artifact_key: String,
    pub source_node_key: String,
    pub name: String,
    pub artifact_type: ArtifactType,
    pub required: bool,
    pub inherited: bool,
    pub status: String,
    pub version: Option<u32>,
    pub relative_path: Option<String>,
    pub blake3: Option<String>,
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub review_required: bool,
    #[serde(default)]
    pub review_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverableCompleteness {
    pub passed: bool,
    pub complete: bool,
    pub integrity_ok: bool,
    #[serde(default = "default_true_bool")]
    pub review_ok: bool,
    #[serde(default = "default_true_bool")]
    pub children_ok: bool,
    pub target_node: Option<String>,
    pub required: Vec<String>,
    pub registered: Vec<String>,
    pub missing: Vec<String>,
    pub optional_registered: Vec<String>,
    pub tampered_files: Vec<String>,
    #[serde(default)]
    pub missing_reviews: Vec<String>,
    #[serde(default)]
    pub stale_reviews: Vec<String>,
    #[serde(default)]
    pub incomplete_children: Vec<String>,
    #[serde(default)]
    pub items: Vec<DeliverableAcceptanceItem>,
    #[serde(default)]
    pub review_checks: Vec<HumanReviewCheckItem>,
    #[serde(default)]
    pub child_node_checks: Vec<ChildNodeCheckItem>,
    #[serde(default)]
    pub inherited_from_nodes: Vec<String>,
    /// 已落盘验证报告因交付件版本或哈希变更而过期的 `artifact_key` 列表。
    #[serde(default)]
    pub stale_verifications: Vec<String>,
    /// 因上游交付件改版而被血缘脏标记传播波及的 `artifact_key` 列表。
    #[serde(default)]
    pub stale_artifacts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalMaterializeResult {
    pub flow_id: String,
    pub journal_md_path: String,
    pub summary_json_path: String,
    pub trajectory_jsonl_path: String,
    pub spans_count: usize,
    pub summary: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowArchiveBundle {
    pub flow_id: String,
    pub archive_path: String,
    pub manifest_path: String,
    pub blake3: String,
    pub size_bytes: u64,
    pub file_count: usize,
    pub archived_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallOutput {
    pub artifact_key: String,
    pub version: u32,
    pub artifact_type: ArtifactType,
    pub relative_path: String,
    pub size_bytes: u64,
    pub headings: Vec<String>,
    pub content: String,
    pub truncated: bool,
}

#[derive(Clone)]
pub struct ArtifactVault {
    workspace_root: PathBuf,
    /// 可选宿主私有真相根目录（如 `$ZF_HOME/vaults/<ws_id>`）。
    /// 当设置时，不可变 `.versions/`、`events.jsonl`、`flow.yaml` 与 `package/` 以宿主目录为唯一真相，
    /// 工作区 `$WORKSPACE/.zeroflow/` 仅作为单向只读物化镜像，随时可从真相库完整重建。
    truth_root: Option<PathBuf>,
    store: Store,
}

impl ArtifactVault {
    pub fn new(workspace_root: impl Into<PathBuf>, store: Store) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            truth_root: None,
            store,
        }
    }

    pub fn with_truth_root(
        workspace_root: impl Into<PathBuf>,
        truth_root: impl Into<PathBuf>,
        store: Store,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            truth_root: Some(truth_root.into()),
            store,
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn truth_root(&self) -> Option<&Path> {
        self.truth_root.as_deref()
    }

    pub fn is_host_truth_isolated(&self) -> bool {
        self.truth_root.is_some()
    }

    pub fn zeroflow_dir(&self) -> PathBuf {
        self.workspace_root.join(".zeroflow")
    }

    pub fn flow_dir(&self, flow_id: &str) -> PathBuf {
        self.zeroflow_dir().join("flows").join(flow_id)
    }

    /// 宿主真相流目录：隔离模式下位于 `$ZF_HOME/vaults/<ws>/flows/<flow_id>`，否则退回工作区 `.zeroflow/flows/<flow_id>`。
    pub fn truth_flow_dir(&self, flow_id: &str) -> PathBuf {
        match &self.truth_root {
            Some(root) => root.join("flows").join(flow_id),
            None => self.flow_dir(flow_id),
        }
    }

    /// 锁定在该工作流实例上的 `.zfw` 插件包持久化快照目录。
    pub fn flow_package_dir(&self, flow_id: &str) -> PathBuf {
        self.truth_flow_dir(flow_id).join("package")
    }

    pub fn archives_dir(&self) -> PathBuf {
        self.zeroflow_dir().join("archives")
    }

    pub fn init_workspace(&self, cfg: &WorkspaceToml) -> Result<PathBuf, VaultError> {
        let zf_dir = self.zeroflow_dir();
        fs::create_dir_all(zf_dir.join("flows"))?;
        if let Some(root) = &self.truth_root {
            fs::create_dir_all(root.join("flows"))?;
        }
        let cfg_path = zf_dir.join("workspace.toml");
        let toml_str = toml::to_string_pretty(cfg)
            .map_err(|e| VaultError::Validation(format!("序列化 workspace.toml 失败: {e}")))?;
        write_readonly_file(&cfg_path, toml_str.as_bytes())?;
        Ok(zf_dir)
    }

    pub fn init_flow_space(
        &self,
        flow_id: &str,
        workflow_yaml: &str,
        node_dirs: &[String],
    ) -> Result<PathBuf, VaultError> {
        let truth_dir = self.truth_flow_dir(flow_id);
        let mirror_dir = self.flow_dir(flow_id);
        fs::create_dir_all(truth_dir.join(".versions"))?;
        fs::create_dir_all(&mirror_dir)?;
        for rel in node_dirs {
            fs::create_dir_all(truth_dir.join(rel))?;
            if self.truth_root.is_some() {
                fs::create_dir_all(mirror_dir.join(rel))?;
            }
        }

        self.write_managed_file(flow_id, "flow.yaml", workflow_yaml.as_bytes())?;
        let events_path = truth_dir.join("events.jsonl");
        if !events_path.exists() {
            self.write_managed_file(flow_id, "events.jsonl", b"")?;
        }
        self.refresh_flow_docs(flow_id)?;
        Ok(mirror_dir)
    }

    pub fn ensure_sub_dir(&self, flow_id: &str, rel_dir: &str) -> Result<(), VaultError> {
        fs::create_dir_all(self.truth_flow_dir(flow_id).join(rel_dir))?;
        if self.truth_root.is_some() {
            fs::create_dir_all(self.flow_dir(flow_id).join(rel_dir))?;
        }
        Ok(())
    }

    /// 登记交付件（无显式血缘上下文的兼容入口）。
    pub fn register_artifact(&self, input: RegisterInput) -> Result<ArtifactVersionRecord, VaultError> {
        self.register_artifact_with_lineage(input, ArtifactLineageInput::default())
    }

    /// 登记交付件并写入版本血缘元数据：校验类型/模板、落盘 `.versions/`、更新工作副本并记录私有 BLAKE3 基线。
    pub fn register_artifact_with_lineage(
        &self,
        input: RegisterInput,
        lineage: ArtifactLineageInput,
    ) -> Result<ArtifactVersionRecord, VaultError> {
        let artifact_key = format!("{}.{}", input.node_key, input.spec.name);
        let prev = self
            .store
            .latest_artifact_version(&input.flow_id, &artifact_key)?;
        let next_version = prev.as_ref().map_or(1, |p| p.version + 1);

        let (payload_bytes, mime, git_ref, changed_files) = match input.spec.artifact_type {
            ArtifactType::Markdown => {
                let bytes = if let Some(inline_text) = &input.content {
                    inline_text.as_bytes().to_vec()
                } else {
                    let src = input.from_path.as_ref().ok_or_else(|| {
                        VaultError::Validation(
                            "markdown 类型交付件必须提供 `content` 或 `--from <path>`".into(),
                        )
                    })?;
                    fs::read(src)?
                };
                let text = String::from_utf8(bytes.clone()).map_err(|_| {
                    VaultError::Validation("markdown 交付件必须是合法 UTF-8 文本".into())
                })?;
                if let Some(tpl_rel) = &input.spec.template {
                    let tpl_path = resolve_template_path(&input.template_root, tpl_rel);
                    let tpl_raw = fs::read_to_string(&tpl_path).map_err(|e| TemplateError::Io {
                        path: tpl_path.display().to_string(),
                        reason: e.to_string(),
                    })?;
                    validate_markdown_against_template(&text, &tpl_raw)?;
                }
                // 如果文档中包含 zeroflow-plan 块，登记前立即验证语法
                if text.contains("```zeroflow-plan") {
                    extract_plan_from_markdown(&text)
                        .map_err(|e| VaultError::Validation(format!("Plan 块校验失败: {e}")))?;
                }
                (bytes, "text/markdown".to_string(), None, Vec::new())
            }
            ArtifactType::Code => match (input.from_git, &input.from_path, &input.content) {
                (false, Some(src), _) => {
                    let bytes = fs::read(src)?;
                    (bytes, "text/x-diff".to_string(), None, Vec::new())
                }
                (false, None, Some(inline_diff)) => (
                    inline_diff.as_bytes().to_vec(),
                    "text/x-diff".to_string(),
                    None,
                    Vec::new(),
                ),
                _ => {
                    let git_dir = input
                        .git_cwd
                        .as_deref()
                        .unwrap_or(&self.workspace_root);
                    if !is_git_repo(git_dir) {
                        return Err(VaultError::Validation(
                            "工作空间不是 Git 仓库，请通过 `--from <patch_file>` 或 `content` 提供代码补丁".into(),
                        ));
                    }
                    let sanitized_key = artifact_key.replace('.', "/");
                    let ref_path = format!(
                        "refs/zf/checkpoints/{}/{}/v{}",
                        input.flow_id, sanitized_key, next_version
                    );
                    let prev_ref = prev.as_ref().and_then(|p| p.git_checkpoint_ref.as_deref());
                    let captured = capture_git_checkpoint(git_dir, &ref_path, prev_ref)?;
                    (
                        captured.unified_diff.into_bytes(),
                        "text/x-diff".to_string(),
                        captured.ref_name,
                        captured.changed_files,
                    )
                }
            },
            ArtifactType::Data => {
                let bytes = if let Some(inline_text) = &input.content {
                    inline_text.as_bytes().to_vec()
                } else {
                    let src = input.from_path.as_ref().ok_or_else(|| {
                        VaultError::Validation(
                            "data 类型交付件必须提供 `content` 或 `--from <path>`".into(),
                        )
                    })?;
                    fs::read(src)?
                };
                let text = String::from_utf8(bytes.clone()).map_err(|_| {
                    VaultError::Validation("data 交付件必须是合法 UTF-8 文本".into())
                })?;
                let ext = input
                    .from_path
                    .as_deref()
                    .and_then(|p| p.extension())
                    .or_else(|| Path::new(&input.spec.path).extension())
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let (parsed_val, mime) = validate_data_payload(&text, &ext)?;
                if let Some(tpl_rel) = &input.spec.template {
                    let tpl_path = resolve_template_path(&input.template_root, tpl_rel);
                    let tpl_raw = fs::read_to_string(&tpl_path).map_err(|e| TemplateError::Io {
                        path: tpl_path.display().to_string(),
                        reason: e.to_string(),
                    })?;
                    validate_data_against_schema(&parsed_val, &tpl_raw)?;
                }
                (bytes, mime, None, Vec::new())
            }
            ArtifactType::Binary => {
                let src = input.from_path.as_ref().ok_or_else(|| {
                    VaultError::Validation("binary 类型交付件必须提供 `--from <path>`".into())
                })?;
                let bytes = fs::read(src)?;
                let mime = guess_binary_mime(src);
                (bytes, mime, None, Vec::new())
            }
        };

        let digest = blake3::hash(&payload_bytes).to_hex().to_string();
        let size_bytes = payload_bytes.len() as u64;

        // 1. 写入不可变版本快照目录 `.versions/<artifact_key>/v<N>/`
        let ver_rel_dir = format!(".versions/{artifact_key}/v{next_version}");
        let payload_name = match input.spec.artifact_type {
            ArtifactType::Markdown => "payload.md",
            ArtifactType::Code => "payload.patch",
            ArtifactType::Data => "payload.data",
            ArtifactType::Binary => "payload.bin",
        };
        let ver_payload_rel = format!("{ver_rel_dir}/{payload_name}");
        self.write_managed_file(&input.flow_id, &ver_payload_rel, &payload_bytes)?;

        // 2. 物化工作副本到 `<node_or_step_dir>/<spec.path>`
        let target_rel = format!("{}/{}", input.dir_rel_path, input.spec.path);
        self.write_managed_file(&input.flow_id, &target_rel, &payload_bytes)?;

        let now = Utc::now().to_rfc3339();
        let record = ArtifactVersionRecord {
            flow_id: input.flow_id.clone(),
            artifact_key: artifact_key.clone(),
            version: next_version,
            node_key: input.node_key.clone(),
            name: input.spec.name.clone(),
            artifact_type: input.spec.artifact_type,
            relative_path: target_rel,
            blake3: digest,
            size_bytes,
            mime,
            git_checkpoint_ref: git_ref,
            changed_files,
            registered_by: input.registered_by.clone(),
            metadata: input.metadata,
            created_at: now,
            produced_by_span_id: lineage.produced_by_span_id,
            derived_from: lineage.derived_from,
            template_version: lineage.template_version,
            model_id: lineage.model_id,
            active_lesson_ids: lineage.active_lesson_ids,
            stale: false,
        };

        let meta_json = serde_json::to_vec_pretty(&record)
            .map_err(|e| VaultError::Validation(e.to_string()))?;
        let meta_rel = format!("{ver_rel_dir}/meta.json");
        self.write_managed_file(&input.flow_id, &meta_rel, &meta_json)?;

        self.store.insert_artifact_version(&record)?;
        self.append_event_and_refresh(
            &input.flow_id,
            "artifact_registered",
            &input.registered_by,
            Some(&input.node_key),
            &serde_json::json!({
                "artifact_key": artifact_key,
                "version": next_version,
                "blake3": record.blake3,
            }),
        )?;

        Ok(record)
    }

    /// 核查工作流或特定节点：校验 `.zeroflow` 文件完整性基线 + 必填交付件是否齐全。
    pub fn verify_artifacts(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        target_node: Option<&str>,
    ) -> Result<Vec<String>, VaultError> {
        // 1. 核对私有库中记录的全部受管文件 BLAKE3 哈希（宿主真相 + 工作区镜像双校验）
        for (rel, expected_hash) in self.store.list_file_baselines(flow_id)? {
            let truth_full = self.truth_flow_dir(flow_id).join(&rel);
            let actual_bytes = fs::read(&truth_full).map_err(|_| VaultError::TamperDetected {
                path: rel.clone(),
                expected: expected_hash.clone(),
                actual: "<missing>".into(),
            })?;
            let actual_hash = blake3::hash(&actual_bytes).to_hex().to_string();
            if actual_hash != expected_hash {
                return Err(VaultError::TamperDetected {
                    path: rel,
                    expected: expected_hash,
                    actual: actual_hash,
                });
            }
            if self.truth_root.is_some() && !rel.starts_with(".versions/") {
                let mirror_full = self.flow_dir(flow_id).join(&rel);
                let mirror_bytes = fs::read(&mirror_full).map_err(|_| VaultError::TamperDetected {
                    path: rel.clone(),
                    expected: expected_hash.clone(),
                    actual: "<mirror_missing>".into(),
                })?;
                let mirror_hash = blake3::hash(&mirror_bytes).to_hex().to_string();
                if mirror_hash != expected_hash {
                    return Err(VaultError::TamperDetected {
                        path: rel,
                        expected: expected_hash,
                        actual: mirror_hash,
                    });
                }
            }
        }

        // 2. 校验必填交付件是否已登记（自动递归继承工作流节点及动态裂化节点下的全部子交付产物，零拷贝引用原产物）
        let check = self.check_deliverable_completeness(flow_id, wf, target_node, false)?;
        if !check.missing.is_empty() {
            return Err(VaultError::MissingRequiredArtifacts {
                node: target_node.unwrap_or("flow").to_string(),
                missing: check.missing,
            });
        }
        Ok(check.registered)
    }

    pub fn recall_artifact(
        &self,
        flow_id: &str,
        artifact_key: &str,
        level: RecallLevel,
        section: Option<&str>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<RecallOutput, VaultError> {
        let rec = self
            .store
            .latest_artifact_version(flow_id, artifact_key)?
            .ok_or_else(|| VaultError::ArtifactNotFound(artifact_key.to_string()))?;

        if rec.artifact_type == ArtifactType::Binary {
            return Ok(RecallOutput {
                artifact_key: rec.artifact_key,
                version: rec.version,
                artifact_type: rec.artifact_type,
                relative_path: rec.relative_path,
                size_bytes: rec.size_bytes,
                headings: Vec::new(),
                content: format!(
                    "[Binary Artifact] mime={}, size={} bytes, blake3={}",
                    rec.mime, rec.size_bytes, rec.blake3
                ),
                truncated: false,
            });
        }

        let text = self.read_version_payload(flow_id, &rec)?;
        let headings: Vec<String> = text
            .lines()
            .filter(|l| l.starts_with('#'))
            .map(|l| l.trim().to_string())
            .collect();

        let (content, truncated) = match level {
            RecallLevel::Summary => {
                let preview: String = text.lines().take(20).collect::<Vec<_>>().join("\n");
                let has_more = text.lines().count() > 20;
                (preview, has_more)
            }
            RecallLevel::Section => {
                let needle = section.unwrap_or("");
                let slice = extract_markdown_section(&text, needle);
                (slice, false)
            }
            RecallLevel::Full => {
                let lines: Vec<&str> = text.lines().collect();
                let start = offset.unwrap_or(0).min(lines.len());
                let end = limit.map_or(lines.len(), |l| (start + l).min(lines.len()));
                let sliced = lines[start..end].join("\n");
                (sliced, end < lines.len())
            }
        };

        Ok(RecallOutput {
            artifact_key: rec.artifact_key,
            version: rec.version,
            artifact_type: rec.artifact_type,
            relative_path: rec.relative_path,
            size_bytes: rec.size_bytes,
            headings,
            content,
            truncated,
        })
    }

    pub fn diff_artifact(
        &self,
        flow_id: &str,
        artifact_key: &str,
        from_version: Option<u32>,
        to_version: Option<u32>,
    ) -> Result<String, VaultError> {
        let versions: Vec<ArtifactVersionRecord> = self
            .store
            .list_artifact_versions(flow_id)?
            .into_iter()
            .filter(|v| v.artifact_key == artifact_key)
            .collect();
        if versions.is_empty() {
            return Err(VaultError::ArtifactNotFound(artifact_key.to_string()));
        }
        let to_ver = to_version.unwrap_or_else(|| versions.last().unwrap().version);
        let from_ver = from_version.unwrap_or_else(|| to_ver.saturating_sub(1));

        let to_rec = versions
            .iter()
            .find(|v| v.version == to_ver)
            .ok_or_else(|| VaultError::VersionNotFound {
                key: artifact_key.to_string(),
                version: to_ver,
            })?;
        if to_rec.artifact_type == ArtifactType::Binary {
            return Err(VaultError::Validation(
                "binary 交付件不支持文本 Diff".into(),
            ));
        }

        let old_text = if from_ver == 0 {
            String::new()
        } else {
            let from_rec = versions.iter().find(|v| v.version == from_ver).ok_or_else(|| {
                VaultError::VersionNotFound {
                    key: artifact_key.to_string(),
                    version: from_ver,
                }
            })?;
            self.read_version_payload(flow_id, from_rec)?
        };
        let new_text = self.read_version_payload(flow_id, to_rec)?;

        let mut header_summary = String::new();
        if to_rec.artifact_type == ArtifactType::Data {
            if let Some(pointer_diff) = build_json_pointer_diff(&old_text, &new_text) {
                header_summary.push_str(&pointer_diff);
                header_summary.push_str("\n\n");
            }
        }
        let diff = TextDiff::from_lines(&old_text, &new_text);
        let unified = diff
            .unified_diff()
            .context_radius(3)
            .header(
                &format!("{}@v{}", to_rec.relative_path, from_ver),
                &format!("{}@v{}", to_rec.relative_path, to_ver),
            )
            .to_string();
        Ok(format!("{header_summary}{unified}"))
    }

    pub fn read_version_payload(
        &self,
        flow_id: &str,
        rec: &ArtifactVersionRecord,
    ) -> Result<String, VaultError> {
        let fname = match rec.artifact_type {
            ArtifactType::Markdown => "payload.md",
            ArtifactType::Code => "payload.patch",
            ArtifactType::Data => "payload.data",
            ArtifactType::Binary => {
                return Err(VaultError::Validation("binary 不支持按文本读取".into()))
            }
        };
        let p = self
            .truth_flow_dir(flow_id)
            .join(".versions")
            .join(&rec.artifact_key)
            .join(format!("v{}", rec.version))
            .join(fname);
        if p.exists() {
            Ok(fs::read_to_string(p)?)
        } else {
            let truth_rel = self.truth_flow_dir(flow_id).join(&rec.relative_path);
            if truth_rel.exists() {
                Ok(fs::read_to_string(truth_rel)?)
            } else {
                Ok(fs::read_to_string(
                    self.flow_dir(flow_id).join(&rec.relative_path),
                )?)
            }
        }
    }

    pub fn read_version_bytes(
        &self,
        flow_id: &str,
        rec: &ArtifactVersionRecord,
    ) -> Result<Vec<u8>, VaultError> {
        let fname = match rec.artifact_type {
            ArtifactType::Markdown => "payload.md",
            ArtifactType::Code => "payload.patch",
            ArtifactType::Data => "payload.data",
            ArtifactType::Binary => "payload.bin",
        };
        let p = self
            .truth_flow_dir(flow_id)
            .join(".versions")
            .join(&rec.artifact_key)
            .join(format!("v{}", rec.version))
            .join(fname);
        if p.exists() {
            Ok(fs::read(p)?)
        } else {
            let truth_rel = self.truth_flow_dir(flow_id).join(&rec.relative_path);
            if truth_rel.exists() {
                Ok(fs::read(truth_rel)?)
            } else {
                Ok(fs::read(self.flow_dir(flow_id).join(&rec.relative_path))?)
            }
        }
    }

    /// 追加单条审计事件至 SQLite 与 `events.jsonl`（受锁 O(1) 追加，不重刷 4 份快照文档）。
    pub fn append_event_only(
        &self,
        flow_id: &str,
        event_type: &str,
        actor: &str,
        node_key: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<FlowEvent, VaultError> {
        let ev = self
            .store
            .append_event(flow_id, event_type, actor, node_key, payload)?;
        let line = serde_json::to_string(&ev).map_err(|e| VaultError::Validation(e.to_string()))?;
        self.append_managed_jsonl_line(flow_id, "events.jsonl", &line)?;
        Ok(ev)
    }

    pub fn append_event_and_refresh(
        &self,
        flow_id: &str,
        event_type: &str,
        actor: &str,
        node_key: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<(), VaultError> {
        self.append_event_only(flow_id, event_type, actor, node_key, payload)?;
        self.refresh_flow_docs(flow_id)?;
        Ok(())
    }

    pub fn refresh_flow_docs(&self, flow_id: &str) -> Result<(), VaultError> {
        let bundle = self.store.render_flow_docs_bundle(flow_id)?;
        self.write_managed_file(flow_id, "README.md", bundle.readme_md.as_bytes())?;
        self.write_managed_file(flow_id, "RESUME.md", bundle.resume_md.as_bytes())?;
        self.write_managed_file(flow_id, "LEDGER.md", bundle.ledger_md.as_bytes())?;
        self.write_managed_file(flow_id, "STATE.json", bundle.state_json_pretty.as_bytes())?;
        Ok(())
    }

    /// 追加单条全过程开发追踪 Span 至 `journal/trajectory.jsonl`（受锁 O(1) 追加，字段强截断防止单行超大撑爆上下文）。
    pub fn append_trace_span_jsonl(
        &self,
        flow_id: &str,
        span: &DevTraceSpan,
    ) -> Result<(), VaultError> {
        let mut bounded = span.clone();
        bounded.input_summary = bounded
            .input_summary
            .map(|s| s.chars().take(2000).collect());
        bounded.output_summary = bounded
            .output_summary
            .map(|s| s.chars().take(2000).collect());
        bounded.error_message = bounded
            .error_message
            .map(|s| s.chars().take(2000).collect());
        let line = serde_json::to_string(&bounded)
            .map_err(|e| VaultError::Validation(e.to_string()))?;
        self.append_managed_jsonl_line(flow_id, "journal/trajectory.jsonl", &line)?;
        Ok(())
    }

    /// 在跨进程目录写锁保护下，以 O(1) 追加写更新受管 JSONL 文件并同步镜像与流式 BLAKE3 基线。
    fn append_managed_jsonl_line(
        &self,
        flow_id: &str,
        rel_path: &str,
        line: &str,
    ) -> Result<(), VaultError> {
        let norm_rel = rel_path.replace('\\', "/");
        let truth_dir = self.truth_flow_dir(flow_id);
        let _guard = FlowFileLockGuard::acquire(&truth_dir)?;
        let truth_full = truth_dir.join(&norm_rel);
        let payload = format!("{line}\n");

        append_readonly_file(&truth_full, payload.as_bytes())?;

        if self.truth_root.is_some() && !norm_rel.starts_with(".versions/") {
            let mirror_full = self.flow_dir(flow_id).join(&norm_rel);
            if mirror_full.exists() {
                append_readonly_file(&mirror_full, payload.as_bytes())?;
            } else {
                let bytes = fs::read(&truth_full)?;
                write_readonly_file(&mirror_full, &bytes)?;
            }
        }

        let hash = hash_file_streaming_blake3(&truth_full)?;
        self.store
            .upsert_file_baseline(flow_id, &norm_rel, &hash)?;
        Ok(())
    }

    /// 物化完整开发过程档案（`journal/DEVELOPMENT_JOURNAL.md` 与 `journal/summary.json`）。
    pub fn materialize_development_journal(
        &self,
        flow_id: &str,
    ) -> Result<JournalMaterializeResult, VaultError> {
        let flow = self.store.get_flow(flow_id)?;
        let nodes = self.store.list_nodes(flow_id)?;
        let spans = self
            .store
            .list_dev_trace_spans(flow_id, None, None, false, 0, 5000)
            .unwrap_or_default();
        let artifacts = self.store.list_artifact_versions(flow_id)?;
        let approvals = self.store.list_approvals(flow_id)?;
        let threads = self.store.list_review_threads(flow_id, None)?;
        let ledger = self
            .store
            .list_ledger_entries(flow_id, None, None, None)
            .unwrap_or_default();
        let metrics = self
            .store
            .list_node_metrics(Some(flow_id), 2000)
            .unwrap_or_default();

        let md = zf_store::render::render_development_journal_md(
            &flow, &nodes, &spans, &artifacts, &approvals, &threads, &ledger, &metrics,
        );
        let total_duration_ms: u64 = metrics.iter().map(|m| m.duration_ms).sum();
        let total_input_tokens: u64 = metrics.iter().map(|m| m.input_tokens).sum();
        let total_output_tokens: u64 = metrics.iter().map(|m| m.output_tokens).sum();
        let total_cost_usd: f64 = metrics.iter().map(|m| m.estimated_cost_usd).sum();
        let tool_errors = spans
            .iter()
            .filter(|s| s.span_kind == "tool_call" && s.status == "error")
            .count();
        let hook_blocks = spans
            .iter()
            .filter(|s| s.span_kind == "hook_decision" && matches!(s.status.as_str(), "blocked" | "warning"))
            .count();
        let summary_json = serde_json::json!({
            "schema": "zeroflow-journal-summary/v1",
            "flow_id": flow.flow_id,
            "workflow_id": flow.workflow_id,
            "status": flow.status,
            "spans_count": spans.len(),
            "artifacts_count": artifacts.len(),
            "approvals_count": approvals.len(),
            "threads_count": threads.len(),
            "ledger_entries_count": ledger.len(),
            "total_reworks": flow.total_reworks,
            "total_human_turns": flow.total_human_turns,
            "total_duration_ms": total_duration_ms,
            "total_input_tokens": total_input_tokens,
            "total_output_tokens": total_output_tokens,
            "total_estimated_cost_usd": total_cost_usd,
            "tool_errors": tool_errors,
            "hook_blocks_or_warnings": hook_blocks,
            "generated_at": Utc::now().to_rfc3339(),
        });
        let summary_str = serde_json::to_string_pretty(&summary_json)
            .map_err(|e| VaultError::Validation(e.to_string()))?;

        let md_rel = "journal/DEVELOPMENT_JOURNAL.md";
        let sum_rel = "journal/summary.json";
        self.write_managed_file(flow_id, md_rel, md.as_bytes())?;
        self.write_managed_file(flow_id, sum_rel, summary_str.as_bytes())?;

        Ok(JournalMaterializeResult {
            flow_id: flow_id.to_string(),
            journal_md_path: self.flow_dir(flow_id).join(md_rel).display().to_string(),
            summary_json_path: self.flow_dir(flow_id).join(sum_rel).display().to_string(),
            trajectory_jsonl_path: self
                .flow_dir(flow_id)
                .join("journal/trajectory.jsonl")
                .display()
                .to_string(),
            spans_count: spans.len(),
            summary: summary_json,
        })
    }

    /// 核查工作流或特定节点的交付产物完备性与完整性（工作流节点自动继承其下全部子节点需交付的产物，不拷贝副本）。
    /// 供工具在节点返回时自动验收并向编排 Agent 汇报交付产物的逐项交付情况。
    pub fn check_deliverable_completeness(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        target_node: Option<&str>,
        check_integrity: bool,
    ) -> Result<DeliverableCompleteness, VaultError> {
        let mut tampered_files = Vec::new();
        if check_integrity {
            for (rel, expected_hash) in self.store.list_file_baselines(flow_id)? {
                let truth_full = self.truth_flow_dir(flow_id).join(&rel);
                let truth_ok = fs::read(&truth_full)
                    .map(|b| blake3::hash(&b).to_hex().to_string() == expected_hash)
                    .unwrap_or(false);
                if !truth_ok {
                    tampered_files.push(rel);
                    continue;
                }
                if self.truth_root.is_some() && !rel.starts_with(".versions/") {
                    let mirror_full = self.flow_dir(flow_id).join(&rel);
                    let mirror_ok = fs::read(&mirror_full)
                        .map(|b| blake3::hash(&b).to_hex().to_string() == expected_hash)
                        .unwrap_or(false);
                    if !mirror_ok {
                        tampered_files.push(rel);
                    }
                }
            }
        }
        let tampered_set: HashSet<&str> = tampered_files.iter().map(String::as_str).collect();

        let all_versions = self.store.list_artifact_versions(flow_id)?;
        let mut latest_by_key: HashMap<String, ArtifactVersionRecord> = HashMap::new();
        for v in all_versions {
            latest_by_key
                .entry(v.artifact_key.clone())
                .and_modify(|cur| {
                    if v.version > cur.version {
                        *cur = v.clone();
                    }
                })
                .or_insert(v);
        }

        let all_nodes = self.store.list_nodes(flow_id)?;
        let expected_list = if let Some(target) = target_node {
            collect_expected_deliverables_for_target(wf, &all_nodes, target)
        } else {
            collect_expected_deliverables_for_flow(wf, &all_nodes)
        };

        let mut required = Vec::new();
        let mut registered = Vec::new();
        let mut missing = Vec::new();
        let mut optional_registered = Vec::new();
        let mut items = Vec::with_capacity(expected_list.len());
        let mut inherited_nodes_set: HashSet<String> = HashSet::new();
        let all_reviews = self.list_review_deliverables(flow_id).unwrap_or_default();
        let all_threads = self
            .store
            .list_review_threads(flow_id, None)
            .unwrap_or_default();

        let mut review_checks = Vec::new();
        let mut missing_reviews = Vec::new();
        let mut stale_reviews = Vec::new();

        for exp in expected_list {
            if exp.inherited {
                inherited_nodes_set.insert(exp.source_node_key.clone());
            }
            let latest = latest_by_key.get(&exp.artifact_key);
            let is_tampered = latest.is_some_and(|rec| {
                let norm = rec.relative_path.replace('\\', "/");
                tampered_set.contains(norm.as_str())
            });
            let status = match (latest, is_tampered, exp.spec.required) {
                (Some(_), true, _) => "tampered",
                (Some(_), false, _) => "delivered",
                (None, _, true) => "missing",
                (None, _, false) => "optional_missing",
            };

            let review_required = exp.spec.review_required
                || find_node_spec(wf, &exp.source_node_key)
                    .and_then(|ns| ns.review_gate.as_ref())
                    .is_some_and(|g| {
                        g.required && g.artifacts.iter().any(|a| a == &exp.spec.name)
                    });

            let mut item_review_status: Option<String> = None;
            if review_required {
                let open_blockers_count = all_threads
                    .iter()
                    .filter(|t| {
                        t.artifact_key == exp.artifact_key
                            && t.status == ThreadStatus::Open
                            && t.severity == CommentSeverity::Blocker
                    })
                    .count();
                let reviews_for_art: Vec<&HumanReviewDeliverable> = all_reviews
                    .iter()
                    .filter(|r| r.artifact_key == exp.artifact_key)
                    .collect();
                let latest_review = reviews_for_art
                    .iter()
                    .copied()
                    .max_by(|a, b| {
                        a.reviewed_version
                            .cmp(&b.reviewed_version)
                            .then_with(|| a.round.cmp(&b.round))
                            .then_with(|| a.reviewed_at.cmp(&b.reviewed_at))
                    });

                let (r_status, r_reason) = match latest {
                    None => (
                        "artifact_missing".to_string(),
                        Some(format!(
                            "交付件 `{}` 尚未登记，需先登记后主动调用 `zf_review_request` / `zf review request`",
                            exp.artifact_key
                        )),
                    ),
                    Some(art_rec) => match latest_review {
                        None => (
                            "missing".to_string(),
                            Some(format!(
                                "交付件 `{}@v{}` 尚未提供人工审核交付件，请主动调用 `zf_review_request`（或 `zf review request --artifact {}`）",
                                exp.artifact_key, art_rec.version, exp.spec.name
                            )),
                        ),
                        Some(rev) => {
                            let version_matches = rev.reviewed_version == art_rec.version
                                && rev.reviewed_blake3 == art_rec.blake3;
                            if !version_matches {
                                (
                                    "stale".to_string(),
                                    Some(format!(
                                        "交付件 `{}` 已更新至 v{}，旧审核交付件（v{} r{}）已自动失效，请针对最新版本重新发起人工审核",
                                        exp.artifact_key,
                                        art_rec.version,
                                        rev.reviewed_version,
                                        rev.round
                                    )),
                                )
                            } else if rev.verdict == "approved" {
                                if open_blockers_count > 0 {
                                    (
                                        "rejected".to_string(),
                                        Some(format!(
                                            "交付件 `{}@v{}` 仍有 {} 条未解决 Blocker 批注",
                                            exp.artifact_key, art_rec.version, open_blockers_count
                                        )),
                                    )
                                } else {
                                    ("approved".to_string(), None)
                                }
                            } else if rev.verdict == "request_changes" {
                                (
                                    "rejected".to_string(),
                                    Some(format!(
                                        "交付件 `{}@v{}` 最近一轮人工审核结论为 `request_changes`，请按批注修改、重新登记新版本并再次发起人工审核",
                                        exp.artifact_key, art_rec.version
                                    )),
                                )
                            } else {
                                (
                                    "commented".to_string(),
                                    Some(format!(
                                        "交付件 `{}@v{}` 最近一轮人工审核仅为评论（`commented`），尚未获得 `approved` 批准",
                                        exp.artifact_key, art_rec.version
                                    )),
                                )
                            }
                        }
                    },
                };

                if r_status == "stale" {
                    stale_reviews.push(exp.artifact_key.clone());
                } else if r_status != "approved" {
                    missing_reviews.push(exp.artifact_key.clone());
                }
                item_review_status = Some(r_status.clone());

                review_checks.push(HumanReviewCheckItem {
                    artifact_key: exp.artifact_key.clone(),
                    source_node_key: exp.source_node_key.clone(),
                    required: true,
                    status: r_status,
                    latest_artifact_version: latest.map(|r| r.version),
                    latest_artifact_blake3: latest.map(|r| r.blake3.clone()),
                    reviewed_version: latest_review.map(|r| r.reviewed_version),
                    reviewed_blake3: latest_review.map(|r| r.reviewed_blake3.clone()),
                    round: latest_review.map(|r| r.round),
                    review_deliverable_path: latest_review.map(|r| r.relative_path.clone()),
                    open_blockers_count,
                    reason: r_reason,
                });
            }

            if exp.spec.required {
                required.push(exp.artifact_key.clone());
                if latest.is_some() {
                    registered.push(exp.artifact_key.clone());
                } else {
                    missing.push(exp.artifact_key.clone());
                }
            } else if latest.is_some() {
                optional_registered.push(exp.artifact_key.clone());
            }

            items.push(DeliverableAcceptanceItem {
                artifact_key: exp.artifact_key,
                source_node_key: exp.source_node_key,
                name: exp.spec.name,
                artifact_type: exp.spec.artifact_type,
                required: exp.spec.required,
                inherited: exp.inherited,
                status: status.to_string(),
                version: latest.map(|r| r.version),
                relative_path: latest.map(|r| r.relative_path.clone()),
                blake3: latest.map(|r| r.blake3.clone()),
                size_bytes: latest.map(|r| r.size_bytes),
                review_required,
                review_status: item_review_status,
            });
        }

        // 若目标节点是工作流节点（或动态容器），递归检查全部非 skipped 子孙节点的状态与完成交付件
        let mut child_node_checks = Vec::new();
        let mut incomplete_children = Vec::new();
        if let Some(target) = target_node {
            let skipped_keys: HashSet<&str> = all_nodes
                .iter()
                .filter(|n| n.status == "skipped")
                .map(|n| n.node_key.as_str())
                .collect();
            let target_rec = all_nodes.iter().find(|n| n.node_key == target);
            let is_workflow_target = target_rec
                .is_some_and(|r| r.kind == "workflow" || r.is_dynamic)
                || find_node_spec(wf, target)
                    .is_some_and(|ns| ns.kind == NodeKind::Workflow || ns.dynamic);

            if is_workflow_target {
                let prefix = format!("{target}/");
                let mut descendants: Vec<&zf_store::NodeRecord> = all_nodes
                    .iter()
                    .filter(|n| {
                        n.node_key.starts_with(&prefix)
                            && n.kind != "start"
                            && n.status != "skipped"
                            && !has_skipped_ancestor(&n.node_key, Some(target), &skipped_keys)
                    })
                    .collect();
                descendants.sort_by(|a, b| a.node_key.cmp(&b.node_key));

                if descendants.is_empty() && target_rec.is_some_and(|r| r.is_dynamic) {
                    incomplete_children.push(format!("{target}/*"));
                    child_node_checks.push(ChildNodeCheckItem {
                        node_key: format!("{target}/*"),
                        kind: "dynamic".into(),
                        status: "unexpanded".into(),
                        has_completion_deliverable: false,
                        completion_path: None,
                        passed: false,
                        reason: Some(format!(
                            "动态容器节点 `{target}` 尚未展开子任务，请先执行 `zf dynamic expand --target {target}`"
                        )),
                    });
                }

                for child in descendants {
                    let completion_rel = format!("{}/.zf-completion.md", child.dir_rel_path);
                    let has_completion =
                        self.truth_flow_dir(flow_id).join(&completion_rel).is_file();
                    let passed = child.status == "completed";
                    let reason = if passed {
                        None
                    } else if child.kind == "end" && child.status == "ready" {
                        Some(format!(
                            "子工作流终点 `{}` 处于 `ready` 态，请先执行 `zf node accept --target {}` 收敛子工作流",
                            child.node_key, child.node_key
                        ))
                    } else {
                        Some(format!(
                            "子节点 `{}` 尚未完成（当前状态：`{}`）",
                            child.node_key, child.status
                        ))
                    };
                    if !passed {
                        incomplete_children.push(child.node_key.clone());
                    }
                    child_node_checks.push(ChildNodeCheckItem {
                        node_key: child.node_key.clone(),
                        kind: child.kind.clone(),
                        status: child.status.clone(),
                        has_completion_deliverable: has_completion,
                        completion_path: has_completion.then_some(completion_rel),
                        passed,
                        reason,
                    });
                }
            }
        }

        let mut inherited_from_nodes: Vec<String> = inherited_nodes_set.into_iter().collect();
        inherited_from_nodes.sort();

        let complete = missing.is_empty();
        let integrity_ok = tampered_files.is_empty();
        let review_ok = missing_reviews.is_empty() && stale_reviews.is_empty();
        let children_ok = incomplete_children.is_empty();
        let mut stale_artifacts: Vec<String> = self
            .store
            .list_stale_artifact_versions(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| {
                target_node.is_none_or(|tn| {
                    a.node_key == tn || a.node_key.starts_with(&format!("{tn}/"))
                })
            })
            .map(|a| a.artifact_key)
            .collect();
        stale_artifacts.sort();
        stale_artifacts.dedup();
        Ok(DeliverableCompleteness {
            passed: complete && integrity_ok && review_ok && children_ok,
            complete,
            integrity_ok,
            review_ok,
            children_ok,
            target_node: target_node.map(ToString::to_string),
            required,
            registered,
            missing,
            optional_registered,
            tampered_files,
            missing_reviews,
            stale_reviews,
            incomplete_children,
            items,
            review_checks,
            child_node_checks,
            inherited_from_nodes,
            stale_verifications: Vec::new(),
            stale_artifacts,
        })
    }

    /// 写入不可变人工审核交付件至 `<node_dir>/.zf-reviews/<artifact>.review.v<ver>.r<round>.md`。
    pub fn write_review_deliverable(
        &self,
        input: WriteReviewDeliverableInput,
    ) -> Result<HumanReviewDeliverable, VaultError> {
        let existing = self.list_review_deliverables(&input.flow_id).unwrap_or_default();
        let next_round = existing
            .iter()
            .filter(|r| {
                r.artifact_key == input.artifact_key && r.reviewed_version == input.reviewed_version
            })
            .map(|r| r.round)
            .max()
            .unwrap_or(0)
            + 1;

        let open_blockers_count = input
            .threads
            .iter()
            .filter(|t| t.status == ThreadStatus::Open && t.severity == CommentSeverity::Blocker)
            .count();
        let reviewed_at = Utc::now().to_rfc3339();
        let safe_name = input
            .artifact_name
            .replace(['/', '\\', ' '], "_");
        let rel_path = format!(
            "{}/.zf-reviews/{}.review.v{}.r{}.md",
            input.dir_rel_path.trim_end_matches('/'),
            safe_name,
            input.reviewed_version,
            next_round
        );

        let record = HumanReviewDeliverable {
            schema: "zeroflow-human-review/v1".into(),
            approval_id: input.approval_id,
            flow_id: input.flow_id.clone(),
            node_key: input.node_key,
            artifact_key: input.artifact_key,
            artifact_name: input.artifact_name,
            reviewed_version: input.reviewed_version,
            reviewed_blake3: input.reviewed_blake3,
            round: next_round,
            verdict: input.verdict,
            summary: input.summary,
            reviewer: input.reviewer,
            reviewed_at,
            open_blockers_count,
            threads_count: input.threads.len(),
            relative_path: rel_path.clone(),
        };

        let mut md = String::new();
        md.push_str("---\n");
        md.push_str(&format!("schema: {}\n", record.schema));
        md.push_str(&format!("approval_id: {}\n", record.approval_id));
        md.push_str(&format!("flow_id: {}\n", record.flow_id));
        md.push_str(&format!("node_key: {}\n", record.node_key));
        md.push_str(&format!("artifact_key: {}\n", record.artifact_key));
        md.push_str(&format!("artifact_name: {}\n", record.artifact_name));
        md.push_str(&format!("reviewed_version: {}\n", record.reviewed_version));
        md.push_str(&format!("reviewed_blake3: {}\n", record.reviewed_blake3));
        md.push_str(&format!("round: {}\n", record.round));
        md.push_str(&format!("verdict: {}\n", record.verdict));
        md.push_str(&format!("reviewer: {}\n", record.reviewer));
        md.push_str(&format!("reviewed_at: {}\n", record.reviewed_at));
        md.push_str(&format!(
            "open_blockers_count: {}\n",
            record.open_blockers_count
        ));
        md.push_str(&format!("threads_count: {}\n", record.threads_count));
        md.push_str("---\n");
        md.push_str(&format!(
            "# 人工审核交付件：`{}@v{}` (Round {})\n\n",
            record.artifact_key, record.reviewed_version, record.round
        ));
        md.push_str(&format!("- **裁决结论**：`{}`\n", record.verdict));
        md.push_str(&format!("- **评审人**：`{}`\n", record.reviewer));
        md.push_str(&format!("- **审批单号**：`{}`\n", record.approval_id));
        md.push_str(&format!(
            "- **绑定内容校验（BLAKE3）**：`{}`\n",
            record.reviewed_blake3
        ));
        md.push_str(&format!(
            "- **未解决 Blocker 数**：{}\n\n",
            record.open_blockers_count
        ));
        md.push_str("## 评审总结\n");
        if record.summary.trim().is_empty() {
            md.push_str("（无附加说明）\n");
        } else {
            md.push_str(record.summary.trim());
            md.push('\n');
        }
        if !input.threads.is_empty() {
            md.push_str("\n## 行内批注清单\n");
            for (idx, t) in input.threads.iter().enumerate() {
                let first_body = t
                    .comments
                    .first()
                    .map(|c| c.body.as_str())
                    .unwrap_or("");
                md.push_str(&format!(
                    "{}. [{:?} / {:?}] `{}:L{}-L{}` — {}\n",
                    idx + 1,
                    t.severity,
                    t.status,
                    t.file_path,
                    t.line_start,
                    t.line_end,
                    first_body.replace('\n', " ")
                ));
            }
        }

        self.write_managed_file(&input.flow_id, &rel_path, md.as_bytes())?;
        Ok(record)
    }

    /// 扫描工作流真相目录中全部不可变人工审核交付件（`.zf-reviews/*.md`）。
    pub fn list_review_deliverables(
        &self,
        flow_id: &str,
    ) -> Result<Vec<HumanReviewDeliverable>, VaultError> {
        let root = self.truth_flow_dir(flow_id);
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let mut rel_files = Vec::new();
        collect_files_recursive(&root, &root, &mut rel_files)?;
        let mut out = Vec::new();
        for rel in rel_files {
            if !rel.contains("/.zf-reviews/") || !rel.ends_with(".md") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(root.join(&rel)) {
                if let Some(parsed) = parse_review_deliverable_frontmatter(&raw, &rel) {
                    out.push(parsed);
                }
            }
        }
        out.sort_by(|a, b| {
            a.artifact_key
                .cmp(&b.artifact_key)
                .then_with(|| a.reviewed_version.cmp(&b.reviewed_version))
                .then_with(|| a.round.cmp(&b.round))
        });
        Ok(out)
    }

    /// 生成并固化标准节点完成交付件（`<node_dir>/.zf-completion.md` 与 `<node_dir>/.zf-completion.json`）。
    pub fn write_node_completion_deliverable(
        &self,
        input: WriteCompletionDeliverableInput,
    ) -> Result<NodeCompletionDeliverable, VaultError> {
        let dir_rel = input.dir_rel_path.trim_end_matches('/');
        let md_rel = format!("{dir_rel}/.zf-completion.md");
        let json_rel = format!("{dir_rel}/.zf-completion.json");
        let generated_at = Utc::now().to_rfc3339();

        let deliverable = NodeCompletionDeliverable {
            schema: "zeroflow-node-completion/v1".into(),
            flow_id: input.flow_id.clone(),
            node_key: input.node_key.clone(),
            node_title: input.node_title.clone(),
            node_kind: input.node_kind.clone(),
            attempt: input.attempt.max(1),
            summary: input.summary.clone(),
            chosen_output: input.chosen_output.clone(),
            chosen_output_label: input.chosen_output_label.clone(),
            is_error_exit: input.is_error_exit,
            check_passed: input.check.passed,
            routed_targets: input.routed_targets.clone(),
            check: input.check.clone(),
            completion_md_path: md_rel.clone(),
            completion_json_path: json_rel.clone(),
            generated_by: "zf-cli".into(),
            generated_at: generated_at.clone(),
            handoff: input.handoff.clone(),
            verification: input.verification.clone(),
            passive_evidence: input.passive_evidence.clone(),
        };

        let mut md = String::new();
        md.push_str("---\n");
        md.push_str(&format!("schema: {}\n", deliverable.schema));
        md.push_str(&format!("flow_id: {}\n", deliverable.flow_id));
        md.push_str(&format!("node_key: {}\n", deliverable.node_key));
        md.push_str(&format!("node_kind: {}\n", deliverable.node_kind));
        md.push_str(&format!("attempt: {}\n", deliverable.attempt));
        md.push_str(&format!("chosen_output: {}\n", deliverable.chosen_output));
        md.push_str(&format!(
            "chosen_output_label: {}\n",
            deliverable.chosen_output_label.replace('\n', " ")
        ));
        md.push_str(&format!("is_error_exit: {}\n", deliverable.is_error_exit));
        md.push_str(&format!("check_passed: {}\n", deliverable.check_passed));
        md.push_str("generated_by: zf-cli\n");
        md.push_str(&format!("generated_at: {}\n", deliverable.generated_at));
        md.push_str("---\n");
        md.push_str(&format!(
            "# 节点完成交付件：`{}` (`{}`)\n\n",
            deliverable.node_title, deliverable.node_key
        ));
        md.push_str("## 1. 任务总结（Agent 提交）\n");
        md.push_str(deliverable.summary.trim());
        md.push_str("\n\n");
        md.push_str("## 2. 选择的出口\n");
        md.push_str(&format!(
            "- 出口 ID：`{}`（{}）\n",
            deliverable.chosen_output, deliverable.chosen_output_label
        ));
        if deliverable.routed_targets.is_empty() {
            md.push_str("- 预设后继节点：（无预设后继连线）\n\n");
        } else {
            md.push_str(&format!(
                "- 预设后继节点：{}\n\n",
                deliverable
                    .routed_targets
                    .iter()
                    .map(|t| format!("`{t}`"))
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }

        md.push_str("## 3. 交付件清单\n");
        if deliverable.check.items.is_empty() {
            md.push_str("（该节点未声明业务交付件）\n\n");
        } else {
            md.push_str("| 交付件 | 来源节点 | 类型 | 版本 | 路径 | 审核状态 | 检查结果 |\n");
            md.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
            for item in &deliverable.check.items {
                let ver = item
                    .version
                    .map(|v| format!("v{v}"))
                    .unwrap_or_else(|| "-".into());
                let path = item
                    .relative_path
                    .as_deref()
                    .map(|p| format!("`{p}`"))
                    .unwrap_or_else(|| "-".into());
                let rev = item
                    .review_status
                    .as_deref()
                    .unwrap_or(if item.review_required { "未审核" } else { "免审核" });
                let chk_label = match item.status.as_str() {
                    "delivered" => "通过",
                    "tampered" => "完整性异常",
                    "missing" => "缺失",
                    _ => "可选未提供",
                };
                md.push_str(&format!(
                    "| `{}` | `{}` | {:?} | {} | {} | {} | {} |\n",
                    item.artifact_key,
                    item.source_node_key,
                    item.artifact_type,
                    ver,
                    path,
                    rev,
                    chk_label
                ));
            }
            md.push('\n');
        }

        md.push_str("## 4. 人工审核交付件\n");
        if deliverable.check.review_checks.is_empty() {
            md.push_str("（无强制人工审核要求）\n\n");
        } else {
            for rc in &deliverable.check.review_checks {
                let ver_s = rc
                    .latest_artifact_version
                    .map(|v| format!("v{v}"))
                    .unwrap_or_else(|| "未登记".into());
                let path_s = rc
                    .review_deliverable_path
                    .as_deref()
                    .map(|p| format!("`{p}`"))
                    .unwrap_or_else(|| "无".into());
                md.push_str(&format!(
                    "- `{}@{}`：`{}` · 评审交付件 {}（{} 条未解决 Blocker）\n",
                    rc.artifact_key, ver_s, rc.status, path_s, rc.open_blockers_count
                ));
            }
            md.push('\n');
        }

        md.push_str("## 5. 工具自动检查结果（客观核验，不替代编排决策）\n");
        md.push_str("- 出口合法性：通过\n");
        md.push_str(&format!(
            "- 必填交付件完整性：{}（{}/{}）\n",
            if deliverable.check.complete { "通过" } else { "未齐全" },
            deliverable.check.registered.len(),
            deliverable.check.required.len()
        ));
        md.push_str(&format!(
            "- 托管文件防篡改（BLAKE3）：{}\n",
            if deliverable.check.integrity_ok {
                "通过"
            } else {
                "异常"
            }
        ));
        if deliverable.check.child_node_checks.is_empty() {
            md.push_str("- 子工作流递归核验：不适用（普通任务节点）\n");
        } else {
            let done_cnt = deliverable
                .check
                .child_node_checks
                .iter()
                .filter(|c| c.passed)
                .count();
            md.push_str(&format!(
                "- 子工作流递归核验：{}（{}/{}）\n",
                if deliverable.check.children_ok {
                    "通过"
                } else {
                    "未完成"
                },
                done_cnt,
                deliverable.check.child_node_checks.len()
            ));
        }
        if deliverable.check.review_checks.is_empty() {
            md.push_str("- 人工审核交付件核验：不适用\n");
        } else {
            let ok_cnt = deliverable
                .check
                .review_checks
                .iter()
                .filter(|r| r.status == "approved")
                .count();
            md.push_str(&format!(
                "- 人工审核交付件核验：{}（{}/{}）\n",
                if deliverable.check.review_ok {
                    "通过（均匹配最新版本）"
                } else {
                    "未通过或已失效"
                },
                ok_cnt,
                deliverable.check.review_checks.len()
            ));
        }
        if deliverable.is_error_exit && !deliverable.check_passed {
            md.push_str(
                "- 备注：本次选择 `error` 出口上报阻塞/失败，已豁免硬门禁并如实记录上述未齐全/未审核状态，请上级编排自主决策后续处理。\n",
            );
        }

        if let Some(h) = &deliverable.handoff {
            md.push_str("\n## 6. 跨节点交接包（Handoff）\n");
            if !h.summary.trim().is_empty() {
                md.push_str(&format!("- 交接摘要：{}\n", h.summary.trim()));
            }
            if !h.decisions.is_empty() {
                md.push_str("- 关键裁决：\n");
                for d in &h.decisions {
                    if let Some(r) = d.rationale.as_deref().filter(|s| !s.trim().is_empty()) {
                        md.push_str(&format!("  - `{}`：{}（{}）\n", d.topic, d.decision, r.trim()));
                    } else {
                        md.push_str(&format!("  - `{}`：{}\n", d.topic, d.decision));
                    }
                }
            }
            if !h.references.is_empty() {
                md.push_str("- 关键引用：\n");
                for r in &h.references {
                    let kind = serde_json::to_value(r.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(ToString::to_string))
                        .unwrap_or_else(|| "artifact".into());
                    if let Some(n) = r.note.as_deref().filter(|s| !s.trim().is_empty()) {
                        md.push_str(&format!("  - [{kind}] `{}`（{}）\n", r.target, n.trim()));
                    } else {
                        md.push_str(&format!("  - [{kind}] `{}`\n", r.target));
                    }
                }
            }
            if !h.open_items.is_empty() {
                md.push_str(&format!("- 遗留与注意：{}\n", h.open_items.join("；")));
            }
            if h.signal.kind != HandoffSignalKind::None {
                let sk = serde_json::to_value(h.signal.kind)
                    .ok()
                    .and_then(|v| v.as_str().map(ToString::to_string))
                    .unwrap_or_else(|| "none".into());
                let sr = h
                    .signal
                    .reason
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" — {s}"))
                    .unwrap_or_default();
                md.push_str(&format!("- 控制面信号：`{sk}`{sr}\n"));
            }
        }

        if let Some(ver) = &deliverable.verification {
            md.push_str("\n## 7. 晚绑定验证门禁结果\n");
            md.push_str(&format!(
                "- 综合结论：{}\n",
                if ver.passed { "通过" } else { "未通过" }
            ));
            for r in &ver.results {
                let status = match r.status {
                    VerifierRunStatus::Passed => "passed",
                    VerifierRunStatus::Failed => "failed",
                    VerifierRunStatus::Skipped => "skipped",
                    VerifierRunStatus::Rejected => "rejected",
                };
                md.push_str(&format!(
                    "- `{}` (`{}`, {}ms): `{}` — {}\n",
                    r.id, r.kind_label, r.duration_ms, status, r.message
                ));
            }
        }

        if let Some(pe) = &deliverable.passive_evidence {
            md.push_str("\n## 8. 被动客观证据摘要\n");
            md.push_str(&format!(
                "- 业务修改类工具调用次数：{}\n",
                pe.mutation_tool_calls
            ));
            md.push_str(&format!(
                "- 修改后是否执行过校验命令：{}\n",
                if pe.post_mutation_checks_run {
                    "是"
                } else {
                    "否（未验证变更告警）"
                }
            ));
            if !pe.post_mutation_commands.is_empty() {
                md.push_str("- 修改后执行命令：\n");
                for cmd in &pe.post_mutation_commands {
                    md.push_str(&format!(
                        "  - `{}`（{}）\n",
                        cmd.command,
                        if cmd.is_error { "error" } else { "ok" }
                    ));
                }
            }
        }

        let json_bytes = serde_json::to_vec_pretty(&deliverable)
            .map_err(|e| VaultError::Validation(format!("序列化完成交付件失败: {e}")))?;
        self.write_managed_file(&input.flow_id, &md_rel, md.as_bytes())?;
        self.write_managed_file(&input.flow_id, &json_rel, &json_bytes)?;
        Ok(deliverable)
    }

    /// 读取指定节点最近一次固化的 `.zf-completion.json` 完成交付件（优先宿主真相目录，回退工作区镜像）。
    pub fn read_node_completion_deliverable(
        &self,
        flow_id: &str,
        dir_rel_path: &str,
    ) -> Option<NodeCompletionDeliverable> {
        let dir_rel = dir_rel_path.trim_end_matches('/');
        let json_rel = format!("{dir_rel}/.zf-completion.json");
        let truth_path = self.truth_flow_dir(flow_id).join(&json_rel);
        let raw = fs::read_to_string(&truth_path)
            .or_else(|_| fs::read_to_string(self.flow_dir(flow_id).join(&json_rel)))
            .ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// 持久化运行期 L3 动态挂载的验证门禁至 `<node_dir>/.zf-verify/runtime-verifiers.json`。
    pub fn save_runtime_verifiers(
        &self,
        flow_id: &str,
        dir_rel_path: &str,
        verifiers: &[VerifierSpec],
        replace: bool,
    ) -> Result<Vec<VerifierSpec>, VaultError> {
        let dir_rel = dir_rel_path.trim_end_matches('/');
        let rel = format!("{dir_rel}/.zf-verify/runtime-verifiers.json");
        let mut merged = if replace {
            Vec::new()
        } else {
            self.load_runtime_verifiers(flow_id, dir_rel_path)
        };
        for v in verifiers {
            if let Some(pos) = merged.iter().position(|e| e.id == v.id) {
                merged[pos] = v.clone();
            } else {
                merged.push(v.clone());
            }
        }
        let bytes = serde_json::to_vec_pretty(&merged)
            .map_err(|e| VaultError::Validation(format!("序列化运行期验证门禁失败: {e}")))?;
        self.write_managed_file(flow_id, &rel, &bytes)?;
        Ok(merged)
    }

    /// 读取指定节点通过运行期挂载的 L3 验证门禁清单。
    pub fn load_runtime_verifiers(&self, flow_id: &str, dir_rel_path: &str) -> Vec<VerifierSpec> {
        let dir_rel = dir_rel_path.trim_end_matches('/');
        let rel = format!("{dir_rel}/.zf-verify/runtime-verifiers.json");
        let raw = fs::read_to_string(self.truth_flow_dir(flow_id).join(&rel))
            .or_else(|_| fs::read_to_string(self.flow_dir(flow_id).join(&rel)))
            .ok();
        raw.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// 持久化节点验证报告至 `<node_dir>/.zf-verify/verification.latest.json` 与按 attempt 归档的快照。
    pub fn write_node_verification_deliverable(
        &self,
        flow_id: &str,
        dir_rel_path: &str,
        report: &mut NodeVerificationDeliverable,
    ) -> Result<String, VaultError> {
        let dir_rel = dir_rel_path.trim_end_matches('/');
        let latest_rel = format!("{dir_rel}/.zf-verify/verification.latest.json");
        let attempt_rel = format!(
            "{dir_rel}/.zf-verify/verification.a{}.json",
            report.attempt.max(1)
        );
        report.relative_path = latest_rel.clone();
        let bytes = serde_json::to_vec_pretty(report)
            .map_err(|e| VaultError::Validation(format!("序列化验证报告失败: {e}")))?;
        self.write_managed_file(flow_id, &attempt_rel, &bytes)?;
        self.write_managed_file(flow_id, &latest_rel, &bytes)?;
        Ok(latest_rel)
    }

    /// 读取节点最近一次落盘的验证报告。
    pub fn read_latest_node_verification(
        &self,
        flow_id: &str,
        dir_rel_path: &str,
    ) -> Option<NodeVerificationDeliverable> {
        let dir_rel = dir_rel_path.trim_end_matches('/');
        let rel = format!("{dir_rel}/.zf-verify/verification.latest.json");
        let raw = fs::read_to_string(self.truth_flow_dir(flow_id).join(&rel))
            .or_else(|_| fs::read_to_string(self.flow_dir(flow_id).join(&rel)))
            .ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// 对比已落盘验证报告与当前交付件集合，返回版本/哈希已变化（stale）的 `artifact_key`。
    pub fn is_verification_stale(
        &self,
        report: &NodeVerificationDeliverable,
        current_digests: &BTreeMap<String, ArtifactDigestRef>,
    ) -> Vec<String> {
        detect_stale_verification_artifacts(report, current_digests)
    }

    // ────────────── v7.0 Phase 4 内容寻址黑匣子（Blob Store）与审计镜像 ──────────────

    /// 返回内容寻址去重对象库根目录（优先宿主真相目录 `truth_root/blobs`，回退 `.zeroflow/blobs`）。
    pub fn blobs_dir(&self) -> PathBuf {
        match &self.truth_root {
            Some(tr) => tr.join("blobs"),
            None => self.workspace_root.join(".zeroflow").join("blobs"),
        }
    }

    fn validate_blob_hash(hash: &str) -> Result<&str, VaultError> {
        let clean = hash.trim();
        if clean.is_empty()
            || clean.len() > 128
            || !clean.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(VaultError::Validation(format!("非法 Blob 哈希 `{hash}`")));
        }
        Ok(clean)
    }

    /// 写入内容寻址去重对象（原子 `.tmp` + `rename`，已存在则直接返回哈希）。
    pub fn put_blob(&self, data: &[u8]) -> Result<String, VaultError> {
        let hash = blake3::hash(data).to_hex().to_string();
        let dir = self.blobs_dir();
        fs::create_dir_all(&dir)?;
        let target = dir.join(&hash);
        if target.is_file() {
            return Ok(hash);
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = dir.join(format!("{hash}.{}.{nanos}.tmp", std::process::id()));
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &target)?;
        Ok(hash)
    }

    /// 读取指定哈希的原始字节内容。
    pub fn get_blob(&self, hash: &str) -> Result<Vec<u8>, VaultError> {
        let clean = Self::validate_blob_hash(hash)?;
        let path = self.blobs_dir().join(clean);
        Ok(fs::read(&path)?)
    }

    /// 读取指定哈希的 UTF-8 文本内容。
    pub fn get_blob_utf8(&self, hash: &str) -> Result<String, VaultError> {
        let bytes = self.get_blob(hash)?;
        String::from_utf8(bytes).map_err(|e| VaultError::Validation(format!("Blob 非 UTF-8: {e}")))
    }

    /// 判断指定哈希对象是否已存在于黑匣子对象库。
    pub fn has_blob(&self, hash: &str) -> bool {
        Self::validate_blob_hash(hash)
            .ok()
            .is_some_and(|h| self.blobs_dir().join(h).is_file())
    }

    /// 追加一条黑匣子清单行至 `<flow_dir>/.zf-audit/manifest.jsonl`。
    pub fn append_audit_manifest_line(
        &self,
        flow_id: &str,
        entry: &serde_json::Value,
    ) -> Result<(), VaultError> {
        self.append_audit_jsonl(flow_id, "manifest.jsonl", entry)
    }

    /// 追加一条统一错因账本记录至 `<flow_dir>/.zf-audit/incidents.jsonl`。
    pub fn append_audit_incident_line(
        &self,
        flow_id: &str,
        inc: &IncidentRecord,
    ) -> Result<(), VaultError> {
        let val = serde_json::to_value(inc)
            .map_err(|e| VaultError::Validation(format!("序列化 Incident 失败: {e}")))?;
        self.append_audit_jsonl(flow_id, "incidents.jsonl", &val)
    }

    fn append_audit_jsonl(
        &self,
        flow_id: &str,
        filename: &str,
        val: &serde_json::Value,
    ) -> Result<(), VaultError> {
        use std::io::Write;
        let line = format!(
            "{}\n",
            serde_json::to_string(val)
                .map_err(|e| VaultError::Validation(format!("序列化审计 JSONL 失败: {e}")))?
        );
        let audit_dir = self.truth_flow_dir(flow_id).join(".zf-audit");
        fs::create_dir_all(&audit_dir)?;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(audit_dir.join(filename))?;
        f.write_all(line.as_bytes())?;
        if self.truth_root.is_some() {
            let mirror_dir = self.flow_dir(flow_id).join(".zf-audit");
            let _ = fs::create_dir_all(&mirror_dir);
            if let Ok(mut mf) = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(mirror_dir.join(filename))
            {
                let _ = mf.write_all(line.as_bytes());
            }
        }
        Ok(())
    }

    /// 打包并归档指定工作流目录（含 `flow.yaml`、`README.md`、`RESUME.md`、`events.jsonl` 与全部交付件/版本快照）
    /// 为 `.zeroflow/archives/<flow-id>.tar.zst` 及 `<flow-id>.manifest.json`。
    pub fn package_flow_archive(
        &self,
        flow_id: &str,
        summary: Option<&str>,
        out_path_opt: Option<&Path>,
    ) -> Result<FlowArchiveBundle, VaultError> {
        let _ = self.materialize_development_journal(flow_id);
        self.refresh_flow_docs(flow_id)?;
        let fdir = self.truth_flow_dir(flow_id);
        if !fdir.is_dir() {
            return Err(VaultError::Validation(format!(
                "工作流目录 `{}` 不存在，无法打包归档",
                fdir.display()
            )));
        }

        let archive_path = match out_path_opt {
            Some(p) => p.to_path_buf(),
            None => self.archives_dir().join(format!("{flow_id}.tar.zst")),
        };
        if let Some(parent) = archive_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut rel_files = Vec::new();
        collect_files_recursive(&fdir, &fdir, &mut rel_files)?;
        rel_files.sort();

        // 在内存/临时文件构建 tar.zst 后以只读权限落盘
        let mut compressed_buf = Vec::new();
        {
            let encoder = zstd::stream::Encoder::new(&mut compressed_buf, 3)?;
            let mut tar_builder = tar::Builder::new(encoder);
            for rel in &rel_files {
                let full = fdir.join(rel);
                let archive_rel = format!("{flow_id}/{}", rel.replace('\\', "/"));
                tar_builder.append_path_with_name(&full, &archive_rel)?;
            }
            let encoder = tar_builder.into_inner()?;
            encoder.finish()?;
        }

        write_readonly_file(&archive_path, &compressed_buf)?;
        let digest = blake3::hash(&compressed_buf).to_hex().to_string();
        let size_bytes = compressed_buf.len() as u64;
        let archived_at = Utc::now().to_rfc3339();

        let flow = self.store.get_flow(flow_id)?;
        let artifacts = self.store.list_artifact_versions(flow_id)?;
        let manifest_path = archive_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{flow_id}.manifest.json"));
        let manifest_json = serde_json::json!({
            "schema": "zeroflow-archive/v1",
            "flow_id": flow.flow_id,
            "workspace_id": flow.workspace_id,
            "workflow_id": flow.workflow_id,
            "workflow_name": flow.workflow_name,
            "workflow_version": flow.workflow_version,
            "status": flow.status,
            "summary": summary,
            "archive_path": archive_path.display().to_string(),
            "blake3": digest,
            "size_bytes": size_bytes,
            "file_count": rel_files.len(),
            "archived_at": archived_at,
            "artifact_versions_count": artifacts.len(),
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest_json)
            .map_err(|e| VaultError::Validation(e.to_string()))?;
        write_readonly_file(&manifest_path, &manifest_bytes)?;
        if out_path_opt.is_none() {
            if let Some(root) = &self.truth_root {
                let truth_arch_dir = root.join("archives");
                let _ = write_readonly_file(
                    &truth_arch_dir.join(format!("{flow_id}.tar.zst")),
                    &compressed_buf,
                );
                let _ = write_readonly_file(
                    &truth_arch_dir.join(format!("{flow_id}.manifest.json")),
                    &manifest_bytes,
                );
            }
        }

        Ok(FlowArchiveBundle {
            flow_id: flow_id.to_string(),
            archive_path: archive_path.display().to_string(),
            manifest_path: manifest_path.display().to_string(),
            blake3: digest,
            size_bytes,
            file_count: rel_files.len(),
            archived_at,
        })
    }

    pub fn write_managed_file(
        &self,
        flow_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<(), VaultError> {
        let norm_rel = rel_path.replace('\\', "/");
        // 1. 始终先写入宿主真相目录
        let truth_full = self.truth_flow_dir(flow_id).join(&norm_rel);
        write_readonly_file(&truth_full, bytes)?;
        // 2. 宿主真相与工作区隔离时，单向物化镜像至工作区 `.zeroflow/`（内部 `.versions/` 仅留存于宿主真相库）
        if self.truth_root.is_some() && !norm_rel.starts_with(".versions/") {
            let mirror_full = self.flow_dir(flow_id).join(&norm_rel);
            write_readonly_file(&mirror_full, bytes)?;
        }
        let hash = blake3::hash(bytes).to_hex().to_string();
        self.store
            .upsert_file_baseline(flow_id, &norm_rel, &hash)?;
        Ok(())
    }

    /// 当检测到工作区 `.zeroflow/` 镜像被意外修改或删除时，从宿主真相库无损重建整个流镜像目录。
    pub fn rebuild_workspace_mirror(&self, flow_id: &str) -> Result<usize, VaultError> {
        if self.truth_root.is_none() {
            self.refresh_flow_docs(flow_id)?;
            return Ok(0);
        }
        let truth_dir = self.truth_flow_dir(flow_id);
        if !truth_dir.is_dir() {
            return Ok(0);
        }
        let mut rel_files = Vec::new();
        collect_files_recursive(&truth_dir, &truth_dir, &mut rel_files)?;
        let mut restored = 0usize;
        for rel in rel_files {
            if rel.starts_with(".versions/") || rel.starts_with("package/") {
                continue;
            }
            let bytes = fs::read(truth_dir.join(&rel))?;
            let mirror_full = self.flow_dir(flow_id).join(&rel);
            write_readonly_file(&mirror_full, &bytes)?;
            restored += 1;
        }
        Ok(restored)
    }
}

struct ExpectedDeliverable {
    artifact_key: String,
    source_node_key: String,
    spec: ArtifactSpec,
    inherited: bool,
}

fn push_expected_unique(
    out: &mut Vec<ExpectedDeliverable>,
    seen: &mut HashSet<String>,
    source_node_key: &str,
    spec: &ArtifactSpec,
    inherited: bool,
) {
    let artifact_key = format!("{source_node_key}.{}", spec.name);
    if seen.insert(artifact_key.clone()) {
        out.push(ExpectedDeliverable {
            artifact_key,
            source_node_key: source_node_key.to_string(),
            spec: spec.clone(),
            inherited,
        });
    }
}

fn collect_template_deliverables(
    prefix: &str,
    nodes: &[NodeSpec],
    out: &mut Vec<ExpectedDeliverable>,
    seen: &mut HashSet<String>,
) {
    for n in nodes {
        if matches!(n.kind, NodeKind::Start | NodeKind::End) {
            continue;
        }
        let child_key = format!("{prefix}/{}", n.id);
        match n.kind {
            NodeKind::Workflow => {
                for art in &n.artifacts {
                    push_expected_unique(out, seen, &child_key, art, true);
                }
                if let Some(sub) = &n.workflow {
                    let sub_prefix = if n.dynamic {
                        format!("{child_key}/*")
                    } else {
                        child_key
                    };
                    collect_template_deliverables(&sub_prefix, &sub.nodes, out, seen);
                }
            }
            NodeKind::Task => {
                let effective_key = if n.dynamic {
                    format!("{child_key}/*")
                } else {
                    child_key
                };
                for art in &n.artifacts {
                    push_expected_unique(out, seen, &effective_key, art, true);
                }
            }
            NodeKind::Start | NodeKind::End => {}
        }
    }
}

fn has_skipped_ancestor(
    node_key: &str,
    stop_at: Option<&str>,
    skipped_keys: &HashSet<&str>,
) -> bool {
    let mut cur = node_key;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        if stop_at == Some(parent) {
            break;
        }
        if skipped_keys.contains(parent) {
            return true;
        }
        cur = parent;
    }
    false
}

fn collect_expected_deliverables_for_target(
    wf: &WorkflowSpec,
    all_nodes: &[zf_store::NodeRecord],
    target_key: &str,
) -> Vec<ExpectedDeliverable> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let skipped_keys: HashSet<&str> = all_nodes
        .iter()
        .filter(|n| n.status == "skipped")
        .map(|n| n.node_key.as_str())
        .collect();
    if skipped_keys.contains(target_key) {
        return out;
    }

    let target_rec = all_nodes.iter().find(|n| n.node_key == target_key);
    let prefix = format!("{target_key}/");
    let descendants: Vec<&zf_store::NodeRecord> = all_nodes
        .iter()
        .filter(|n| {
            n.node_key.starts_with(&prefix)
                && n.kind != "start"
                && n.kind != "end"
                && n.status != "skipped"
                && !has_skipped_ancestor(&n.node_key, Some(target_key), &skipped_keys)
        })
        .collect();

    if let Some(rec) = target_rec {
        if rec.kind == "start" || rec.kind == "end" {
            return out;
        }
        if rec.is_dynamic {
            if descendants.is_empty() {
                if let Some(nspec) = find_node_spec(wf, target_key) {
                    if nspec.kind == NodeKind::Workflow {
                        for art in &nspec.artifacts {
                            push_expected_unique(&mut out, &mut seen, target_key, art, false);
                        }
                        if let Some(sub) = &nspec.workflow {
                            collect_template_deliverables(
                                &format!("{target_key}/*"),
                                &sub.nodes,
                                &mut out,
                                &mut seen,
                            );
                        }
                    } else {
                        let wildcard = format!("{target_key}/*");
                        for art in &nspec.artifacts {
                            push_expected_unique(&mut out, &mut seen, &wildcard, art, true);
                        }
                    }
                }
            }
        } else if rec.kind == "workflow" {
            if let Some(nspec) = find_node_spec(wf, target_key) {
                if rec.mode != "dynamic_item:workflow" {
                    for art in &nspec.artifacts {
                        push_expected_unique(&mut out, &mut seen, target_key, art, false);
                    }
                }
                if descendants.is_empty() {
                    if let Some(sub) = &nspec.workflow {
                        collect_template_deliverables(target_key, &sub.nodes, &mut out, &mut seen);
                    }
                }
            }
        } else if let Some(nspec) = find_node_spec(wf, target_key) {
            for art in &nspec.artifacts {
                push_expected_unique(&mut out, &mut seen, target_key, art, false);
            }
        }
    } else if let Some(nspec) = find_node_spec(wf, target_key) {
        if nspec.kind == NodeKind::Workflow {
            for art in &nspec.artifacts {
                push_expected_unique(&mut out, &mut seen, target_key, art, false);
            }
            if descendants.is_empty() {
                if let Some(sub) = &nspec.workflow {
                    let sub_prefix = if nspec.dynamic {
                        format!("{target_key}/*")
                    } else {
                        target_key.to_string()
                    };
                    collect_template_deliverables(&sub_prefix, &sub.nodes, &mut out, &mut seen);
                }
            }
        } else {
            for art in &nspec.artifacts {
                push_expected_unique(&mut out, &mut seen, target_key, art, false);
            }
        }
    }

    // 工作流节点与动态裂化节点自动继承其下全部已实例化子孙节点的交付产物（零拷贝引用原 artifact_key）
    for child in &descendants {
        if child.is_dynamic {
            let child_prefix = format!("{}/", child.node_key);
            let has_own_desc = descendants
                .iter()
                .any(|d| d.node_key.starts_with(&child_prefix));
            if !has_own_desc {
                if let Some(cspec) = find_node_spec(wf, &child.node_key) {
                    if cspec.kind == NodeKind::Workflow {
                        if let Some(sub) = &cspec.workflow {
                            collect_template_deliverables(
                                &format!("{}/*", child.node_key),
                                &sub.nodes,
                                &mut out,
                                &mut seen,
                            );
                        }
                    } else {
                        let wildcard = format!("{}/*", child.node_key);
                        for art in &cspec.artifacts {
                            push_expected_unique(&mut out, &mut seen, &wildcard, art, true);
                        }
                    }
                }
            }
        } else if child.kind == "workflow" {
            if child.mode != "dynamic_item:workflow" {
                if let Some(cspec) = find_node_spec(wf, &child.node_key) {
                    for art in &cspec.artifacts {
                        push_expected_unique(&mut out, &mut seen, &child.node_key, art, true);
                    }
                }
            }
        } else if let Some(cspec) = find_node_spec(wf, &child.node_key) {
            for art in &cspec.artifacts {
                push_expected_unique(&mut out, &mut seen, &child.node_key, art, true);
            }
        }
    }

    out.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
    out
}

fn collect_expected_deliverables_for_flow(
    wf: &WorkflowSpec,
    all_nodes: &[zf_store::NodeRecord],
) -> Vec<ExpectedDeliverable> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let skipped_keys: HashSet<&str> = all_nodes
        .iter()
        .filter(|n| n.status == "skipped")
        .map(|n| n.node_key.as_str())
        .collect();

    for node in all_nodes {
        if node.kind == "start"
            || node.kind == "end"
            || node.is_dynamic
            || node.status == "skipped"
            || has_skipped_ancestor(&node.node_key, None, &skipped_keys)
        {
            continue;
        }
        if node.kind == "workflow" && node.mode == "dynamic_item:workflow" {
            continue;
        }
        let Some(nspec) = find_node_spec(wf, &node.node_key) else {
            continue;
        };
        for art in &nspec.artifacts {
            push_expected_unique(&mut out, &mut seen, &node.node_key, art, false);
        }
    }

    out.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
    out
}

fn parse_review_deliverable_frontmatter(
    raw: &str,
    rel_path: &str,
) -> Option<HumanReviewDeliverable> {
    let rest = raw.strip_prefix("---\n").or_else(|| raw.strip_prefix("---\r\n"))?;
    let end_idx = rest.find("\n---").or_else(|| rest.find("\r\n---"))?;
    let fm = &rest[..end_idx];
    let mut map: HashMap<String, String> = HashMap::new();
    for line in fm.lines() {
        if let Some((k, v)) = line.split_once(':') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    if map.get("schema").map(String::as_str) != Some("zeroflow-human-review/v1") {
        return None;
    }
    Some(HumanReviewDeliverable {
        schema: map.remove("schema")?,
        approval_id: map.remove("approval_id").unwrap_or_default(),
        flow_id: map.remove("flow_id").unwrap_or_default(),
        node_key: map.remove("node_key").unwrap_or_default(),
        artifact_key: map.remove("artifact_key")?,
        artifact_name: map.remove("artifact_name").unwrap_or_default(),
        reviewed_version: map.get("reviewed_version")?.parse::<u32>().ok()?,
        reviewed_blake3: map.remove("reviewed_blake3").unwrap_or_default(),
        round: map
            .get("round")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1),
        verdict: map.remove("verdict")?,
        summary: String::new(),
        reviewer: map.remove("reviewer").unwrap_or_else(|| "human".into()),
        reviewed_at: map.remove("reviewed_at").unwrap_or_default(),
        open_blockers_count: map
            .get("open_blockers_count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0),
        threads_count: map
            .get("threads_count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0),
        relative_path: rel_path.to_string(),
    })
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
) -> Result<(), std::io::Error> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

fn resolve_template_path(root: &Path, rel: &str) -> PathBuf {
    // 优先检查 $ZEROFLOW_HOME/evolution/templates/<rel>（RSI 演化覆写真生效）
    if let Ok(env_home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            let evo = PathBuf::from(trimmed)
                .join("evolution")
                .join("templates")
                .join(rel);
            if evo.is_file() {
                return evo;
            }
        }
    }
    let direct = root.join(rel);
    if direct.exists() {
        return direct;
    }
    root.join("builtins").join("templates").join(rel)
}

/// 生成 `ArtifactType::Data` 结构化 JSON Pointer 字段级 Diff 摘要（兼容 JSON / YAML）。
fn build_json_pointer_diff(old_raw: &str, new_raw: &str) -> Option<String> {
    let parse = |s: &str| -> Option<serde_json::Value> {
        let t = s.trim();
        if t.is_empty() {
            return Some(serde_json::json!({}));
        }
        serde_json::from_str::<serde_json::Value>(t)
            .ok()
            .or_else(|| zf_contracts::yaml::from_yaml_str::<serde_json::Value>(t).ok())
    };
    let old_val = parse(old_raw)?;
    let new_val = parse(new_raw)?;
    let mut lines = Vec::new();
    collect_json_pointer_changes("", &old_val, &new_val, &mut lines);
    if lines.is_empty() {
        return Some("## 结构化字段变更（JSON Pointer）\n- 无结构化字段差异".to_string());
    }
    lines.truncate(100);
    Some(format!(
        "## 结构化字段变更（JSON Pointer）\n{}",
        lines.join("\n")
    ))
}

fn collect_json_pointer_changes(
    ptr: &str,
    old_v: &serde_json::Value,
    new_v: &serde_json::Value,
    out: &mut Vec<String>,
) {
    if old_v == new_v {
        return;
    }
    match (old_v, new_v) {
        (serde_json::Value::Object(om), serde_json::Value::Object(nm)) => {
            let mut keys: std::collections::BTreeSet<&String> = om.keys().collect();
            keys.extend(nm.keys());
            for k in keys {
                let esc = k.replace('~', "~0").replace('/', "~1");
                let child_ptr = format!("{ptr}/{esc}");
                match (om.get(k), nm.get(k)) {
                    (None, Some(nv)) => out.push(format!("+ {child_ptr}: {nv}")),
                    (Some(ov), None) => out.push(format!("- {child_ptr}: {ov}")),
                    (Some(ov), Some(nv)) => collect_json_pointer_changes(&child_ptr, ov, nv, out),
                    (None, None) => {}
                }
            }
        }
        _ => {
            let label = if ptr.is_empty() { "/" } else { ptr };
            out.push(format!("~ {label}: {old_v} -> {new_v}"));
        }
    }
}

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 跨进程目录级文件追加锁，防止 `zf hook` 与编排进程并发写入同一份 `events.jsonl` / `trajectory.jsonl`。
struct FlowFileLockGuard {
    lock_path: PathBuf,
}

impl FlowFileLockGuard {
    fn acquire(flow_dir: &Path) -> Result<Self, std::io::Error> {
        fs::create_dir_all(flow_dir)?;
        let lock_path = flow_dir.join(".zf-append.lock");
        let start = Instant::now();
        let timeout = Duration::from_secs(5);
        let stale_after = Duration::from_secs(30);
        let mut backoff = Duration::from_millis(2);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(Self { lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // 清理异常退出遗留的陈旧锁文件
                    if let Ok(meta) = fs::metadata(&lock_path) {
                        if let Ok(modified) = meta.modified() {
                            if SystemTime::now()
                                .duration_since(modified)
                                .is_ok_and(|age| age > stale_after)
                            {
                                let _ = fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if start.elapsed() >= timeout {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("等待文件锁超时: {}", lock_path.display()),
                        ));
                    }
                    std::thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_millis(20));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for FlowFileLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

fn set_readonly_flag(path: &Path, readonly: bool) -> Result<(), std::io::Error> {
    if !path.exists() {
        return Ok(());
    }
    let mut perms = fs::metadata(path)?.permissions();
    if perms.readonly() != readonly {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(readonly);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn append_readonly_file(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    set_readonly_flag(path, false)?;
    let write_res = (|| -> Result<(), std::io::Error> {
        let mut f = OpenOptions::new().create(true).append(true).open(path)?;
        f.write_all(bytes)?;
        f.flush()?;
        Ok(())
    })();
    let _ = set_readonly_flag(path, true);
    write_res
}

fn hash_file_streaming_blake3(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

/// 原子写入并设为只读：先写同目录唯一临时文件再 `rename` 覆盖，杜绝半截文件与并发残片。
fn write_readonly_file(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zf-file");
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{nanos}.{seq}.tmp", std::process::id()));

    let res = (|| -> Result<(), std::io::Error> {
        {
            let mut tmp = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            tmp.write_all(bytes)?;
            tmp.sync_data()?;
        }
        // Windows 下覆盖已存在的只读目标文件前必须解除只读位
        set_readonly_flag(path, false)?;
        #[cfg(not(windows))]
        {
            set_readonly_flag(&tmp_path, true)?;
            fs::rename(&tmp_path, path)?;
        }
        #[cfg(windows)]
        {
            if let Err(err) = fs::rename(&tmp_path, path) {
                if path.exists() {
                    let _ = fs::remove_file(path);
                    fs::rename(&tmp_path, path)?;
                } else {
                    return Err(err);
                }
            }
            set_readonly_flag(path, true)?;
        }
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

fn extract_markdown_section(markdown: &str, needle: &str) -> String {
    if needle.is_empty() {
        return markdown.to_string();
    }
    let mut capturing = false;
    let mut target_level = 0usize;
    let mut buf = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if capturing && level <= target_level {
                break;
            }
            if !capturing && trimmed.contains(needle) {
                capturing = true;
                target_level = level;
            }
        }
        if capturing {
            buf.push(line);
        }
    }
    buf.join("\n")
}

fn guess_binary_mime(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("zip") => "application/zip",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("html") | Some("htm") => "text/html",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv",
        Some("txt") | Some("log") => "text/plain",
        Some("yaml") | Some("yml") => "application/yaml",
        Some("toml") => "application/toml",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// 校验 `ArtifactType::Data` 交付件语法（支持 JSON / YAML / CSV），返回解析后的 JSON 视图与 MIME。
fn validate_data_payload(text: &str, ext: &str) -> Result<(Option<serde_json::Value>, String), VaultError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(VaultError::Validation("data 交付件内容不能为空".into()));
    }
    match ext {
        "json" => {
            let v: serde_json::Value = serde_json::from_str(trimmed)
                .map_err(|e| VaultError::Validation(format!("JSON 解析失败: {e}")))?;
            Ok((Some(v), "application/json".to_string()))
        }
        "yaml" | "yml" => {
            let v: serde_json::Value = zf_contracts::yaml::from_yaml_str(trimmed)
                .map_err(|e| VaultError::Validation(format!("YAML 解析失败: {e}")))?;
            Ok((Some(v), "application/yaml".to_string()))
        }
        "csv" => {
            let first_line = trimmed.lines().next().unwrap_or("").trim();
            if first_line.is_empty() {
                return Err(VaultError::Validation("CSV 交付件缺少表头行".into()));
            }
            Ok((None, "text/csv".to_string()))
        }
        _ => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok((Some(v), "application/json".to_string()))
            } else if let Ok(v) = zf_contracts::yaml::from_yaml_str::<serde_json::Value>(trimmed) {
                Ok((Some(v), "application/yaml".to_string()))
            } else {
                Err(VaultError::Validation(
                    "data 交付件必须是合法的 JSON、YAML 或 CSV 格式".into(),
                ))
            }
        }
    }
}

/// 按模板 Schema 子集校验结构化数据（当前支持校验顶层对象的 `required` 必填字段列表）。
fn validate_data_against_schema(
    parsed: &Option<serde_json::Value>,
    schema_raw: &str,
) -> Result<(), VaultError> {
    let schema: serde_json::Value = serde_json::from_str(schema_raw)
        .or_else(|_| zf_contracts::yaml::from_yaml_str(schema_raw))
        .map_err(|e| VaultError::Validation(format!("data 模板 Schema 解析失败: {e}")))?;
    if let Some(req_arr) = schema.get("required").and_then(|v| v.as_array()) {
        let Some(obj) = parsed.as_ref().and_then(|v| v.as_object()) else {
            return Err(VaultError::Validation(
                "data 模板要求顶层为对象结构以校验 required 字段".into(),
            ));
        };
        let mut missing = Vec::new();
        for item in req_arr {
            if let Some(key) = item.as_str() {
                if !obj.contains_key(key) {
                    missing.push(key.to_string());
                }
            }
        }
        if !missing.is_empty() {
            return Err(VaultError::Validation(format!(
                "data 交付件缺少 Schema 必填字段: {}",
                missing.join(", ")
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use zf_contracts::dsl::parse_workflow_yaml;
    use zf_store::{FlowRecord, NodeRecord, WorkspaceRecord};

    fn setup_flow(dir: &Path) -> (ArtifactVault, WorkflowSpec, PathBuf) {
        let store = Store::open(&dir.join("private_state.db")).unwrap();
        let ws_id = "ws-test";
        store
            .upsert_workspace(&WorkspaceRecord {
                id: ws_id.into(),
                name: "test".into(),
                root_path: dir.display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: Utc::now().to_rfc3339(),
            })
            .unwrap();

        let wf_yaml = r#"
schema: zeroflow/v1
id: vault-test
name: 金库测试
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    artifacts:
      - name: prd
        type: markdown
        template: templates/prd.md
        path: review/prd.md
  - id: impl
    order: 2
    name: 实现
    depends_on: [clarify]
    artifacts:
      - name: patch
        type: code
        path: impl/changes.patch
"#;
        let wf = parse_workflow_yaml(wf_yaml).unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-001".into(),
                workspace_id: ws_id.into(),
                workflow_id: wf.id.clone(),
                workflow_name: wf.name.clone(),
                workflow_version: wf.version.clone(),
                status: "running".into(),
                workflow_yaml: wf_yaml.into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: Some("clarify".into()),
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .upsert_node(&NodeRecord {
                flow_id: "flow-001".into(),
                node_key: "clarify".into(),
                parent_node_key: None,
                node_id: "clarify".into(),
                title: "需求澄清".into(),
                dir_rel_path: "01-clarify".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "running".into(),
                depends_on: vec![],
                outputs: vec![],
                active_output: None,
                agent_id: Some("analyst".into()),
                runtime_id: Some("claude-code".into()),
                model_id: None,
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 1,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: Some(Utc::now().to_rfc3339()),
                finished_at: None,
            })
            .unwrap();

        let tpl_root = dir.join("tpl_root");
        fs::create_dir_all(tpl_root.join("templates")).unwrap();
        fs::write(
            tpl_root.join("templates/prd.md"),
            "---\nzf_template:\n  required_frontmatter: [title]\n  required_sections:\n    - \"## 1. 背景\"\n---\n# {{title}}\n## 1. 背景\n",
        )
        .unwrap();

        let vault = ArtifactVault::new(dir, store);
        vault
            .init_workspace(&WorkspaceToml {
                schema: 1,
                workspace_id: ws_id.into(),
                name: "test".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
            })
            .unwrap();
        vault
            .init_flow_space("flow-001", wf_yaml, &["01-clarify".into(), "02-impl".into()])
            .unwrap();
        (vault, wf, tpl_root)
    }

    #[test]
    fn markdown_versioning_recall_and_tamper_detection() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, wf, tpl_root) = setup_flow(dir.path());

        let stage = dir.path().join("stage");
        fs::create_dir_all(&stage).unwrap();

        // 缺章校验应失败
        let bad_file = stage.join("bad.md");
        fs::write(&bad_file, "---\ntitle: 测试\n---\n缺少章节").unwrap();
        let clarify_spec = find_node_spec(&wf, "clarify").unwrap();
        let err = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-001".into(),
                node_key: "clarify".into(),
                spec: clarify_spec.artifacts[0].clone(),
                dir_rel_path: "01-clarify".into(),
                from_path: Some(bad_file),
                content: None,
                from_git: false,
                git_cwd: None,
                registered_by: "analyst".into(),
                template_root: tpl_root.clone(),
                metadata: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(matches!(err, VaultError::Template(_)));

        // v1 登记成功
        let v1_file = stage.join("prd_v1.md");
        fs::write(&v1_file, "---\ntitle: 登录\n---\n# 登录\n## 1. 背景\n初版内容\n").unwrap();
        let r1 = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-001".into(),
                node_key: "clarify".into(),
                spec: clarify_spec.artifacts[0].clone(),
                dir_rel_path: "01-clarify".into(),
                from_path: Some(v1_file),
                content: None,
                from_git: false,
                git_cwd: None,
                registered_by: "analyst".into(),
                template_root: tpl_root.clone(),
                metadata: BTreeMap::new(),
            })
            .unwrap();
        assert_eq!(r1.version, 1);

        // v2 登记与 Diff
        let v2_file = stage.join("prd_v2.md");
        fs::write(&v2_file, "---\ntitle: 登录\n---\n# 登录\n## 1. 背景\n修订后内容\n").unwrap();
        let r2 = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-001".into(),
                node_key: "clarify".into(),
                spec: clarify_spec.artifacts[0].clone(),
                dir_rel_path: "01-clarify".into(),
                from_path: Some(v2_file),
                content: None,
                from_git: false,
                git_cwd: None,
                registered_by: "analyst".into(),
                template_root: tpl_root,
                metadata: BTreeMap::new(),
            })
            .unwrap();
        assert_eq!(r2.version, 2);

        let diff = vault
            .diff_artifact("flow-001", "clarify.prd", Some(1), Some(2))
            .unwrap();
        assert!(diff.contains("-初版内容"));
        assert!(diff.contains("+修订后内容"));

        let recalled = vault
            .recall_artifact("flow-001", "clarify.prd", RecallLevel::Section, Some("背景"), None, None)
            .unwrap();
        assert!(recalled.content.contains("修订后内容"));

        // 验证未篡改通过
        vault.verify_artifacts("flow-001", &wf, Some("clarify")).unwrap();

        // 模拟恶意 AI 绕过只读属性直接篡改 .zeroflow 文件，verify 必须抓包拦截
        let target_file = vault.flow_dir("flow-001").join("01-clarify/review/prd.md");
        let mut perms = fs::metadata(&target_file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&target_file, perms).unwrap();
        fs::write(&target_file, "tampered!").unwrap();

        let tamper_err = vault.verify_artifacts("flow-001", &wf, Some("clarify")).unwrap_err();
        assert!(matches!(tamper_err, VaultError::TamperDetected { .. }));
    }

    #[test]
    fn git_checkpoint_code_artifact_does_not_touch_user_index() {
        let dir = tempfile::tempdir().unwrap();
        Command::new("git").arg("init").arg(dir.path()).output().unwrap();
        Command::new("git").arg("-C").arg(dir.path()).args(["config", "user.email", "t@e.com"]).output().unwrap();
        Command::new("git").arg("-C").arg(dir.path()).args(["config", "user.name", "T"]).output().unwrap();
        fs::write(dir.path().join("src.rs"), "fn main() {}\n").unwrap();
        Command::new("git").arg("-C").arg(dir.path()).args(["add", "src.rs"]).output().unwrap();
        Command::new("git").arg("-C").arg(dir.path()).args(["commit", "-m", "init"]).output().unwrap();

        let (vault, wf, tpl_root) = setup_flow(dir.path());
        // 修改已有文件 + 新增未跟踪文件
        fs::write(dir.path().join("src.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        fs::write(dir.path().join("extra.rs"), "pub fn x() -> i32 { 1 }\n").unwrap();

        let impl_spec = find_node_spec(&wf, "impl").unwrap();
        let rec = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-001".into(),
                node_key: "impl".into(),
                spec: impl_spec.artifacts[0].clone(),
                dir_rel_path: "02-impl".into(),
                from_path: None,
                content: None,
                from_git: true,
                git_cwd: None,
                registered_by: "developer".into(),
                template_root: tpl_root,
                metadata: BTreeMap::new(),
            })
            .unwrap();
        assert_eq!(rec.version, 1);
        assert!(rec.git_checkpoint_ref.is_some());
        assert!(rec.changed_files.contains(&"extra.rs".to_string()));

        // 确保用户暂存区没有任何被 staged 的改动
        let staged = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&staged.stdout).trim().is_empty());
    }

    #[test]
    fn host_truth_vault_survives_workspace_tampering_and_rebuilds_mirror() {
        let dir = tempfile::tempdir().unwrap();
        let ws_dir = dir.path().join("workspace");
        let truth_dir = dir.path().join("host_truth");
        fs::create_dir_all(&ws_dir).unwrap();
        fs::create_dir_all(&truth_dir).unwrap();

        let store = Store::open(&truth_dir.join("host.db")).unwrap();
        let wf_yaml = r#"
schema: zeroflow/v1
id: truth-test
name: 宿主真相金库测试
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
"#;
        let wf = parse_workflow_yaml(wf_yaml).unwrap();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-truth".into(),
                name: "truth".into(),
                root_path: ws_dir.display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-truth".into(),
                workspace_id: "ws-truth".into(),
                workflow_id: wf.id.clone(),
                workflow_name: wf.name.clone(),
                workflow_version: wf.version.clone(),
                status: "running".into(),
                workflow_yaml: wf_yaml.into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: Some("clarify".into()),
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .upsert_node(&NodeRecord {
                flow_id: "flow-truth".into(),
                node_key: "clarify".into(),
                parent_node_key: None,
                node_id: "clarify".into(),
                title: "需求澄清".into(),
                dir_rel_path: "01-clarify".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "running".into(),
                depends_on: vec![],
                outputs: vec![],
                active_output: None,
                agent_id: None,
                runtime_id: None,
                model_id: None,
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 1,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: Some(Utc::now().to_rfc3339()),
                finished_at: None,
            })
            .unwrap();

        let vault = ArtifactVault::with_truth_root(&ws_dir, &truth_dir, store);
        vault
            .init_flow_space("flow-truth", wf_yaml, &["01-clarify".into()])
            .unwrap();
        let clarify_spec = find_node_spec(&wf, "clarify").unwrap();

        // 通过 inline content 直接登记，无需临时文件
        let rec = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-truth".into(),
                node_key: "clarify".into(),
                spec: clarify_spec.artifacts[0].clone(),
                dir_rel_path: "01-clarify".into(),
                from_path: None,
                content: Some("# PRD v1\n权威内容\n".into()),
                from_git: false,
                git_cwd: None,
                registered_by: "worker".into(),
                template_root: dir.path().to_path_buf(),
                metadata: BTreeMap::new(),
            })
            .unwrap();
        assert_eq!(rec.version, 1);

        // .versions/ 仅存在于宿主真相库，不暴露在工作区 .zeroflow/
        assert!(vault.truth_flow_dir("flow-truth").join(".versions").is_dir());
        assert!(!vault.flow_dir("flow-truth").join(".versions").exists());

        // 模拟恶意 AI 彻底破坏工作区 .zeroflow 镜像
        let mirror_prd = vault.flow_dir("flow-truth").join("01-clarify/review/prd.md");
        let mut perms = fs::metadata(&mirror_prd).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&mirror_prd, perms).unwrap();
        fs::write(&mirror_prd, "CORRUPTED BY AGENT").unwrap();

        // verify 抓到镜像漂移，但 recall 仍从宿主真相读取未受损内容
        assert!(matches!(
            vault.verify_artifacts("flow-truth", &wf, Some("clarify")),
            Err(VaultError::TamperDetected { .. })
        ));
        let recalled = vault
            .recall_artifact("flow-truth", "clarify.prd", RecallLevel::Full, None, None, None)
            .unwrap();
        assert!(recalled.content.contains("权威内容"));

        // 从宿主真相库无损重建工作区镜像后，verify 再次通过
        let restored = vault.rebuild_workspace_mirror("flow-truth").unwrap();
        assert!(restored >= 4);
        vault
            .verify_artifacts("flow-truth", &wf, Some("clarify"))
            .unwrap();
        assert_eq!(fs::read_to_string(&mirror_prd).unwrap(), "# PRD v1\n权威内容\n");
    }

    #[test]
    fn data_artifact_validation_schema_recall_diff_and_handoff_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("data_test.db")).unwrap();
        let vault = ArtifactVault::new(tmp.path().to_path_buf(), store.clone());
        let schema_path = tmp.path().join("schema.json");
        fs::write(
            &schema_path,
            r#"{ "type": "object", "required": ["title", "items"] }"#,
        )
        .unwrap();

        let wf_yaml = r#"
schema: zeroflow/v1
id: data-demo
name: 结构化数据交付测试
version: 1.0.0
nodes:
  - id: start
    name: 开始
    kind: start
  - id: extract
    name: 提取数据
    kind: task
    artifacts:
      - name: payload
        type: data
        path: data/payload.json
        template: schema.json
      - name: table
        type: data
        path: data/table.csv
      - name: cfg
        type: data
        path: data/cfg.yaml
  - id: end
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    target: extract
  - id: e2
    source: extract
    target: end
"#;
        let wf = zf_contracts::dsl::parse_workflow_yaml(wf_yaml).unwrap();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-data".into(),
                name: "data-test".into(),
                root_path: tmp.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-data".into(),
                workspace_id: "ws-data".into(),
                workflow_id: wf.id.clone(),
                workflow_name: wf.name.clone(),
                workflow_version: wf.version.clone(),
                workflow_yaml: wf_yaml.into(),
                inputs_json: "{}".into(),
                session_title: None,
                status: "running".into(),
                active_node_key: Some("extract".into()),
                orchestrator_session_id: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .upsert_node(&zf_store::NodeRecord {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                parent_node_key: None,
                node_id: "extract".into(),
                title: "提取数据".into(),
                dir_rel_path: "01-extract".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "running".into(),
                depends_on: vec![],
                outputs: vec![],
                active_output: None,
                agent_id: None,
                runtime_id: None,
                model_id: None,
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 1,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: Some(Utc::now().to_rfc3339()),
                finished_at: None,
            })
            .unwrap();
        vault
            .init_flow_space("flow-data", wf_yaml, &["01-extract".to_string()])
            .unwrap();

        let extract_spec = zf_contracts::dsl::find_node_spec(&wf, "extract").unwrap();
        let json_spec = extract_spec.artifacts[0].clone();
        let csv_spec = extract_spec.artifacts[1].clone();
        let yaml_spec = extract_spec.artifacts[2].clone();

        // 1. 非法 JSON 拒绝
        assert!(vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: json_spec.clone(),
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some("{bad json".into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .is_err());

        // 2. 合法 JSON 但缺少 Schema required 字段拒绝
        let missing_err = vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: json_spec.clone(),
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some(r#"{"title": "只有标题"}"#.into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(missing_err.to_string().contains("items"));

        // 3. 完整 JSON v1 / v2 登记成功，支持 recall 和 diff
        vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: json_spec.clone(),
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some("{\n  \"title\": \"报告\",\n  \"items\": [1]\n}\n".into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .unwrap();
        vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: json_spec,
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some("{\n  \"title\": \"报告v2\",\n  \"items\": [1, 2]\n}\n".into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .unwrap();
        let recalled = vault
            .recall_artifact("flow-data", "extract.payload", RecallLevel::Full, None, None, None)
            .unwrap();
        assert!(recalled.content.contains("报告v2"));
        let diff = vault
            .diff_artifact("flow-data", "extract.payload", Some(1), Some(2))
            .unwrap();
        assert!(diff.contains("-  \"title\": \"报告\""));
        assert!(diff.contains("+  \"title\": \"报告v2\""));

        // 4. YAML 与 CSV 合法登记成功
        vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: csv_spec,
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some("col_a,col_b\n1,2\n".into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .unwrap();
        vault
            .register_artifact(RegisterInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                dir_rel_path: "01-extract".into(),
                spec: yaml_spec,
                template_root: tmp.path().to_path_buf(),
                git_cwd: None,
                from_path: None,
                content: Some("enabled: true\nlimit: 10\n".into()),
                from_git: false,
                registered_by: "executor".into(),
                metadata: BTreeMap::new(),
            })
            .unwrap();

        // 5. 完成件 HandoffPacket 持久化与回读一致
        let pkt = HandoffPacket {
            schema: "zeroflow-handoff/v1".into(),
            summary: "已完成结构化数据提取".into(),
            decisions: vec![zf_contracts::model::HandoffDecision {
                topic: "编码".into(),
                decision: "UTF-8".into(),
                rationale: Some("兼容跨平台".into()),
            }],
            references: vec![zf_contracts::model::HandoffReference {
                kind: zf_contracts::model::HandoffReferenceKind::Artifact,
                target: "extract.payload@v2".into(),
                note: Some("主数据".into()),
            }],
            open_items: vec!["请核验第 3 条异常值".into()],
            signal: zf_contracts::model::HandoffSignal {
                kind: HandoffSignalKind::Replan,
                reason: Some("字段口径变化".into()),
            },
        };
        let chk = vault
            .check_deliverable_completeness("flow-data", &wf, Some("extract"), false)
            .unwrap();
        vault
            .write_node_completion_deliverable(WriteCompletionDeliverableInput {
                flow_id: "flow-data".into(),
                node_key: "extract".into(),
                node_title: "提取数据".into(),
                node_kind: "task".into(),
                dir_rel_path: "01-extract".into(),
                attempt: 1,
                summary: "提取完成".into(),
                chosen_output: "next".into(),
                chosen_output_label: "继续".into(),
                is_error_exit: false,
                routed_targets: vec!["end".into()],
                check: chk,
                handoff: Some(pkt.clone()),
                verification: None,
                passive_evidence: None,
            })
            .unwrap();
        let loaded = vault
            .read_node_completion_deliverable("flow-data", "01-extract")
            .expect("应能读回完成件");
        assert_eq!(loaded.handoff, Some(pkt));
        let md = fs::read_to_string(vault.flow_dir("flow-data").join("01-extract/.zf-completion.md"))
            .unwrap();
        assert!(md.contains("## 6. 跨节点交接包（Handoff）"));
        assert!(md.contains("字段口径变化"));
    }

    #[test]
    fn json_pointer_diff_reports_added_removed_and_changed_fields() {
        let old_json = r#"{"topic":"AI","version":1,"drop":"old","nested":{"a":1}}"#;
        let new_json = r#"{"topic":"AI","version":2,"added":true,"nested":{"a":2}}"#;
        let diff = build_json_pointer_diff(old_json, new_json).expect("应生成字段级 Diff");
        assert!(diff.contains("+ /added: true"), "{diff}");
        assert!(diff.contains("- /drop: \"old\""), "{diff}");
        assert!(diff.contains("~ /version: 1 -> 2"), "{diff}");
        assert!(diff.contains("~ /nested/a: 1 -> 2"), "{diff}");
    }

    #[test]
    fn concurrent_append_trace_span_jsonl_produces_valid_lines_and_baseline() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("ws");
        let truth_dir = tmp.path().join("truth");
        let store = Store::open(&tmp.path().join("state.db")).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-conc".into(),
                name: "Conc".into(),
                root_path: ws_dir.display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 2,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                env: Default::default(),
                worktree_config: Default::default(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .insert_flow(&zf_store::FlowRecord {
                flow_id: "flow-conc".into(),
                workspace_id: "ws-conc".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1\nid: wf\nname: WF\nversion: 1.0.0\nnodes: []\n".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        let vault = std::sync::Arc::new(ArtifactVault::with_truth_root(&ws_dir, &truth_dir, store.clone()));
        vault
            .init_flow_space("flow-conc", "schema: zeroflow/v1\nid: wf\nname: WF\nversion: 1.0.0\nnodes: []\n", &[])
            .unwrap();

        let mut handles = Vec::new();
        for t in 0..4u32 {
            let v = vault.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..25u32 {
                    let span = DevTraceSpan {
                        span_id: format!("sp-{t}-{i}"),
                        flow_id: "flow-conc".into(),
                        node_key: Some("n1".into()),
                        agent_run_id: None,
                        attempt: 1,
                        span_kind: "tool_call".into(),
                        name: "Bash".into(),
                        status: "ok".into(),
                        runtime_id: None,
                        model_id: None,
                        prompt_hash: None,
                        skills: Vec::new(),
                        duration_ms: 1,
                        input_tokens: 0,
                        output_tokens: 0,
                        estimated_cost_usd: 0.0,
                        input_summary: Some(format!("thread={t} idx={i} {}", "x".repeat(120))),
                        output_summary: Some("ok".into()),
                        error_message: None,
                        evidence_json: serde_json::json!({}),
                        started_at: Utc::now().to_rfc3339(),
                        ended_at: Utc::now().to_rfc3339(),
                        template_version: None,
                        active_lesson_ids: Vec::new(),
                        prompt_blob_hash: None,
                        user_prompt_blob_hash: None,
                        error_fingerprint: None,
                    };
                    v.append_trace_span_jsonl("flow-conc", &span).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let truth_file = vault.truth_flow_dir("flow-conc").join("journal/trajectory.jsonl");
        let mirror_file = vault.flow_dir("flow-conc").join("journal/trajectory.jsonl");
        let truth_raw = fs::read_to_string(&truth_file).unwrap();
        let mirror_raw = fs::read_to_string(&mirror_file).unwrap();
        assert_eq!(truth_raw, mirror_raw);
        let lines: Vec<&str> = truth_raw.lines().collect();
        assert_eq!(lines.len(), 100);
        for line in lines {
            let parsed: serde_json::Value = serde_json::from_str(line).expect("每行都必须是完整合法 JSON");
            assert_eq!(parsed["flow_id"], "flow-conc");
        }
        let expected_hash = hash_file_streaming_blake3(&truth_file).unwrap();
        let baseline = store
            .list_file_baselines("flow-conc")
            .unwrap()
            .into_iter()
            .find(|(p, _)| p == "journal/trajectory.jsonl")
            .map(|(_, h)| h)
            .unwrap();
        assert_eq!(baseline, expected_hash);
    }
}
