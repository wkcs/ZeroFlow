//! `zeroflow-plan/v1` 动态子图计划解析、无环/安全校验与模板变量替换。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dsl::DynamicConstraints;
use crate::verifier::VerifierSpec;
use crate::yaml::from_yaml_str;

#[derive(Debug, Error)]
pub enum PlanError {
    #[error("Markdown 中未找到 ```zeroflow-plan 代码块")]
    MissingPlanBlock,
    #[error("Plan YAML 解析失败: {0}")]
    InvalidYaml(String),
    #[error("Plan schema 必须为 `zeroflow-plan/v1`，实际为 `{0}`")]
    InvalidSchema(String),
    #[error("Plan 任务列表不能为空")]
    EmptyTasks,
    #[error("动态任务数量 `{actual}` 超过节点上限 `{limit}`")]
    TooManyTasks { actual: usize, limit: u32 },
    #[error("动态任务 ID `{0}` 重复或格式非法")]
    InvalidTaskId(String),
    #[error("动态任务 `{task}` 依赖不存在的任务 `{dep}`")]
    MissingDependency { task: String, dep: String },
    #[error("动态任务依赖图存在环: {0}")]
    CycleDetected(String),
    #[error("动态任务 `{task}` 请求的 runtime `{runtime}` 不在允许白名单内")]
    DisallowedRuntime { task: String, runtime: String },
    #[error("动态任务 `{task}` 请求的 agent `{agent}` 不在允许白名单内")]
    DisallowedAgent { task: String, agent: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicPlan {
    pub schema: String,
    #[serde(default)]
    pub summary: String,
    pub tasks: Vec<DynamicTaskSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DynamicTaskSpec {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, serde_json::Value>,
    /// 可选的动态任务写入范围前缀（自动透传至 `write_scope: scoped_paths`）。
    #[serde(default)]
    pub scope: Vec<String>,
    /// 可选的 L3 任务级动态验证门禁（展开后随节点绑定并在 finish 时执行）。
    #[serde(default)]
    pub verify: Vec<VerifierSpec>,
}

pub fn extract_plan_from_markdown(markdown: &str) -> Result<DynamicPlan, PlanError> {
    let normalized = markdown.replace("\r\n", "\n");
    let marker = "```zeroflow-plan\n";
    let start = normalized
        .find(marker)
        .ok_or(PlanError::MissingPlanBlock)?
        + marker.len();
    let rest = &normalized[start..];
    let end = rest.find("\n```").ok_or(PlanError::MissingPlanBlock)?;
    let yaml_block = &rest[..end];
    let plan: DynamicPlan =
        from_yaml_str(yaml_block).map_err(|e| PlanError::InvalidYaml(e.to_string()))?;
    Ok(plan)
}

pub fn validate_plan(plan: &DynamicPlan, constraints: &DynamicConstraints) -> Result<Vec<String>, PlanError> {
    if plan.schema != "zeroflow-plan/v1" {
        return Err(PlanError::InvalidSchema(plan.schema.clone()));
    }
    if plan.tasks.is_empty() {
        return Err(PlanError::EmptyTasks);
    }
    if plan.tasks.len() > constraints.max_nodes as usize {
        return Err(PlanError::TooManyTasks {
            actual: plan.tasks.len(),
            limit: constraints.max_nodes,
        });
    }

    let mut seen = HashSet::new();
    for t in &plan.tasks {
        if !is_valid_slug(&t.id) || !seen.insert(t.id.clone()) {
            return Err(PlanError::InvalidTaskId(t.id.clone()));
        }
        if let Some(rt) = &t.runtime {
            if !constraints.allowed_runtimes.is_empty()
                && !constraints.allowed_runtimes.iter().any(|a| a == rt)
            {
                return Err(PlanError::DisallowedRuntime {
                    task: t.id.clone(),
                    runtime: rt.clone(),
                });
            }
        }
        if let Some(ag) = &t.agent {
            if !constraints.allowed_agents.is_empty()
                && !constraints.allowed_agents.iter().any(|a| a == ag)
            {
                return Err(PlanError::DisallowedAgent {
                    task: t.id.clone(),
                    agent: ag.clone(),
                });
            }
        }
    }

    // 构建邻接表并执行 Kahn 拓扑排序检测环
    let mut indegree: HashMap<String, usize> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for t in &plan.tasks {
        indegree.entry(t.id.clone()).or_insert(0);
        adj.entry(t.id.clone()).or_default();
        for dep in &t.depends_on {
            if !seen.contains(dep) {
                return Err(PlanError::MissingDependency {
                    task: t.id.clone(),
                    dep: dep.clone(),
                });
            }
            if dep == &t.id {
                return Err(PlanError::CycleDetected(t.id.clone()));
            }
            adj.entry(dep.clone()).or_default().push(t.id.clone());
            *indegree.entry(t.id.clone()).or_insert(0) += 1;
        }
    }

    let mut q: VecDeque<String> = plan
        .tasks
        .iter()
        .filter(|t| indegree.get(&t.id).copied().unwrap_or(0) == 0)
        .map(|t| t.id.clone())
        .collect();
    let mut topo_order = Vec::with_capacity(plan.tasks.len());

    while let Some(u) = q.pop_front() {
        topo_order.push(u.clone());
        if let Some(neighbors) = adj.get(&u) {
            for v in neighbors {
                let deg = indegree.get_mut(v).expect("exists");
                *deg -= 1;
                if *deg == 0 {
                    q.push_back(v.clone());
                }
            }
        }
    }

    if constraints.require_acyclic && topo_order.len() != plan.tasks.len() {
        let stuck: Vec<String> = indegree
            .into_iter()
            .filter_map(|(k, d)| if d > 0 { Some(k) } else { None })
            .collect();
        return Err(PlanError::CycleDetected(stuck.join(", ")));
    }

    Ok(topo_order)
}

/// 将 `zeroflow-plan/v1` DAG 按 Kahn 拓扑依赖层级切分为并发 Wave 列表（Wave 0, Wave 1, ...）。
/// 同一 Wave 内任务相互独立可并发执行，每层内按任务 ID 字典序稳定排序；若存在环返回 `PlanError::CycleDetected`。
pub fn compute_plan_waves(plan: &DynamicPlan) -> Result<Vec<Vec<String>>, PlanError> {
    if plan.tasks.is_empty() {
        return Ok(Vec::new());
    }
    let id_set: HashSet<&str> = plan.tasks.iter().map(|t| t.id.as_str()).collect();
    let mut indegree: HashMap<String, usize> = HashMap::new();
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for t in &plan.tasks {
        indegree.entry(t.id.clone()).or_insert(0);
        adj.entry(t.id.clone()).or_default();
    }
    for t in &plan.tasks {
        for dep in &t.depends_on {
            if !id_set.contains(dep.as_str()) {
                return Err(PlanError::MissingDependency {
                    task: t.id.clone(),
                    dep: dep.clone(),
                });
            }
            adj.entry(dep.clone()).or_default().push(t.id.clone());
            *indegree.entry(t.id.clone()).or_insert(0) += 1;
        }
    }

    let mut waves: Vec<Vec<String>> = Vec::new();
    let mut processed = 0usize;
    loop {
        let mut current: Vec<String> = indegree
            .iter()
            .filter_map(|(k, &d)| if d == 0 { Some(k.clone()) } else { None })
            .collect();
        if current.is_empty() {
            break;
        }
        current.sort();
        for u in &current {
            indegree.remove(u);
            processed += 1;
        }
        for u in &current {
            if let Some(neighbors) = adj.get(u) {
                for v in neighbors {
                    if let Some(d) = indegree.get_mut(v) {
                        *d = d.saturating_sub(1);
                    }
                }
            }
        }
        waves.push(current);
    }

    if processed != plan.tasks.len() {
        let stuck: Vec<String> = indegree.into_keys().collect();
        return Err(PlanError::CycleDetected(stuck.join(", ")));
    }
    Ok(waves)
}

/// 从节点上持久化的 `task_inputs_json`（`{"id","title","inputs"}`）恢复任务规格；非法或空值返回 `None`。
pub fn parse_persisted_task_spec(inputs_json: Option<&str>) -> Option<DynamicTaskSpec> {
    let raw = inputs_json.map(str::trim).filter(|s| !s.is_empty())?;
    let mut spec: DynamicTaskSpec = serde_json::from_str(raw).ok()?;
    spec.id = spec.id.trim().to_string();
    spec.title = spec.title.trim().to_string();
    if spec.id.is_empty() {
        return None;
    }
    Some(spec)
}

/// 若模板包含 `{{task.` 占位符则用任务规格渲染，否则原样返回。
pub fn render_prompt_brief_if_templated(template: &str, task: Option<&DynamicTaskSpec>) -> String {
    if template.contains("{{task.") {
        if let Some(t) = task {
            return render_task_template(template, t);
        }
    }
    template.to_string()
}

pub fn render_task_template(template: &str, task: &DynamicTaskSpec) -> String {
    let mut out = template
        .replace("{{task.id}}", &task.id)
        .replace("{{task.title}}", &task.title);
    for (k, v) in &task.inputs {
        let placeholder = format!("{{{{task.inputs.{k}}}}}");
        let rep = match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        out = out.replace(&placeholder, &rep);
    }
    // 清理未在 task.inputs 中提供的残留占位符，避免向模型泄露字面 `{{task.inputs.*}}`
    let mut cleaned = String::with_capacity(out.len());
    let mut rest = out.as_str();
    while let Some(open) = rest.find("{{task.inputs.") {
        cleaned.push_str(&rest[..open]);
        let after = &rest[open + "{{task.inputs.".len()..];
        if let Some(close) = after.find("}}") {
            let key = &after[..close];
            if !key.is_empty() && !key.contains('\n') && !key.contains("{{") {
                cleaned.push_str("（未指定）");
                rest = &after[close + 2..];
                continue;
            }
        }
        cleaned.push_str("{{task.inputs.");
        rest = after;
    }
    cleaned.push_str(rest);
    cleaned
}

pub fn is_valid_slug(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0] as char;
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| (*b as char).is_ascii_lowercase() || (*b as char).is_ascii_digit() || *b == b'-' || *b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_and_validate_dag_plan() {
        let md = r#"
# 任务拆分

```zeroflow-plan
schema: zeroflow-plan/v1
summary: 3 任务图
tasks:
  - id: auth-module
    title: 鉴权模块
    depends_on: []
    inputs:
      scope: "crates/auth/**"
  - id: db-schema
    title: 数据库表
    depends_on: []
  - id: billing-api
    title: 账单接口
    depends_on: [auth-module, db-schema]
```
"#;
        let plan = extract_plan_from_markdown(md).unwrap();
        let topo = validate_plan(&plan, &DynamicConstraints::default()).unwrap();
        assert_eq!(topo.len(), 3);
        assert_eq!(topo[2], "billing-api");
        let rendered = render_task_template("实现 {{task.id}}: {{task.inputs.scope}}", &plan.tasks[0]);
        assert_eq!(rendered, "实现 auth-module: crates/auth/**");
        let missing = render_task_template(
            "实现 {{task.id}}: {{task.inputs.scope}} / {{task.inputs.owner}}",
            &plan.tasks[0],
        );
        assert_eq!(missing, "实现 auth-module: crates/auth/** / （未指定）");
        assert!(!missing.contains("{{task."));
    }

    #[test]
    fn reject_cycle_in_plan() {
        let plan = DynamicPlan {
            schema: "zeroflow-plan/v1".into(),
            summary: String::new(),
            tasks: vec![
                DynamicTaskSpec {
                    id: "a".into(),
                    title: "A".into(),
                    depends_on: vec!["b".into()],
                    agent: None,
                    runtime: None,
                    model: None,
                    inputs: BTreeMap::new(),
                    ..Default::default()
                },
                DynamicTaskSpec {
                    id: "b".into(),
                    title: "B".into(),
                    depends_on: vec!["a".into()],
                    agent: None,
                    runtime: None,
                    model: None,
                    inputs: BTreeMap::new(),
                    ..Default::default()
                },
            ],
        };
        assert!(matches!(
            validate_plan(&plan, &DynamicConstraints::default()),
            Err(PlanError::CycleDetected(_))
        ));
    }

    #[test]
    fn compute_plan_waves_groups_parallel_layers_and_rejects_cycles() {
        let plan = DynamicPlan {
            schema: "zeroflow-plan/v1".into(),
            summary: String::new(),
            tasks: vec![
                DynamicTaskSpec {
                    id: "t2".into(),
                    title: "B".into(),
                    ..Default::default()
                },
                DynamicTaskSpec {
                    id: "t1".into(),
                    title: "A".into(),
                    ..Default::default()
                },
                DynamicTaskSpec {
                    id: "t3".into(),
                    title: "C".into(),
                    depends_on: vec!["t1".into()],
                    ..Default::default()
                },
                DynamicTaskSpec {
                    id: "t4".into(),
                    title: "D".into(),
                    depends_on: vec!["t2".into(), "t3".into()],
                    ..Default::default()
                },
            ],
        };
        let waves = compute_plan_waves(&plan).expect("应成功分层");
        assert_eq!(
            waves,
            vec![
                vec!["t1".to_string(), "t2".to_string()],
                vec!["t3".to_string()],
                vec!["t4".to_string()],
            ]
        );

        let cyclic = DynamicPlan {
            schema: "zeroflow-plan/v1".into(),
            summary: String::new(),
            tasks: vec![
                DynamicTaskSpec {
                    id: "x".into(),
                    title: "X".into(),
                    depends_on: vec!["y".into()],
                    ..Default::default()
                },
                DynamicTaskSpec {
                    id: "y".into(),
                    title: "Y".into(),
                    depends_on: vec!["x".into()],
                    ..Default::default()
                },
            ],
        };
        assert!(matches!(
            compute_plan_waves(&cyclic),
            Err(PlanError::CycleDetected(_))
        ));
    }
}
