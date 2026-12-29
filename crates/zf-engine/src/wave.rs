//! Wave 并发分层与波次屏障计算（领域无关）。
//!
//! 根据同作用域内非 `start`/`end` 业务节点与非 `error` 依赖边执行 Kahn 拓扑分层：
//! - 同一 Wave 内互不依赖的节点可受 `max_concurrency` 限制并发执行；
//! - 已 `skipped` 节点视为已满足依赖，不阻塞下游波次；
//! - 供 `supervised` 模式的波次屏障汇总本波次所有 `.zf-completion.json` 的 `HandoffPacket`。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use zf_contracts::dsl::{find_node_spec, parse_workflow_yaml};
use zf_contracts::model::HandoffPacket;

use crate::engine::{EngineError, WorkflowEngine};

/// 单个 Wave 任务项摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveTaskItem {
    pub node_key: String,
    pub title: String,
    pub status: String,
    pub depends_on: Vec<String>,
    pub handoff_summary: Option<String>,
}

/// 单个并发波次分组。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveGroup {
    pub wave_index: usize,
    pub tasks: Vec<WaveTaskItem>,
    pub all_terminal: bool,
    pub has_running: bool,
    pub ready_nodes: Vec<String>,
}

/// 指定作用域的完整 Wave 分层视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeWavePlan {
    pub scope_node_key: Option<String>,
    pub waves: Vec<WaveGroup>,
    pub active_wave_index: Option<usize>,
    pub pending_barrier_wave: Option<usize>,
    pub max_concurrency: u32,
}

/// 计算指定作用域（顶层 `None` 或子工作流/动态容器 `Some(scope)`）的并发 Wave 分组。
pub fn compute_scope_waves(
    engine: &WorkflowEngine,
    flow_id: &str,
    scope_node_key: Option<&str>,
) -> Result<ScopeWavePlan, EngineError> {
    let scope = scope_node_key
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let flow = engine.store().get_flow(flow_id)?;
    let wf = parse_workflow_yaml(&flow.workflow_yaml).ok();

    let max_concurrency = scope
        .and_then(|sc| {
            wf.as_ref()
                .and_then(|w| find_node_spec(w, sc))
                .and_then(|ns| ns.constraints.as_ref())
                .map(|c| c.max_concurrency)
        })
        .unwrap_or(3)
        .max(1);

    let all_nodes = engine.store().list_nodes(flow_id)?;
    let scoped_nodes: Vec<_> = all_nodes
        .into_iter()
        .filter(|n| {
            n.parent_node_key.as_deref() == scope && n.kind != "start" && n.kind != "end"
        })
        .collect();
    if scoped_nodes.is_empty() {
        return Ok(ScopeWavePlan {
            scope_node_key: scope.map(ToString::to_string),
            waves: Vec::new(),
            active_wave_index: None,
            pending_barrier_wave: None,
            max_concurrency,
        });
    }

    let node_map: BTreeMap<String, _> = scoped_nodes
        .iter()
        .map(|n| (n.node_key.clone(), n))
        .collect();
    let valid_keys: HashSet<&str> = scoped_nodes.iter().map(|n| n.node_key.as_str()).collect();

    let all_edges = engine.store().list_edges(flow_id)?;
    let mut deps_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    let mut indegree: HashMap<String, usize> = HashMap::new();
    for n in &scoped_nodes {
        deps_map.insert(n.node_key.clone(), Vec::new());
        adj.entry(n.node_key.clone()).or_default();
        indegree.insert(n.node_key.clone(), 0);
    }

    for e in &all_edges {
        if e.scope_node_key.as_deref() != scope || e.source_output == "error" {
            continue;
        }
        if !valid_keys.contains(e.source_key.as_str())
            || !valid_keys.contains(e.target_key.as_str())
        {
            continue;
        }
        let dlist = deps_map.entry(e.target_key.clone()).or_default();
        if !dlist.contains(&e.source_key) {
            dlist.push(e.source_key.clone());
            adj.entry(e.source_key.clone())
                .or_default()
                .push(e.target_key.clone());
            *indegree.entry(e.target_key.clone()).or_insert(0) += 1;
        }
    }

    // 补充节点自身 depends_on 中未在边表中体现的同作用域依赖
    for n in &scoped_nodes {
        for dep in &n.depends_on {
            if !valid_keys.contains(dep.as_str()) {
                continue;
            }
            let dlist = deps_map.entry(n.node_key.clone()).or_default();
            if !dlist.contains(dep) {
                dlist.push(dep.clone());
                adj.entry(dep.clone())
                    .or_default()
                    .push(n.node_key.clone());
                *indegree.entry(n.node_key.clone()).or_insert(0) += 1;
            }
        }
    }

    let mut waves: Vec<WaveGroup> = Vec::new();
    let mut remaining: HashSet<String> = scoped_nodes.iter().map(|n| n.node_key.clone()).collect();
    let mut wave_idx = 0usize;
    while !remaining.is_empty() {
        let mut layer: Vec<String> = remaining
            .iter()
            .filter(|k| indegree.get(*k).copied().unwrap_or(0) == 0)
            .cloned()
            .collect();
        if layer.is_empty() {
            // 若历史数据存在未规整环，兜底归入最后一层避免死循环
            layer = remaining.iter().cloned().collect();
        }
        layer.sort();

        let mut tasks = Vec::with_capacity(layer.len());
        let mut ready_nodes = Vec::new();
        let mut all_terminal = true;
        let mut has_running = false;

        for k in &layer {
            let n = node_map[k];
            let is_terminal = matches!(n.status.as_str(), "completed" | "skipped");
            if !is_terminal {
                all_terminal = false;
            }
            if matches!(
                n.status.as_str(),
                "running" | "expanding" | "verifying" | "reworking" | "waiting_review" | "waiting_approval"
            ) {
                has_running = true;
            }
            if n.status == "ready" {
                ready_nodes.push(k.clone());
            }
            let handoff_summary = engine
                .vault()
                .read_node_completion_deliverable(flow_id, &n.dir_rel_path)
                .and_then(|c| c.handoff)
                .map(|h| h.summary)
                .filter(|s| !s.trim().is_empty());
            let mut deps = deps_map.get(k).cloned().unwrap_or_default();
            deps.sort();
            tasks.push(WaveTaskItem {
                node_key: k.clone(),
                title: n.title.clone(),
                status: n.status.clone(),
                depends_on: deps,
                handoff_summary,
            });
        }

        for k in &layer {
            remaining.remove(k);
            if let Some(neighbors) = adj.get(k) {
                for v in neighbors {
                    if let Some(d) = indegree.get_mut(v) {
                        *d = d.saturating_sub(1);
                    }
                }
            }
        }

        waves.push(WaveGroup {
            wave_index: wave_idx,
            tasks,
            all_terminal,
            has_running,
            ready_nodes,
        });
        wave_idx += 1;
    }

    let active_wave_index = waves.iter().position(|w| !w.all_terminal);
    let pending_barrier_wave = active_wave_index.and_then(|idx| {
        if idx > 0 {
            let prev = &waves[idx - 1];
            let cur = &waves[idx];
            if prev.all_terminal
                && !cur.has_running
                && cur.tasks.iter().all(|t| matches!(t.status.as_str(), "pending" | "ready"))
            {
                return Some(idx - 1);
            }
        }
        None
    });

    Ok(ScopeWavePlan {
        scope_node_key: scope.map(ToString::to_string),
        waves,
        active_wave_index,
        pending_barrier_wave,
        max_concurrency,
    })
}

/// 收集指定 Wave 所有已完成节点的 `(node_key, HandoffPacket)` 交接包列表。
pub fn collect_wave_handoffs_for_index(
    engine: &WorkflowEngine,
    flow_id: &str,
    scope_node_key: Option<&str>,
    wave_index: usize,
) -> Vec<(String, HandoffPacket)> {
    let Ok(plan) = compute_scope_waves(engine, flow_id, scope_node_key) else {
        return Vec::new();
    };
    let Some(wave) = plan.waves.get(wave_index) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for task in &wave.tasks {
        let Ok(node) = engine.store().get_node(flow_id, &task.node_key) else {
            continue;
        };
        if let Some(comp) = engine
            .vault()
            .read_node_completion_deliverable(flow_id, &node.dir_rel_path)
        {
            if let Some(h) = comp.handoff {
                out.push((task.node_key.clone(), h));
            } else {
                out.push((task.node_key.clone(), HandoffPacket::from_summary(&comp.summary)));
            }
        } else if let Some(sum) = node.last_summary.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push((task.node_key.clone(), HandoffPacket::from_summary(sum)));
        }
    }
    out
}
