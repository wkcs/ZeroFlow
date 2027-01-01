//! 审批中心（提问、权限、Plan 展开门禁、Gerrit 风格产物评审）与阻塞等待/裁决唤醒机制。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use similar::{ChangeTag, TextDiff};
use thiserror::Error;
use tokio::sync::oneshot;
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, ArtifactType, CommentSeverity,
    GraphPatchTx, InlineComment, InlineCommentThread, PlanGateTaskSummary, ThreadStatus,
};
use zf_store::{ApprovalRecord, Store, StoreError};

#[derive(Debug, Error)]
pub enum ApprovalError {
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("审批单 `{0}` 不存在或已处理")]
    NotPending(String),
    #[error("交付件 `{key}` 类型为 binary，仅允许对 markdown 与 code 类型发起 Gerrit 评审")]
    BinaryNotReviewable { key: String },
    #[error("交付件 `{0}` 尚无已登记版本，无法发起评审")]
    ArtifactNotRegistered(String),
    #[error("评审线程 `{0}` 不存在")]
    ThreadNotFound(String),
    #[error("参数无效: {0}")]
    InvalidInput(String),
}

#[derive(Debug, Clone)]
pub enum WaitOutcome {
    Resolved {
        approval_id: String,
        verdict: ApprovalVerdict,
        threads: Vec<InlineCommentThread>,
    },
}

#[derive(Debug, Clone)]
pub struct SubmitOutcome {
    pub record: ApprovalRecord,
    pub created_threads: Vec<InlineCommentThread>,
    pub feedback_markdown: Option<String>,
}

struct ApprovalWaiterEntry {
    flow_id: String,
    node_key: String,
    senders: Vec<(
        u64,
        oneshot::Sender<(ApprovalVerdict, Vec<InlineCommentThread>)>,
    )>,
}

type WaiterMap = Arc<Mutex<HashMap<String, ApprovalWaiterEntry>>>;

static NEXT_WAITER_ID: AtomicU64 = AtomicU64::new(1);

/// 等待 Future 被 `select!` 取消或提前丢弃时清理自身注册项，避免 `waiters` 内存泄漏。
struct WaiterDropGuard {
    waiters: WaiterMap,
    approval_id: String,
    waiter_id: u64,
    armed: bool,
}

impl WaiterDropGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for WaiterDropGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut map = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        let remove_entry = if let Some(entry) = map.get_mut(&self.approval_id) {
            entry
                .senders
                .retain(|(id, tx)| *id != self.waiter_id && !tx.is_closed());
            entry.senders.is_empty()
        } else {
            false
        };
        if remove_entry {
            map.remove(&self.approval_id);
        }
    }
}

#[derive(Clone)]
pub struct ApprovalHub {
    store: Store,
    waiters: WaiterMap,
}

impl ApprovalHub {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            waiters: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn create_approval(
        &self,
        flow_id: &str,
        node_key: &str,
        kind: ApprovalKind,
        payload: ApprovalPayload,
        resume_session_id: Option<&str>,
    ) -> Result<ApprovalRecord, ApprovalError> {
        let approval_id = format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let record = ApprovalRecord {
            approval_id,
            flow_id: flow_id.to_string(),
            node_key: node_key.to_string(),
            kind,
            status: ApprovalStatus::Pending,
            payload,
            verdict: None,
            resume_session_id: resume_session_id.map(ToString::to_string),
            created_at: Utc::now().to_rfc3339(),
            resolved_at: None,
        };
        self.store.upsert_approval(&record)?;
        self.store.increment_flow_counters(flow_id, 0, 1)?;
        let _ = self.store.increment_node_human_turns(flow_id, node_key, 1);
        Ok(record)
    }

    pub fn create_plan_gate(
        &self,
        flow_id: &str,
        node_key: &str,
        summary: &str,
        tasks: Vec<PlanGateTaskSummary>,
        max_concurrency: Option<u32>,
    ) -> Result<ApprovalRecord, ApprovalError> {
        self.create_approval(
            flow_id,
            node_key,
            ApprovalKind::PlanGate,
            ApprovalPayload::PlanGate {
                title: format!("请确认动态工作流展开计划 ({node_key})"),
                summary: summary.to_string(),
                tasks,
                max_concurrency,
            },
            None,
        )
    }

    pub fn create_graph_patch_approval(
        &self,
        flow_id: &str,
        node_key: &str,
        proposed_by: &str,
        reason: &str,
        patch: GraphPatchTx,
    ) -> Result<ApprovalRecord, ApprovalError> {
        let count = patch.ops.len();
        self.create_approval(
            flow_id,
            node_key,
            ApprovalKind::GraphPatch,
            ApprovalPayload::GraphPatch {
                title: format!("运行期工作流图补丁审批 ({count} 项变更)"),
                reason: reason.to_string(),
                proposed_by: proposed_by.to_string(),
                patch,
            },
            None,
        )
    }

    /// 发起 Gerrit 风格产物评审：严格校验仅限 `markdown` 与 `code`。
    pub fn create_artifact_review(
        &self,
        flow_id: &str,
        node_key: &str,
        artifact_key: &str,
        patchset_version: Option<u32>,
        title: Option<&str>,
    ) -> Result<ApprovalRecord, ApprovalError> {
        let versions: Vec<_> = self
            .store
            .list_artifact_versions(flow_id)?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .collect();
        let target_ver = match patchset_version {
            Some(v) => versions.into_iter().find(|a| a.version == v),
            None => versions.into_iter().max_by_key(|a| a.version),
        }
        .ok_or_else(|| ApprovalError::ArtifactNotRegistered(artifact_key.to_string()))?;

        if target_ver.artifact_type == ArtifactType::Binary {
            return Err(ApprovalError::BinaryNotReviewable {
                key: artifact_key.to_string(),
            });
        }

        let compare_from = if target_ver.version > 1 {
            Some(target_ver.version - 1)
        } else {
            None
        };
        self.create_approval(
            flow_id,
            node_key,
            ApprovalKind::ArtifactReview,
            ApprovalPayload::ArtifactReview {
                title: title
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("评审交付件 {artifact_key} (v{})", target_ver.version)),
                artifact_key: artifact_key.to_string(),
                artifact_type: target_ver.artifact_type,
                patchset_version: target_ver.version,
                compare_from_version: compare_from,
            },
            None,
        )
    }

    /// 阻塞等待审批单被人类裁决，直至裁决完成。
    pub async fn wait_for_resolution(&self, approval_id: &str) -> Result<WaitOutcome, ApprovalError> {
        let existing = self.store.get_approval(approval_id)?;
        if existing.status == ApprovalStatus::Resolved {
            if let Some(verdict) = existing.verdict {
                let threads = self.store.list_review_threads(&existing.flow_id, None)?;
                return Ok(WaitOutcome::Resolved {
                    approval_id: existing.approval_id,
                    verdict,
                    threads,
                });
            }
        }
        if existing.status == ApprovalStatus::Cancelled {
            return Err(ApprovalError::NotPending(approval_id.to_string()));
        }

        let waiter_id = NEXT_WAITER_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiters
            .lock()
            .unwrap()
            .entry(approval_id.to_string())
            .or_insert_with(|| ApprovalWaiterEntry {
                flow_id: existing.flow_id.clone(),
                node_key: existing.node_key.clone(),
                senders: Vec::new(),
            })
            .senders
            .push((waiter_id, tx));
        let mut waiter_guard = WaiterDropGuard {
            waiters: Arc::clone(&self.waiters),
            approval_id: approval_id.to_string(),
            waiter_id,
            armed: true,
        };

        // 二次检查消除与 submit_decision 的竞态窗口
        if let Ok(recheck) = self.store.get_approval(approval_id) {
            if recheck.status == ApprovalStatus::Resolved {
                if let Some(verdict) = recheck.verdict {
                    waiter_guard.disarm();
                    self.waiters.lock().unwrap().remove(approval_id);
                    let threads = self.store.list_review_threads(&recheck.flow_id, None)?;
                    return Ok(WaitOutcome::Resolved {
                        approval_id: recheck.approval_id,
                        verdict,
                        threads,
                    });
                }
            }
        }

        match rx.await {
            Ok((verdict, threads)) => {
                waiter_guard.disarm();
                Ok(WaitOutcome::Resolved {
                    approval_id: approval_id.to_string(),
                    verdict,
                    threads,
                })
            }
            Err(_) => {
                // 等待通道断开时二次核查 SQLite：若已被裁决直接返回 Resolved，若已取消则返回错误
                if let Ok(latest) = self.store.get_approval(approval_id) {
                    if latest.status == ApprovalStatus::Resolved {
                        if let Some(verdict) = latest.verdict {
                            let threads =
                                self.store.list_review_threads(&latest.flow_id, None)?;
                            return Ok(WaitOutcome::Resolved {
                                approval_id: latest.approval_id,
                                verdict,
                                threads,
                            });
                        }
                    }
                    if latest.status == ApprovalStatus::Cancelled {
                        return Err(ApprovalError::NotPending(approval_id.to_string()));
                    }
                }
                Err(ApprovalError::NotPending(approval_id.to_string()))
            }
        }
    }

    /// 精确判断指定审批单当前是否仍有活跃的等待接收方。
    pub fn has_active_waiter(&self, approval_id: &str) -> bool {
        self.waiters
            .lock()
            .unwrap()
            .get(approval_id)
            .is_some_and(|entry| entry.senders.iter().any(|(_, tx)| !tx.is_closed()))
    }

    /// 释放指定工作流关联的所有挂起审批等待器（工作流被用户主动停止时调用，不修改持久化审批单状态）。
    pub fn release_waiters_for_flow(&self, flow_id: &str) {
        self.waiters
            .lock()
            .unwrap()
            .retain(|_, entry| entry.flow_id != flow_id);
    }

    /// 释放指定工作流内某些节点关联的挂起审批等待器（节点/子工作流被停止时调用，不修改持久化审批单状态）。
    pub fn release_waiters_for_nodes(&self, flow_id: &str, node_keys: &std::collections::HashSet<String>) {
        if node_keys.is_empty() {
            return;
        }
        self.waiters
            .lock()
            .unwrap()
            .retain(|_, entry| !(entry.flow_id == flow_id && node_keys.contains(&entry.node_key)));
    }

    /// 工作流被主动暂停时：释放全部等待器，并将该工作流下所有待处理的实时交互审批（AI 提问与权限审批）置为 `Cancelled`，
    /// 避免会话已暂停但提问框仍残留且可继续提交唤醒已停止的 Agent。
    pub fn cancel_pending_interactive_for_flow(&self, flow_id: &str) -> usize {
        self.release_waiters_for_flow(flow_id);
        let Ok(records) = self.store.list_approvals(flow_id) else {
            return 0;
        };
        let now = Utc::now().to_rfc3339();
        let mut cancelled = 0usize;
        for mut rec in records {
            if rec.status == ApprovalStatus::Pending
                && matches!(rec.kind, ApprovalKind::Question | ApprovalKind::Permission)
            {
                rec.status = ApprovalStatus::Cancelled;
                rec.resolved_at = Some(now.clone());
                if self.store.upsert_approval(&rec).is_ok() {
                    cancelled += 1;
                }
            }
        }
        cancelled
    }

    /// 定向节点或子工作流被主动暂停时：释放对应节点等待器，并将这些节点上待处理的实时交互审批（AI 提问与权限审批）置为 `Cancelled`。
    pub fn cancel_pending_interactive_for_nodes(
        &self,
        flow_id: &str,
        node_keys: &std::collections::HashSet<String>,
    ) -> usize {
        self.release_waiters_for_nodes(flow_id, node_keys);
        if node_keys.is_empty() {
            return 0;
        }
        let Ok(records) = self.store.list_approvals(flow_id) else {
            return 0;
        };
        let now = Utc::now().to_rfc3339();
        let mut cancelled = 0usize;
        for mut rec in records {
            if rec.status == ApprovalStatus::Pending
                && node_keys.contains(&rec.node_key)
                && matches!(rec.kind, ApprovalKind::Question | ApprovalKind::Permission)
            {
                rec.status = ApprovalStatus::Cancelled;
                rec.resolved_at = Some(now.clone());
                if self.store.upsert_approval(&rec).is_ok() {
                    cancelled += 1;
                }
            }
        }
        cancelled
    }

    /// 人类提交裁决或 Gerrit Review（支持草稿批注随 `RequestChanges`/`Comment` 原子落盘，并通过 SQLite CAS 防并发覆写）。
    pub fn submit_decision(
        &self,
        approval_id: &str,
        verdict: ApprovalVerdict,
    ) -> Result<SubmitOutcome, ApprovalError> {
        let record = self.store.get_approval(approval_id)?;
        if record.status != ApprovalStatus::Pending {
            return Err(ApprovalError::NotPending(approval_id.to_string()));
        }

        // 先执行只读前置校验（如未核销 Blocker），确保校验失败不消费审批单
        let mut open_blockers_to_resolve: Vec<InlineCommentThread> = Vec::new();
        if let ApprovalPayload::ArtifactReview { artifact_key, .. } = &record.payload {
            if let ApprovalVerdict::Approve {
                resolve_open_blockers,
                ..
            } = &verdict
            {
                let open_blockers: Vec<InlineCommentThread> = self
                    .store
                    .list_review_threads(&record.flow_id, Some(artifact_key))?
                    .into_iter()
                    .filter(|t| {
                        t.status == ThreadStatus::Open && t.severity == CommentSeverity::Blocker
                    })
                    .collect();
                if !open_blockers.is_empty() {
                    if !*resolve_open_blockers {
                        return Err(ApprovalError::InvalidInput(format!(
                            "交付件 `{artifact_key}` 仍有 {} 条未解决 Blocker 批注，请先核销批注或选择「批准并核销 Blocker」",
                            open_blockers.len()
                        )));
                    }
                    open_blockers_to_resolve = open_blockers;
                }
            }
        }

        // 使用 SQLite CAS 原子从 pending 迁至 resolved，防止与 PermissionGateway 并发取消/裁决互相覆写
        let won = self.store.try_resolve_approval_cas_typed(
            approval_id,
            ApprovalStatus::Resolved,
            &verdict,
        )?;
        if !won {
            return Err(ApprovalError::NotPending(approval_id.to_string()));
        }

        let mut created_threads = Vec::new();
        let mut feedback_markdown = None;

        if let ApprovalPayload::ArtifactReview {
            artifact_key,
            patchset_version,
            ..
        } = &record.payload
        {
            for mut thr in open_blockers_to_resolve {
                thr.status = ThreadStatus::Resolved;
                thr.comments.push(InlineComment {
                    author: "system".into(),
                    created_at: Utc::now(),
                    body: "[评审通过自动核销] 评审人批准新版本时已确认并关闭本条批注。".into(),
                });
                self.store.upsert_review_thread(&thr)?;
            }

            let draft_comments = match &verdict {
                ApprovalVerdict::RequestChanges { comments, .. }
                | ApprovalVerdict::Comment { comments, .. } => comments.as_slice(),
                _ => &[],
            };
            for c in draft_comments {
                let thread = InlineCommentThread {
                    thread_id: format!("thr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    flow_id: record.flow_id.clone(),
                    artifact_key: artifact_key.clone(),
                    patchset_version: *patchset_version,
                    file_path: c.file_path.clone(),
                    side: c.side,
                    line_start: c.line_start,
                    line_end: c.line_end,
                    quoted_snippet: c.quoted_snippet.clone(),
                    severity: c.severity,
                    status: ThreadStatus::Open,
                    comments: vec![InlineComment {
                        author: "human".into(),
                        created_at: Utc::now(),
                        body: c.body.clone(),
                    }],
                };
                self.store.upsert_review_thread(&thread)?;
                created_threads.push(thread);
            }

            if let ApprovalVerdict::RequestChanges { summary, .. } = &verdict {
                let all_open: Vec<InlineCommentThread> = self
                    .store
                    .list_review_threads(&record.flow_id, Some(artifact_key))?
                    .into_iter()
                    .filter(|t| t.status == ThreadStatus::Open)
                    .collect();
                feedback_markdown = Some(render_review_feedback(
                    approval_id,
                    artifact_key,
                    *patchset_version,
                    summary,
                    &all_open,
                ));
            }
        }

        let updated_record = self.store.get_approval(approval_id)?;

        if let Some(entry) = self.waiters.lock().unwrap().remove(approval_id) {
            for (_, tx) in entry.senders {
                let _ = tx.send((verdict.clone(), created_threads.clone()));
            }
        }

        Ok(SubmitOutcome {
            record: updated_record,
            created_threads,
            feedback_markdown,
        })
    }

    pub fn resolve_thread(&self, flow_id: &str, thread_id: &str) -> Result<InlineCommentThread, ApprovalError> {
        let mut thread = self
            .store
            .list_review_threads(flow_id, None)?
            .into_iter()
            .find(|t| t.thread_id == thread_id)
            .ok_or_else(|| ApprovalError::ThreadNotFound(thread_id.to_string()))?;
        thread.status = ThreadStatus::Resolved;
        self.store.upsert_review_thread(&thread)?;
        Ok(thread)
    }

    /// 重新打开已解决的 Gerrit 评审线程。
    pub fn reopen_thread(&self, flow_id: &str, thread_id: &str) -> Result<InlineCommentThread, ApprovalError> {
        let mut thread = self
            .store
            .list_review_threads(flow_id, None)?
            .into_iter()
            .find(|t| t.thread_id == thread_id)
            .ok_or_else(|| ApprovalError::ThreadNotFound(thread_id.to_string()))?;
        thread.status = ThreadStatus::Open;
        self.store.upsert_review_thread(&thread)?;
        Ok(thread)
    }

    /// 在已有 Gerrit 评审线程内追加行内回复。
    pub fn reply_thread(
        &self,
        flow_id: &str,
        thread_id: &str,
        author: &str,
        body: &str,
    ) -> Result<InlineCommentThread, ApprovalError> {
        let trimmed_body = body.trim();
        if trimmed_body.is_empty() {
            return Err(ApprovalError::InvalidInput("回复内容不能为空".into()));
        }
        let trimmed_author = if author.trim().is_empty() {
            "human"
        } else {
            author.trim()
        };
        let mut thread = self
            .store
            .list_review_threads(flow_id, None)?
            .into_iter()
            .find(|t| t.thread_id == thread_id)
            .ok_or_else(|| ApprovalError::ThreadNotFound(thread_id.to_string()))?;
        thread.comments.push(InlineComment {
            author: trimmed_author.to_string(),
            created_at: Utc::now(),
            body: trimmed_body.to_string(),
        });
        self.store.upsert_review_thread(&thread)?;
        Ok(thread)
    }

    /// 新版本交付件提交后，使用 Line Diff 将未关闭（`Open`）的批注线程行号重定位到新版本坐标系。
    pub fn relocate_open_threads(
        &self,
        flow_id: &str,
        artifact_key: &str,
        new_version: u32,
        old_text: &str,
        new_text: &str,
    ) -> Result<usize, ApprovalError> {
        let threads = self
            .store
            .list_review_threads(flow_id, Some(artifact_key))?;
        let mut relocated = 0usize;
        for mut thr in threads {
            if thr.status != ThreadStatus::Open || thr.patchset_version >= new_version {
                continue;
            }
            let (new_start, drifted_start) =
                relocate_line_with_diff(old_text, new_text, thr.line_start.max(1));
            let (new_end_raw, drifted_end) =
                relocate_line_with_diff(old_text, new_text, thr.line_end.max(thr.line_start));
            thr.line_start = new_start;
            thr.line_end = new_end_raw.max(new_start);
            thr.patchset_version = new_version;
            if drifted_start || drifted_end {
                let new_lines: Vec<&str> = new_text.lines().collect();
                let start_idx = thr.line_start.saturating_sub(1) as usize;
                let end_idx = (thr.line_end as usize).min(new_lines.len());
                let new_excerpt = if start_idx < end_idx {
                    new_lines[start_idx..end_idx].join("\n")
                } else {
                    String::new()
                };
                let snippet = thr.quoted_snippet.trim();
                let snippet_changed = !snippet.is_empty() && !new_excerpt.contains(snippet);
                let msg = if snippet_changed {
                    format!(
                        "[自动重定位] v{new_version} 修改了原批注行，已锚定至 L{}-L{}（原引文已变化，请评审人复核是否仍对应原批注）。",
                        thr.line_start, thr.line_end
                    )
                } else {
                    format!(
                        "[自动重定位] v{new_version} 修改了原批注行周边代码，已锚定至 L{}-L{}。",
                        thr.line_start, thr.line_end
                    )
                };
                thr.comments.push(InlineComment {
                    author: "system".into(),
                    created_at: Utc::now(),
                    body: msg,
                });
            }
            self.store.upsert_review_thread(&thr)?;
            relocated += 1;
        }
        Ok(relocated)
    }
}

/// 基于行级 Diff 将旧版本 1-based 行号映射至新版本坐标系；
/// 若原行落在「删除后紧跟插入」的改写块内，则锚定到对应新插入行；若为纯删除，则吸附到前一相邻行并标记 `drifted = true`。
pub fn relocate_line_with_diff(old_text: &str, new_text: &str, old_line: u32) -> (u32, bool) {
    if old_line == 0 {
        return (1, false);
    }
    let diff = TextDiff::from_lines(old_text, new_text);
    let changes: Vec<_> = diff.iter_all_changes().map(|c| c.tag()).collect();
    let total_new = new_text.lines().count().max(1) as u32;
    let mut cur_old: u32 = 0;
    let mut cur_new: u32 = 0;
    let mut i = 0usize;

    while i < changes.len() {
        match changes[i] {
            ChangeTag::Equal => {
                cur_old += 1;
                cur_new += 1;
                if cur_old == old_line {
                    return (cur_new, false);
                }
                i += 1;
            }
            ChangeTag::Delete => {
                let del_start_old = cur_old + 1;
                let mut del_len: u32 = 0;
                while i < changes.len() && changes[i] == ChangeTag::Delete {
                    del_len += 1;
                    i += 1;
                }
                let ins_start_new = cur_new + 1;
                let mut ins_len: u32 = 0;
                while i < changes.len() && changes[i] == ChangeTag::Insert {
                    ins_len += 1;
                    i += 1;
                }
                if old_line >= del_start_old && old_line < del_start_old + del_len {
                    if ins_len > 0 {
                        let offset = old_line - del_start_old;
                        let mapped = ins_start_new + offset.min(ins_len - 1);
                        return (mapped.max(1).min(total_new), true);
                    }
                    return (cur_new.max(1).min(total_new), true);
                }
                cur_old += del_len;
                cur_new += ins_len;
            }
            ChangeTag::Insert => {
                cur_new += 1;
                i += 1;
            }
        }
    }
    (cur_new.max(1).min(total_new), old_line > cur_old)
}

pub fn render_review_feedback(
    approval_id: &str,
    artifact_key: &str,
    patchset_version: u32,
    summary: &str,
    threads: &[InlineCommentThread],
) -> String {
    let mut out = String::new();
    out.push_str("## 人工产物评审结果：Request Changes\n");
    out.push_str(&format!("- **评审单号**：`{approval_id}`\n"));
    out.push_str(&format!(
        "- **交付件**：`{artifact_key}`（评审版本：`v{patchset_version}`）\n"
    ));
    out.push_str(&format!("- **总评**：{summary}\n\n"));
    if !threads.is_empty() {
        out.push_str(&format!("### 行级批注清单（共 {} 条待解决）\n", threads.len()));
        for (idx, t) in threads.iter().enumerate() {
            let sev = match t.severity {
                CommentSeverity::Blocker => "BLOCKER",
                CommentSeverity::Suggestion => "SUGGESTION",
                CommentSeverity::Info => "INFO",
            };
            let body = t.comments.first().map_or("", |c| c.body.as_str());
            out.push_str(&format!(
                "{}. **[{sev} | `{}`] `{}:{}-{}`**\n",
                idx + 1,
                t.thread_id,
                t.file_path,
                t.line_start,
                t.line_end
            ));
            if !t.quoted_snippet.is_empty() {
                out.push_str(&format!("   - 引用：`{}`\n", t.quoted_snippet));
            }
            out.push_str(&format!("   - 批注：{body}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn line_relocation_tracks_insertions_and_deletions() {
        let v1 = "line1\nline2\nline3\nline4\n";
        let v2 = "headerA\nheaderB\nline1\nline2\nline3\nline4\n";
        assert_eq!(relocate_line_with_diff(v1, v2, 2), (4, false));

        let v3 = "headerA\nheaderB\nline1\nline4\n";
        let (mapped, drifted) = relocate_line_with_diff(v2, v3, 4);
        assert!(drifted);
        assert_eq!(mapped, 3);

        // 整行改写（删除紧跟插入）应锚定到替换后的新行，而非前序空行
        let r1 = "line1\n\n### 5.3 旧标题\n\nbody\n";
        let r2 = "intro\nline1\n\n### 5.3 新标题\n\nbody\n";
        let (rmapped, rdrifted) = relocate_line_with_diff(r1, r2, 3);
        assert!(rdrifted);
        assert_eq!(rmapped, 4);
    }

    #[test]
    fn approve_with_open_blocker_requires_explicit_resolve_flag() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-blk".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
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
                flow_id: "flow-blk".into(),
                workspace_id: "ws-blk".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_node(&zf_store::NodeRecord {
                flow_id: "flow-blk".into(),
                node_key: "draft".into(),
                parent_node_key: None,
                node_id: "draft".into(),
                title: "撰稿".into(),
                dir_rel_path: "01-draft".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "waiting_review".into(),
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
                started_at: Some(now.clone()),
                finished_at: None,
            })
            .unwrap();
        store
            .insert_artifact_version(&zf_store::ArtifactVersionRecord {
                flow_id: "flow-blk".into(),
                artifact_key: "draft.report".into(),
                version: 1,
                node_key: "draft".into(),
                name: "report".into(),
                artifact_type: zf_contracts::model::ArtifactType::Markdown,
                relative_path: "01-draft/report.md".into(),
                blake3: "abc".into(),
                size_bytes: 10,
                mime: "text/markdown".into(),
                git_checkpoint_ref: None,
                changed_files: vec![],
                registered_by: "executor".into(),
                metadata: std::collections::BTreeMap::new(),
                produced_by_span_id: None,
                derived_from: vec![],
                template_version: None,
                model_id: None,
                active_lesson_ids: vec![],
                stale: false,
                created_at: now.clone(),
            })
            .unwrap();

        let hub = ApprovalHub::new(store.clone());
        let apr = hub
            .create_artifact_review("flow-blk", "draft", "draft.report", Some(1), None)
            .unwrap();
        // create_approval 应同步递增节点级 human_turns
        assert_eq!(store.get_node("flow-blk", "draft").unwrap().human_turns, 1);

        hub.submit_decision(
            &apr.approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "修改".into(),
                comments: vec![zf_contracts::model::DraftInlineComment {
                    file_path: "01-draft/report.md".into(),
                    side: zf_contracts::model::DiffSide::New,
                    line_start: 3,
                    line_end: 3,
                    quoted_snippet: "### 5.3 旧标题".into(),
                    body: "说人话".into(),
                    severity: CommentSeverity::Blocker,
                }],
            },
        )
        .unwrap();

        // 重定位时若原引文已变化，应提示评审人复核
        let relocated = hub
            .relocate_open_threads(
                "flow-blk",
                "draft.report",
                2,
                "a\n\n### 5.3 旧标题\n",
                "intro\na\n\n### 5.3 新标题\n",
            )
            .unwrap();
        assert_eq!(relocated, 1);
        let thrs = store.list_review_threads("flow-blk", Some("draft.report")).unwrap();
        assert_eq!(thrs[0].line_start, 4);
        assert!(thrs[0].comments.last().unwrap().body.contains("原引文已变化"));

        let apr2 = hub
            .create_artifact_review("flow-blk", "draft", "draft.report", Some(1), None)
            .unwrap();
        // 未显式确认核销 Blocker 时拒绝批准
        assert!(hub
            .submit_decision(
                &apr2.approval_id,
                ApprovalVerdict::Approve {
                    summary: None,
                    resolve_open_blockers: false,
                },
            )
            .is_err());
        // 显式核销时通过并关闭线程
        hub.submit_decision(
            &apr2.approval_id,
            ApprovalVerdict::Approve {
                summary: Some("已确认".into()),
                resolve_open_blockers: true,
            },
        )
        .unwrap();
        let thrs_after = store.list_review_threads("flow-blk", Some("draft.report")).unwrap();
        assert_eq!(thrs_after[0].status, ThreadStatus::Resolved);
    }

    #[tokio::test]
    async fn has_active_waiter_is_isolated_per_approval_id() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws1".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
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
                flow_id: "flow-w1".into(),
                workspace_id: "ws1".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "0.1.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        let hub = ApprovalHub::new(store);
        let apr1 = hub
            .create_approval(
                "flow-w1",
                "_orchestrator",
                ApprovalKind::Question,
                ApprovalPayload::Question {
                    questions: vec![],
                    title: "Q1".into(),
                    prompt: "P1".into(),
                    fields: vec![],
                },
                Some("sess-1"),
            )
            .unwrap();
        let apr2 = hub
            .create_approval(
                "flow-w1",
                "task1",
                ApprovalKind::Question,
                ApprovalPayload::Question {
                    questions: vec![],
                    title: "Q2".into(),
                    prompt: "P2".into(),
                    fields: vec![],
                },
                Some("sess-2"),
            )
            .unwrap();

        assert!(!hub.has_active_waiter(&apr1.approval_id));
        assert!(!hub.has_active_waiter(&apr2.approval_id));

        let hub_bg = hub.clone();
        let apr2_id = apr2.approval_id.clone();
        let wait_task = tokio::spawn(async move { hub_bg.wait_for_resolution(&apr2_id).await });

        for _ in 0..50 {
            if hub.has_active_waiter(&apr2.approval_id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // apr2 正在等待裁决，apr1 无等待器，二者互不串扰
        assert!(hub.has_active_waiter(&apr2.approval_id));
        assert!(!hub.has_active_waiter(&apr1.approval_id));

        hub.submit_decision(
            &apr2.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "ok": true }),
                notes: Default::default(),
            },
        )
        .unwrap();
        let outcome = wait_task.await.unwrap().unwrap();
        assert!(matches!(outcome, WaitOutcome::Resolved { .. }));
        assert!(!hub.has_active_waiter(&apr2.approval_id));
    }

    #[test]
    fn thread_resolve_reply_and_reopen_roundtrip() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-thr".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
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
                flow_id: "flow-thr".into(),
                workspace_id: "ws-thr".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        store
            .upsert_review_thread(&InlineCommentThread {
                thread_id: "thr-rt-1".into(),
                flow_id: "flow-thr".into(),
                artifact_key: "clarify.prd".into(),
                patchset_version: 1,
                file_path: "review/prd.md".into(),
                side: zf_contracts::model::DiffSide::New,
                line_start: 10,
                line_end: 12,
                quoted_snippet: "核心目标".into(),
                severity: CommentSeverity::Suggestion,
                status: ThreadStatus::Open,
                comments: vec![InlineComment {
                    author: "human".into(),
                    created_at: Utc::now(),
                    body: "请补充异常路径".into(),
                }],
            })
            .unwrap();

        let hub = ApprovalHub::new(store);
        let resolved = hub.resolve_thread("flow-thr", "thr-rt-1").unwrap();
        assert_eq!(resolved.status, ThreadStatus::Resolved);

        let replied = hub
            .reply_thread("flow-thr", "thr-rt-1", "reviewer", "已确认补充")
            .unwrap();
        assert_eq!(replied.comments.len(), 2);
        assert_eq!(replied.comments[1].body, "已确认补充");

        let reopened = hub.reopen_thread("flow-thr", "thr-rt-1").unwrap();
        assert_eq!(reopened.status, ThreadStatus::Open);
        assert_eq!(reopened.comments.len(), 2);
    }

    #[test]
    fn cancel_pending_interactive_marks_questions_cancelled_and_rejects_late_answers() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-can".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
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
                flow_id: "flow-can".into(),
                workspace_id: "ws-can".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        let hub = ApprovalHub::new(store.clone());
        let q = hub
            .create_approval(
                "flow-can",
                "_orchestrator",
                ApprovalKind::Question,
                ApprovalPayload::Question {
                    questions: vec![],
                    title: "请选择方案".into(),
                    prompt: "A 还是 B".into(),
                    fields: vec![],
                },
                Some("sess-q1"),
            )
            .unwrap();
        let review = hub
            .create_approval(
                "flow-can",
                "design",
                ApprovalKind::ArtifactReview,
                ApprovalPayload::ArtifactReview {
                    title: "评审文档".into(),
                    artifact_key: "design.spec".into(),
                    artifact_type: ArtifactType::Markdown,
                    patchset_version: 1,
                    compare_from_version: None,
                },
                None,
            )
            .unwrap();

        let cancelled_cnt = hub.cancel_pending_interactive_for_flow("flow-can");
        assert_eq!(cancelled_cnt, 1);

        let q_after = store.get_approval(&q.approval_id).unwrap();
        assert_eq!(q_after.status, ApprovalStatus::Cancelled);
        assert!(q_after.resolved_at.is_some());

        // 暂停取消后严禁再提交回答
        let submit_err = hub.submit_decision(
            &q.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "q1": "A" }),
                notes: Default::default(),
            },
        );
        assert!(matches!(submit_err, Err(ApprovalError::NotPending(_))));

        // 非实时交互类审批（产物评审）不受暂停提问清理影响
        let review_after = store.get_approval(&review.approval_id).unwrap();
        assert_eq!(review_after.status, ApprovalStatus::Pending);
    }

    #[tokio::test]
    async fn wait_for_resolution_dropped_in_select_cleans_waiters() {
        use std::future::Future;
        use std::pin::pin;
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

        fn noop_waker() -> Waker {
            fn clone(_: *const ()) -> RawWaker {
                RawWaker::new(std::ptr::null(), &VTABLE)
            }
            fn noop(_: *const ()) {}
            static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
            unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
        }

        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-drop".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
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
                flow_id: "flow-drop".into(),
                workspace_id: "ws-drop".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        let hub = ApprovalHub::new(store);
        let apr = hub
            .create_approval(
                "flow-drop",
                "dev",
                ApprovalKind::Permission,
                ApprovalPayload::Permission {
                    title: "T".into(),
                    action: "Bash".into(),
                    resource: "yarn test".into(),
                    reason: "R".into(),
                    is_destructive: None,
                    allow_session_grant: None,
                    subagent_id: None,
                    subagent_title: None,
                    plan_markdown: None,
                    source: None,
                },
                None,
            )
            .unwrap();

        let waker = noop_waker();
        let mut cx = Context::from_waker(&waker);

        // 1) 单个等待者在 select! 中被提前取消，waiters 必须归零不泄漏
        {
            let mut wait_fut = pin!(hub.wait_for_resolution(&apr.approval_id));
            assert!(matches!(wait_fut.as_mut().poll(&mut cx), Poll::Pending));
            assert!(hub.has_active_waiter(&apr.approval_id));
            assert_eq!(hub.waiters.lock().unwrap().len(), 1);
            tokio::select! {
                biased;
                _ = std::future::ready(()) => {}
                res = &mut wait_fut => panic!("不应提前完成: {res:?}"),
            }
        }
        assert!(!hub.has_active_waiter(&apr.approval_id));
        assert!(hub.waiters.lock().unwrap().is_empty());

        // 2) 并发双等待者仅丢弃其一时，另一方仍保留并能被 submit_decision 正常唤醒
        let mut fut2 = pin!(hub.wait_for_resolution(&apr.approval_id));
        assert!(matches!(fut2.as_mut().poll(&mut cx), Poll::Pending));
        {
            let mut fut1 = pin!(hub.wait_for_resolution(&apr.approval_id));
            assert!(matches!(fut1.as_mut().poll(&mut cx), Poll::Pending));
            assert_eq!(hub.waiters.lock().unwrap()[&apr.approval_id].senders.len(), 2);
        }
        assert!(hub.has_active_waiter(&apr.approval_id));
        assert_eq!(hub.waiters.lock().unwrap()[&apr.approval_id].senders.len(), 1);

        hub.submit_decision(&apr.approval_id, ApprovalVerdict::AllowOnce)
            .unwrap();
        assert!(matches!(fut2.as_mut().poll(&mut cx), Poll::Ready(Ok(_))));
        assert!(hub.waiters.lock().unwrap().is_empty());
    }

    #[test]
    fn submit_decision_uses_sqlite_cas_and_rejects_concurrent_overwrite() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-cas".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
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
                flow_id: "flow-cas".into(),
                workspace_id: "ws-cas".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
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
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        let hub = ApprovalHub::new(store.clone());

        // 1. 已被 PermissionGateway CAS 取消的审批单，submit_decision 必须返回 NotPending 且不覆写数据库
        let apr1 = hub
            .create_approval(
                "flow-cas",
                "dev",
                ApprovalKind::Permission,
                ApprovalPayload::Permission {
                    title: "执行命令".into(),
                    action: "Bash".into(),
                    resource: "rm -rf build".into(),
                    reason: "需要审批".into(),
                    is_destructive: Some(true),
                    allow_session_grant: Some(false),
                    subagent_id: None,
                    subagent_title: None,
                    plan_markdown: None,
                    source: None,
                },
                None,
            )
            .unwrap();
        let cancelled = store
            .try_resolve_approval_cas_typed(
                &apr1.approval_id,
                ApprovalStatus::Cancelled,
                &ApprovalVerdict::Deny {
                    reason: "gateway_cancelled".into(),
                },
            )
            .unwrap();
        assert!(cancelled);

        let err = hub.submit_decision(&apr1.approval_id, ApprovalVerdict::AllowOnce);
        assert!(matches!(err, Err(ApprovalError::NotPending(_))));
        let persisted1 = store.get_approval(&apr1.approval_id).unwrap();
        assert_eq!(persisted1.status, ApprovalStatus::Cancelled);
        assert!(matches!(
            persisted1.verdict,
            Some(ApprovalVerdict::Deny { ref reason }) if reason == "gateway_cancelled"
        ));

        // 2. 多线程并发竞争：多个 submit_decision 与 1 个 gateway CAS 取消同时冲刺，严格仅 1 个胜出
        let apr2 = hub
            .create_approval(
                "flow-cas",
                "dev",
                ApprovalKind::Permission,
                ApprovalPayload::Permission {
                    title: "并发审批".into(),
                    action: "Bash".into(),
                    resource: "cargo check".into(),
                    reason: "并发测试".into(),
                    is_destructive: None,
                    allow_session_grant: None,
                    subagent_id: None,
                    subagent_title: None,
                    plan_markdown: None,
                    source: None,
                },
                None,
            )
            .unwrap();

        let barrier = std::sync::Barrier::new(5);
        let wins = std::sync::atomic::AtomicUsize::new(0);
        let cancel_won = std::sync::atomic::AtomicBool::new(false);

        std::thread::scope(|s| {
            for _ in 0..4 {
                let hub_ref = &hub;
                let barrier_ref = &barrier;
                let wins_ref = &wins;
                let apr_id = apr2.approval_id.as_str();
                s.spawn(move || {
                    barrier_ref.wait();
                    match hub_ref.submit_decision(apr_id, ApprovalVerdict::AllowOnce) {
                        Ok(_) => {
                            wins_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        Err(ApprovalError::NotPending(_)) => {}
                        Err(other) => panic!("并发 submit_decision 出现非预期错误: {other:?}"),
                    }
                });
            }
            let store_ref = &store;
            let barrier_ref = &barrier;
            let wins_ref = &wins;
            let cancel_won_ref = &cancel_won;
            let apr_id = apr2.approval_id.as_str();
            s.spawn(move || {
                barrier_ref.wait();
                let ok = store_ref
                    .try_resolve_approval_cas_typed(
                        apr_id,
                        ApprovalStatus::Cancelled,
                        &ApprovalVerdict::Deny {
                            reason: "race_cancel".into(),
                        },
                    )
                    .unwrap();
                if ok {
                    cancel_won_ref.store(true, std::sync::atomic::Ordering::SeqCst);
                    wins_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        });

        assert_eq!(
            wins.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "SQLite CAS 必须保证并发竞争下严格仅 1 个写者胜出"
        );
        let persisted2 = store.get_approval(&apr2.approval_id).unwrap();
        if cancel_won.load(std::sync::atomic::Ordering::SeqCst) {
            assert_eq!(persisted2.status, ApprovalStatus::Cancelled);
        } else {
            assert_eq!(persisted2.status, ApprovalStatus::Resolved);
            assert!(matches!(
                persisted2.verdict,
                Some(ApprovalVerdict::AllowOnce)
            ));
        }
    }
}
