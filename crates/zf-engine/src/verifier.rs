//! 领域无关的四层晚绑定验证门禁执行器（L1 工作流 / L2 项目槽位 / L3 运行期动态）。
//!
//! 安全红线：
//! 1. Windows 子进程拉起必须统一使用 `zf_vault::proc::hidden_command`（杜绝黑色命令行弹窗）；
//! 2. 所有命令型 Verifier 先通过 `shell_mutates_zeroflow` 校验，命中直接 `Rejected`；
//! 3. 对 `shell_mode: None | Readonly` 节点，严禁 L3 动态挂载具有写副作用的命令型 Verifier。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use chrono::Utc;
use zf_contracts::agent::ShellMode;
use zf_contracts::dsl::{find_node_spec, WorkflowSpec};
use zf_contracts::hook_rules::{
    path_str_is_within_dir, path_str_targets_rel_prefix, shell_is_readonly_command,
    shell_mutates_zeroflow,
};
use zf_contracts::plan::parse_persisted_task_spec;
use zf_contracts::verifier::{
    parse_project_harness_yaml, ArtifactDigestRef, NodeVerificationDeliverable,
    ProjectHarnessConfig, VerifierKind, VerifierLayer, VerifierRunResult, VerifierRunStatus,
    VerifierSpec,
};
use zf_store::ArtifactVersionRecord;
use zf_vault::proc::hidden_command;

use crate::engine::{EngineError, WorkflowEngine};

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_OUTPUT_TAIL_BYTES: usize = 4096;

/// 读取工作空间可选的 `.zeroflow/project.yaml` 验证槽位配置。
pub fn load_project_harness_config(workspace_root: &Path) -> Result<ProjectHarnessConfig, String> {
    let path = workspace_root.join(".zeroflow").join("project.yaml");
    if !path.is_file() {
        return Ok(ProjectHarnessConfig::default());
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("读取 .zeroflow/project.yaml 失败: {e}"))?;
    parse_project_harness_yaml(&raw)
}

/// 收集指定节点的最新交付件 `(version, blake3)` 摘要表（用于防过期 `stale` 绑定）。
pub fn collect_node_artifact_digests(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
) -> BTreeMap<String, ArtifactDigestRef> {
    let mut latest: BTreeMap<String, ArtifactVersionRecord> = BTreeMap::new();
    for rec in engine
        .store()
        .list_artifact_versions(flow_id)
        .unwrap_or_default()
    {
        if rec.node_key != node_key {
            continue;
        }
        latest
            .entry(rec.artifact_key.clone())
            .and_modify(|cur| {
                if rec.version > cur.version {
                    *cur = rec.clone();
                }
            })
            .or_insert(rec);
    }
    latest
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                ArtifactDigestRef {
                    version: v.version,
                    blake3: v.blake3,
                },
            )
        })
        .collect()
}

/// 聚合节点在 L1（工作流）、L2（槽位标记）与 L3（动态任务 + 运行期挂载）的全部晚绑定验证门禁。
pub fn collect_node_verifiers(
    engine: &WorkflowEngine,
    flow_id: &str,
    wf: &WorkflowSpec,
    node_key: &str,
    dir_rel_path: &str,
) -> Vec<(VerifierLayer, VerifierSpec)> {
    let mut items = Vec::new();
    let nspec = find_node_spec(wf, node_key);
    if let Some(ns) = nspec {
        for v in &ns.verify {
            let layer = if matches!(v.kind, VerifierKind::Slot { .. }) {
                VerifierLayer::Project
            } else {
                VerifierLayer::Workflow
            };
            items.push((layer, v.clone()));
        }
    }
    if let Ok(node) = engine.store().get_node(flow_id, node_key) {
        if let Some(task) = parse_persisted_task_spec(node.task_inputs_json.as_deref()) {
            for v in task.verify {
                items.push((VerifierLayer::Runtime, v));
            }
        }
    }
    for v in engine.vault().load_runtime_verifiers(flow_id, dir_rel_path) {
        items.push((VerifierLayer::Runtime, v));
    }
    items
}

/// 执行节点全部已绑定的晚绑定验证门禁并落盘 `.zf-verify/verification.latest.json`。
/// 若节点未绑定任何 L1~L3 门禁，直接返回 `Ok(None)`（零额外开销）。
pub fn run_node_verifiers(
    engine: &WorkflowEngine,
    flow_id: &str,
    wf: &WorkflowSpec,
    node_key: &str,
) -> Result<Option<NodeVerificationDeliverable>, EngineError> {
    let node = engine.store().get_node(flow_id, node_key)?;
    let specs = collect_node_verifiers(engine, flow_id, wf, node_key, &node.dir_rel_path);
    if specs.is_empty() {
        return Ok(None);
    }

    let project_cfg = load_project_harness_config(engine.workspace_root()).unwrap_or_default();
    let exec_root = engine
        .get_node_worktree_dir(flow_id, node_key)
        .unwrap_or_else(|| engine.workspace_root().to_path_buf());
    let stage_dir = engine.get_node_stage_dir(flow_id, node_key);
    let nspec = find_node_spec(wf, node_key);
    let shell_mode = resolve_node_shell_mode(engine, node.agent_id.as_deref(), nspec);
    let fallback_write_paths = nspec
        .and_then(|ns| ns.capabilities.as_ref())
        .map(|c| c.write_paths.clone())
        .unwrap_or_default();

    let artifact_digests = collect_node_artifact_digests(engine, flow_id, node_key);
    let mut results = Vec::with_capacity(specs.len());

    for (layer, spec) in specs {
        let res = match &spec.kind {
            VerifierKind::Command {
                command,
                timeout_secs,
                cwd,
                expect_exit_code,
            } => run_command_verifier(
                &spec,
                layer,
                command,
                *timeout_secs,
                cwd.as_deref(),
                *expect_exit_code,
                &exec_root,
                shell_mode,
            ),
            VerifierKind::Slot {
                slot,
                required_if_missing,
            } => match project_cfg.checks.get(slot) {
                Some(entry) => run_command_verifier(
                    &spec,
                    VerifierLayer::Project,
                    entry.command(),
                    entry.timeout_secs(),
                    entry.cwd(),
                    entry.expect_exit_code(),
                    &exec_root,
                    shell_mode,
                ),
                None => {
                    let status = if *required_if_missing {
                        VerifierRunStatus::Failed
                    } else {
                        VerifierRunStatus::Skipped
                    };
                    let msg = if *required_if_missing {
                        format!("`.zeroflow/project.yaml` 未定义必填验证槽位 `{slot}`")
                    } else {
                        format!("`.zeroflow/project.yaml` 未配置可选槽位 `{slot}`，已自动跳过")
                    };
                    VerifierRunResult {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        layer: VerifierLayer::Project,
                        kind_label: spec.kind_label().into(),
                        required: spec.required,
                        status,
                        exit_code: None,
                        duration_ms: 0,
                        message: msg,
                        output_tail: None,
                    }
                }
            },
            VerifierKind::ArtifactSchema {
                artifact,
                required_headings,
                required_fields,
                assertions,
            } => run_artifact_schema_verifier(
                engine,
                flow_id,
                node_key,
                &spec,
                layer,
                artifact,
                required_headings,
                required_fields,
                assertions,
            ),
            VerifierKind::CitationCheck {
                artifact,
                require_at_least_one,
                ignore_prefixes,
                strict_missing_files,
            } => run_citation_check_verifier(
                engine,
                flow_id,
                node_key,
                &spec,
                layer,
                artifact,
                *require_at_least_one,
                ignore_prefixes,
                *strict_missing_files,
                &exec_root,
            ),
            VerifierKind::NonEmpty {
                artifact,
                min_bytes,
            } => run_non_empty_verifier(
                engine,
                flow_id,
                node_key,
                &spec,
                layer,
                artifact,
                *min_bytes,
            ),
            VerifierKind::PathScope { allowed_paths } => {
                let effective_paths = if allowed_paths.is_empty() {
                    &fallback_write_paths
                } else {
                    allowed_paths
                };
                run_path_scope_verifier(
                    engine,
                    flow_id,
                    node_key,
                    &spec,
                    layer,
                    effective_paths,
                    &exec_root,
                    stage_dir.as_deref(),
                )
            }
            VerifierKind::PluginChecker {
                plugin,
                artifact,
                rule,
                config,
            } => run_plugin_checker_verifier(
                engine,
                flow_id,
                wf,
                node_key,
                &spec,
                layer,
                plugin,
                artifact.as_deref(),
                rule.as_deref(),
                config,
            ),
        };
        results.push(res);
    }

    let passed = results
        .iter()
        .filter(|r| r.required)
        .all(|r| matches!(r.status, VerifierRunStatus::Passed | VerifierRunStatus::Skipped));

    let mut report = NodeVerificationDeliverable {
        schema: NodeVerificationDeliverable::SCHEMA.into(),
        flow_id: flow_id.to_string(),
        node_key: node_key.to_string(),
        attempt: node.attempts.max(1),
        verified_at: Utc::now().to_rfc3339(),
        passed,
        artifact_digests,
        results,
        relative_path: String::new(),
    };
    engine
        .vault()
        .write_node_verification_deliverable(flow_id, &node.dir_rel_path, &mut report)?;
    Ok(Some(report))
}

fn resolve_node_shell_mode(
    engine: &WorkflowEngine,
    agent_id: Option<&str>,
    nspec: Option<&zf_contracts::dsl::NodeSpec>,
) -> ShellMode {
    if let Some(m) = nspec
        .and_then(|ns| ns.capabilities.as_ref())
        .and_then(|c| c.shell_mode)
    {
        return m;
    }
    if let Some(aid) = agent_id {
        let norm = zf_contracts::agent::normalize_agent_id(aid);
        if let Ok(Some(rec)) = engine
            .store()
            .get_agent(&norm)
            .or_else(|_| engine.store().get_agent(aid))
        {
            if !rec.tools_policy.allow_shell {
                return ShellMode::ZfOnly;
            }
        }
    }
    ShellMode::Full
}

#[allow(clippy::too_many_arguments)]
fn run_command_verifier(
    spec: &VerifierSpec,
    layer: VerifierLayer,
    command: &str,
    timeout_secs: Option<u64>,
    cwd_override: Option<&str>,
    expect_exit_code: Option<i32>,
    exec_root: &Path,
    shell_mode: ShellMode,
) -> VerifierRunResult {
    let start = Instant::now();
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status: VerifierRunStatus::Rejected,
            exit_code: None,
            duration_ms: 0,
            message: "验证命令为空".into(),
            output_tail: None,
        };
    }

    // 安全红线 1：禁止篡改 .zeroflow
    if shell_mutates_zeroflow(trimmed) {
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status: VerifierRunStatus::Rejected,
            exit_code: None,
            duration_ms: 0,
            message: "安全红线拦截：验证命令试图修改 `.zeroflow` 受管目录".into(),
            output_tail: None,
        };
    }

    // 安全红线 2：对 shell_mode=None|Readonly 节点，拒绝具有写副作用的 L3 动态命令验证器
    if layer == VerifierLayer::Runtime
        && matches!(shell_mode, ShellMode::None | ShellMode::Readonly)
        && !shell_is_readonly_command(trimmed, None)
    {
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status: VerifierRunStatus::Rejected,
            exit_code: None,
            duration_ms: 0,
            message: format!(
                "安全红线拦截：当前节点 `shell_mode={}`，禁止挂载具有写副作用的 L3 动态命令 `{trimmed}`",
                shell_mode.as_str()
            ),
            output_tail: None,
        };
    }

    let workdir = match cwd_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let p = Path::new(sub);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                exec_root.join(p)
            }
        }
        None => exec_root.to_path_buf(),
    };

    // Windows 子进程红线：统一通过 zf_vault::proc::hidden_command 构造
    let mut cmd = if cfg!(windows) {
        let mut c = hidden_command("cmd");
        c.args(["/C", trimmed]);
        c
    } else {
        let mut c = hidden_command("sh");
        c.args(["-c", trimmed]);
        c
    };
    cmd.current_dir(&workdir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return VerifierRunResult {
                id: spec.id.clone(),
                name: spec.name.clone(),
                layer,
                kind_label: spec.kind_label().into(),
                required: spec.required,
                status: VerifierRunStatus::Failed,
                exit_code: None,
                duration_ms: start.elapsed().as_millis() as u64,
                message: format!("启动验证命令失败: {e}"),
                output_tail: None,
            };
        }
    };

    let timeout = Duration::from_secs(
        timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS),
    );
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break None,
        }
    };

    let mut combined = String::new();
    if let Ok(b) = out_handle.join() {
        combined.push_str(&String::from_utf8_lossy(&b));
    }
    if let Ok(b) = err_handle.join() {
        if !combined.is_empty() && !b.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&b));
    }
    let tail = take_tail_utf8(&combined, MAX_OUTPUT_TAIL_BYTES);
    let duration_ms = start.elapsed().as_millis() as u64;

    if timed_out {
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status: VerifierRunStatus::Failed,
            exit_code: None,
            duration_ms,
            message: format!("验证命令超时（>{}s）已终止", timeout.as_secs()),
            output_tail: tail,
        };
    }

    let exit_code = status.and_then(|s| s.code());
    let expected = expect_exit_code.unwrap_or(0);
    let ok = exit_code == Some(expected);
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if ok {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code,
        duration_ms,
        message: if ok {
            format!("命令退出码符合预期（{expected}）")
        } else {
            format!(
                "命令退出码 {:?} 与预期 {expected} 不符",
                exit_code
            )
        },
        output_tail: tail,
    }
}

fn resolve_artifact_key(node_key: &str, artifact: &str) -> String {
    let clean = artifact.trim();
    if clean.contains('.') {
        clean.to_string()
    } else {
        format!("{node_key}.{clean}")
    }
}

fn read_latest_artifact_text(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    artifact: &str,
) -> Result<(String, String), String> {
    let key = resolve_artifact_key(node_key, artifact);
    let out = engine
        .vault()
        .recall_artifact(
            flow_id,
            &key,
            zf_contracts::ipc::RecallLevel::Full,
            None,
            None,
            None,
        )
        .map_err(|e| format!("读取交付件 `{key}` 失败: {e}"))?;
    Ok((key, out.content))
}

#[allow(clippy::too_many_arguments)]
fn run_artifact_schema_verifier(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    spec: &VerifierSpec,
    layer: VerifierLayer,
    artifact: &str,
    required_headings: &[String],
    required_fields: &[String],
    assertions: &[String],
) -> VerifierRunResult {
    let start = Instant::now();
    let (key, content) = match read_latest_artifact_text(engine, flow_id, node_key, artifact) {
        Ok(v) => v,
        Err(msg) => {
            return VerifierRunResult {
                id: spec.id.clone(),
                name: spec.name.clone(),
                layer,
                kind_label: spec.kind_label().into(),
                required: spec.required,
                status: VerifierRunStatus::Failed,
                exit_code: None,
                duration_ms: start.elapsed().as_millis() as u64,
                message: msg,
                output_tail: None,
            };
        }
    };

    let mut missing = Vec::new();
    for h in required_headings {
        let needle = h.trim();
        if needle.is_empty() {
            continue;
        }
        let found = content.lines().any(|line| {
            let t = line.trim();
            t.starts_with('#') && t.trim_start_matches('#').trim().contains(needle)
        });
        if !found {
            missing.push(format!("标题 `{needle}`"));
        }
    }

    let parsed_data: Option<serde_json::Value> = if !required_fields.is_empty() || !assertions.is_empty() {
        let trimmed = content.trim();
        serde_json::from_str(trimmed)
            .ok()
            .or_else(|| zf_contracts::yaml::from_yaml_str::<serde_json::Value>(trimmed).ok())
    } else {
        None
    };

    if !required_fields.is_empty() {
        let trimmed = content.trim();
        if let Some(serde_json::Value::Object(ref map)) = parsed_data {
            for f in required_fields {
                let fk = f.trim();
                if !fk.is_empty() && !map.contains_key(fk) {
                    missing.push(format!("字段 `{fk}`"));
                }
            }
        } else if let Some(first_line) = trimmed.lines().next() {
            // 回退按 CSV 表头检查列名
            let headers: Vec<&str> = first_line
                .split(',')
                .map(|c| c.trim().trim_matches('"'))
                .collect();
            for f in required_fields {
                let fk = f.trim();
                if !fk.is_empty() && !headers.contains(&fk) {
                    missing.push(format!("列 `{fk}`"));
                }
            }
        } else {
            for f in required_fields {
                missing.push(format!("字段 `{f}`"));
            }
        }
    }

    if !assertions.is_empty() {
        if let Some(ref val) = parsed_data {
            for expr_str in assertions {
                let trimmed_expr = expr_str.trim();
                if trimmed_expr.is_empty() {
                    continue;
                }
                match zf_contracts::expr::eval_bool(trimmed_expr, val) {
                    Ok(true) => {}
                    Ok(false) => {
                        missing.push(format!("断言未通过 `{trimmed_expr}`"));
                    }
                    Err(e) => {
                        missing.push(format!("断言求值错误 `{trimmed_expr}`: {e}"));
                    }
                }
            }
        } else {
            missing.push("交付件无法解析为 JSON/YAML，无法执行一致性断言".into());
        }
    }

    let ok = missing.is_empty();
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if ok {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code: None,
        duration_ms: start.elapsed().as_millis() as u64,
        message: if ok {
            format!("交付件 `{key}` 结构校验通过")
        } else {
            format!("交付件 `{key}` 缺少必填结构：{}", missing.join("、"))
        },
        output_tail: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_citation_check_verifier(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    spec: &VerifierSpec,
    layer: VerifierLayer,
    artifact: &str,
    require_at_least_one: bool,
    ignore_prefixes: &[String],
    strict_missing_files: bool,
    exec_root: &Path,
) -> VerifierRunResult {
    let start = Instant::now();
    let (key, content) = match read_latest_artifact_text(engine, flow_id, node_key, artifact) {
        Ok(v) => v,
        Err(msg) => {
            return VerifierRunResult {
                id: spec.id.clone(),
                name: spec.name.clone(),
                layer,
                kind_label: spec.kind_label().into(),
                required: spec.required,
                status: VerifierRunStatus::Failed,
                exit_code: None,
                duration_ms: start.elapsed().as_millis() as u64,
                message: msg,
                output_tail: None,
            };
        }
    };

    let (checked, errors) =
        check_citations_in_text(&content, exec_root, ignore_prefixes, strict_missing_files);
    if require_at_least_one && checked == 0 {
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status: VerifierRunStatus::Failed,
            exit_code: None,
            duration_ms: start.elapsed().as_millis() as u64,
            message: format!("交付件 `{key}` 未检测到任何可校验的本地 `file:line` 引用"),
            output_tail: None,
        };
    }

    let ok = errors.is_empty();
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if ok {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code: None,
        duration_ms: start.elapsed().as_millis() as u64,
        message: if ok {
            format!("交付件 `{key}` 引用校验通过（已核对 {checked} 处本地引用）")
        } else {
            format!(
                "交付件 `{key}` 引用校验失败（{} 处异常 / 已核对 {checked} 处）：{}",
                errors.len(),
                errors.iter().take(10).cloned().collect::<Vec<_>>().join("；")
            )
        },
        output_tail: if ok {
            None
        } else {
            Some(errors.join("\n"))
        },
    }
}

/// 扫描文本中的 `path/to/file.ext:line` 或 `path/to/file.ext:Lstart-Lend` 引用并核对行号边界。
fn check_citations_in_text(
    content: &str,
    exec_root: &Path,
    ignore_prefixes: &[String],
    strict_missing_files: bool,
) -> (usize, Vec<String>) {
    const KNOWN_EXTS: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "c", "cc", "cpp",
        "h", "hpp", "md", "json", "yaml", "yml", "toml", "sh", "css", "html", "sql",
    ];
    let root_canon = fs::canonicalize(exec_root).unwrap_or_else(|_| exec_root.to_path_buf());
    let mut line_counts: std::collections::HashMap<PathBuf, usize> =
        std::collections::HashMap::new();
    let mut checked = 0usize;
    let mut errors = Vec::new();

    for raw_line in content.lines() {
        let bytes = raw_line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b':' {
                if raw_line[i..].starts_with("://") {
                    i += 3;
                    continue;
                }
                let mut left = i;
                while left > 0 {
                    let b = bytes[left - 1];
                    if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'\\' | b'.' | b'_' | b'-') {
                        left -= 1;
                    } else {
                        break;
                    }
                }
                if left >= 3 && raw_line[..left].ends_with("://") {
                    i += 1;
                    continue;
                }
                let mut path_part = raw_line[left..i].replace('\\', "/");
                // 解析冒号后 `L?start(-L?end)?`
                let after = &raw_line[i + 1..];
                let after_no_l = after.strip_prefix('L').unwrap_or(after);
                let start_digits_len = after_no_l
                    .bytes()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if start_digits_len == 0 {
                    i += 1;
                    continue;
                }
                let start_line: usize = match after_no_l[..start_digits_len].parse() {
                    Ok(v) => v,
                    Err(_) => {
                        i += 1;
                        continue;
                    }
                };
                let rest_after_start = &after_no_l[start_digits_len..];
                let mut end_line = start_line;
                let mut consumed = (after.len() - after_no_l.len()) + start_digits_len;
                if let Some(after_dash) = rest_after_start.strip_prefix('-') {
                    let dash_no_l = after_dash.strip_prefix('L').unwrap_or(after_dash);
                    let end_digits_len = dash_no_l
                        .bytes()
                        .take_while(|b| b.is_ascii_digit())
                        .count();
                    if end_digits_len > 0 {
                        if let Ok(ev) = dash_no_l[..end_digits_len].parse::<usize>() {
                            end_line = ev;
                            consumed += 1 + (after_dash.len() - dash_no_l.len()) + end_digits_len;
                        }
                    }
                }
                while let Some(stripped) = path_part.strip_prefix("./") {
                    path_part = stripped.to_string();
                }
                let ext = path_part
                    .rsplit('.')
                    .next()
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                let has_known_ext = path_part.contains('.') && KNOWN_EXTS.contains(&ext.as_str());
                if !has_known_ext || path_part.contains("..") || path_part.starts_with('/') {
                    i += 1 + consumed;
                    continue;
                }
                if ignore_prefixes
                    .iter()
                    .any(|p| !p.trim().is_empty() && path_part.starts_with(p.trim()))
                {
                    i += 1 + consumed;
                    continue;
                }

                let cand = exec_root.join(&path_part);
                if cand.is_file() {
                    if let Ok(cand_canon) = fs::canonicalize(&cand) {
                        if !cand_canon.starts_with(&root_canon) {
                            i += 1 + consumed;
                            continue;
                        }
                        let total_lines = *line_counts.entry(cand_canon.clone()).or_insert_with(|| {
                            fs::read_to_string(&cand_canon)
                                .map(|s| s.lines().count())
                                .unwrap_or(0)
                        });
                        checked += 1;
                        if start_line == 0 || end_line < start_line || end_line > total_lines {
                            errors.push(format!(
                                "{path_part}:{start_line}{} 越界（文件共 {total_lines} 行）",
                                if end_line != start_line {
                                    format!("-{end_line}")
                                } else {
                                    String::new()
                                }
                            ));
                        }
                    }
                } else if strict_missing_files {
                    errors.push(format!(
                        "{path_part}:{start_line}{} 引用文件不存在",
                        if end_line != start_line {
                            format!("-{end_line}")
                        } else {
                            String::new()
                        }
                    ));
                }
                i += 1 + consumed;
                continue;
            }
            i += 1;
        }
    }
    (checked, errors)
}

fn run_non_empty_verifier(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    spec: &VerifierSpec,
    layer: VerifierLayer,
    artifact: &str,
    min_bytes: Option<usize>,
) -> VerifierRunResult {
    let start = Instant::now();
    let (key, content) = match read_latest_artifact_text(engine, flow_id, node_key, artifact) {
        Ok(v) => v,
        Err(msg) => {
            return VerifierRunResult {
                id: spec.id.clone(),
                name: spec.name.clone(),
                layer,
                kind_label: spec.kind_label().into(),
                required: spec.required,
                status: VerifierRunStatus::Failed,
                exit_code: None,
                duration_ms: start.elapsed().as_millis() as u64,
                message: msg,
                output_tail: None,
            };
        }
    };
    let min_len = min_bytes.unwrap_or(1).max(1);
    let actual_len = content.trim().len();
    let ok = actual_len >= min_len;
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if ok {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code: None,
        duration_ms: start.elapsed().as_millis() as u64,
        message: if ok {
            format!("交付件 `{key}` 非空校验通过（{actual_len} bytes）")
        } else {
            format!("交付件 `{key}` 内容过短（{actual_len} < {min_len} bytes）")
        },
        output_tail: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_path_scope_verifier(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    spec: &VerifierSpec,
    layer: VerifierLayer,
    allowed_paths: &[String],
    exec_root: &Path,
    stage_dir: Option<&Path>,
) -> VerifierRunResult {
    let start = Instant::now();
    let spans = engine
        .store()
        .list_dev_trace_spans(flow_id, Some(node_key), Some("tool_call"), false, 0, 2000)
        .unwrap_or_default();
    let mut violations = Vec::new();
    for sp in spans {
        let is_mut = sp
            .evidence_json
            .get("is_mutation")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !is_mut {
            continue;
        }
        let target = sp
            .evidence_json
            .get("command_or_path")
            .and_then(|v| v.as_str())
            .or(sp.input_summary.as_deref())
            .unwrap_or("")
            .trim();
        if target.is_empty() {
            continue;
        }
        if let Some(stage) = stage_dir {
            if path_str_is_within_dir(target, Some(exec_root), stage) {
                continue;
            }
        }
        let allowed = allowed_paths
            .iter()
            .filter(|p| !p.trim().is_empty())
            .any(|prefix| path_str_targets_rel_prefix(target, Some(exec_root), prefix.trim()));
        if !allowed {
            violations.push(target.to_string());
        }
    }
    violations.sort();
    violations.dedup();
    let ok = violations.is_empty();
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if ok {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code: None,
        duration_ms: start.elapsed().as_millis() as u64,
        message: if ok {
            "写入路径范围核查通过".into()
        } else {
            format!(
                "检测到越界写入路径：{}（允许范围：{:?}）",
                violations.join("、"),
                allowed_paths
            )
        },
        output_tail: None,
    }
}

/// 调用宿主注入的 ZPF Checker 插件执行交付件合规校验。
#[allow(clippy::too_many_arguments)]
fn run_plugin_checker_verifier(
    engine: &WorkflowEngine,
    flow_id: &str,
    wf: &WorkflowSpec,
    node_key: &str,
    spec: &VerifierSpec,
    layer: VerifierLayer,
    plugin: &str,
    artifact: Option<&str>,
    rule: Option<&str>,
    config: &serde_json::Value,
) -> VerifierRunResult {
    use zf_contracts::model::ArtifactType;
    use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};

    let start = Instant::now();
    let Some(checker_cb) = engine.plugin_checker() else {
        let status = if spec.required {
            VerifierRunStatus::Failed
        } else {
            VerifierRunStatus::Skipped
        };
        let msg = if spec.required {
            format!("未挂载 ZPF 插件宿主，无法执行必填 PluginChecker `{plugin}`")
        } else {
            format!("未挂载 ZPF 插件宿主，已跳过可选 PluginChecker `{plugin}`")
        };
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status,
            exit_code: None,
            duration_ms: start.elapsed().as_millis() as u64,
            message: msg,
            output_tail: None,
        };
    };

    // 解析目标交付件集合：显式指定则仅核验该交付件，缺省遍历本节点全部最新交付件
    let targets: Vec<ArtifactVersionRecord> = match artifact.map(str::trim).filter(|s| !s.is_empty())
    {
        Some(a) => {
            let key = resolve_artifact_key(node_key, a);
            match engine.store().latest_artifact_version(flow_id, &key) {
                Ok(Some(rec)) => vec![rec],
                Ok(None) => {
                    return VerifierRunResult {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        layer,
                        kind_label: spec.kind_label().into(),
                        required: spec.required,
                        status: VerifierRunStatus::Failed,
                        exit_code: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                        message: format!("PluginChecker 目标交付件 `{key}` 尚无已登记版本"),
                        output_tail: None,
                    };
                }
                Err(e) => {
                    return VerifierRunResult {
                        id: spec.id.clone(),
                        name: spec.name.clone(),
                        layer,
                        kind_label: spec.kind_label().into(),
                        required: spec.required,
                        status: VerifierRunStatus::Failed,
                        exit_code: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                        message: format!("查询交付件 `{key}` 失败: {e}"),
                        output_tail: None,
                    };
                }
            }
        }
        None => {
            let mut latest: BTreeMap<String, ArtifactVersionRecord> = BTreeMap::new();
            for rec in engine
                .store()
                .list_artifact_versions(flow_id)
                .unwrap_or_default()
            {
                if rec.node_key != node_key {
                    continue;
                }
                latest
                    .entry(rec.artifact_key.clone())
                    .and_modify(|cur| {
                        if rec.version > cur.version {
                            *cur = rec.clone();
                        }
                    })
                    .or_insert(rec);
            }
            latest.into_values().collect()
        }
    };

    if targets.is_empty() {
        let status = if spec.required {
            VerifierRunStatus::Failed
        } else {
            VerifierRunStatus::Skipped
        };
        return VerifierRunResult {
            id: spec.id.clone(),
            name: spec.name.clone(),
            layer,
            kind_label: spec.kind_label().into(),
            required: spec.required,
            status,
            exit_code: None,
            duration_ms: start.elapsed().as_millis() as u64,
            message: format!("节点 `{node_key}` 暂无可供 PluginChecker `{plugin}` 核验的交付件"),
            output_tail: None,
        };
    }

    // 合并 rule 与自定义 config 为 CheckRequest.config_json
    let config_json = match config {
        serde_json::Value::Object(map) => {
            let mut merged = map.clone();
            if let Some(r) = rule.map(str::trim).filter(|s| !s.is_empty()) {
                merged.insert("rule".into(), serde_json::Value::String(r.to_string()));
            }
            serde_json::to_string(&serde_json::Value::Object(merged))
                .unwrap_or_else(|_| "{}".into())
        }
        serde_json::Value::Null => {
            if let Some(r) = rule.map(str::trim).filter(|s| !s.is_empty()) {
                serde_json::json!({ "rule": r }).to_string()
            } else {
                "{}".into()
            }
        }
        other => {
            if let Some(r) = rule.map(str::trim).filter(|s| !s.is_empty()) {
                serde_json::json!({ "rule": r, "config": other }).to_string()
            } else {
                serde_json::json!({ "config": other }).to_string()
            }
        }
    };

    let flow_dir = engine.vault().truth_flow_dir(flow_id);
    let nspec = find_node_spec(wf, node_key);
    let mut error_lines = Vec::new();
    let mut all_passed = true;

    for ver in &targets {
        let (kind, payload_name) = match ver.artifact_type {
            ArtifactType::Markdown => (ArtifactKind::Markdown, "payload.md"),
            ArtifactType::Code => (ArtifactKind::Code, "payload.patch"),
            // WIT ArtifactKind 目前涵盖 Markdown/Code/Binary，Data 文本以 UTF-8 内容按 Markdown 路径透传校验
            ArtifactType::Data => (ArtifactKind::Markdown, "payload.data"),
            ArtifactType::Binary => (ArtifactKind::Binary, "payload.bin"),
        };
        let versioned_file = flow_dir
            .join(".versions")
            .join(&ver.artifact_key)
            .join(format!("v{}", ver.version))
            .join(payload_name);
        let tpl_path = nspec
            .and_then(|ns| ns.artifacts.iter().find(|a| a.name == ver.name))
            .and_then(|a| a.template.as_deref())
            .map(|t| {
                engine
                    .resolve_template_path_for_flow(flow_id, t)
                    .display()
                    .to_string()
            });

        let req = CheckRequest {
            flow_id: flow_id.to_string(),
            node_id: node_key.to_string(),
            artifact_name: ver.name.clone(),
            kind,
            file_path: versioned_file.display().to_string(),
            template_path: tpl_path,
            config_json: config_json.clone(),
        };
        match checker_cb(plugin, req) {
            Ok(res) => {
                if !res.passed {
                    all_passed = false;
                }
                for f in res.findings {
                    if f.severity == Severity::Error {
                        let loc = match f.line {
                            Some(ln) => format!("{}:L{ln}", ver.artifact_key),
                            None => ver.artifact_key.clone(),
                        };
                        error_lines.push(format!("[{loc}] {}", f.message));
                    }
                }
                if !res.passed && error_lines.is_empty() {
                    error_lines.push(format!("[{}] Checker 插件判定未通过", ver.artifact_key));
                }
            }
            Err(err) => {
                all_passed = false;
                error_lines.push(format!("[{}] {err}", ver.artifact_key));
            }
        }
    }

    let duration_ms = start.elapsed().as_millis() as u64;
    let tail = if error_lines.is_empty() {
        None
    } else {
        take_tail_utf8(&error_lines.join("\n"), MAX_OUTPUT_TAIL_BYTES)
    };
    VerifierRunResult {
        id: spec.id.clone(),
        name: spec.name.clone(),
        layer,
        kind_label: spec.kind_label().into(),
        required: spec.required,
        status: if all_passed {
            VerifierRunStatus::Passed
        } else {
            VerifierRunStatus::Failed
        },
        exit_code: None,
        duration_ms,
        message: if all_passed {
            format!(
                "PluginChecker `{plugin}` 校验通过（{} 项交付件）",
                targets.len()
            )
        } else {
            format!(
                "PluginChecker `{plugin}` 检出 {} 项错误：{}",
                error_lines.len(),
                error_lines.join("; ")
            )
        },
        output_tail: tail,
    }
}

fn take_tail_utf8(raw: &str, max_bytes: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= max_bytes {
        return Some(trimmed.to_string());
    }
    let mut start = trimmed.len().saturating_sub(max_bytes);
    while start < trimmed.len() && !trimmed.is_char_boundary(start) {
        start += 1;
    }
    Some(format!("…{}", &trimmed[start..]))
}

/// 格式化 Verifier 失败原因，返回给 Agent 的 `CheckFailed` 提示。
pub fn format_verifier_failure_message(
    node_key: &str,
    report: &NodeVerificationDeliverable,
) -> String {
    let mut lines = vec![format!("节点 `{node_key}` 晚绑定验证门禁未通过：")];
    for r in &report.results {
        if r.required
            && !matches!(
                r.status,
                VerifierRunStatus::Passed | VerifierRunStatus::Skipped
            )
        {
            lines.push(format!("- `{}` ({:?}): {}", r.id, r.status, r.message));
            if let Some(ref tail) = r.output_tail {
                let clipped: String = tail.chars().take(1200).collect();
                lines.push(format!("  输出尾部:\n{clipped}"));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::RegisterArtifactParams;
    use zf_store::{AgentSessionRecord, Store};

    fn set_node_status(engine: &WorkflowEngine, flow_id: &str, node_key: &str, status: &str) {
        let mut node = engine.store().get_node(flow_id, node_key).unwrap();
        node.status = status.to_string();
        engine.store().upsert_node(&node).unwrap();
    }

    fn setup_engine_with_workflow(wf_yaml: &str) -> (tempfile::TempDir, WorkflowEngine, String) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let tpl = tmp.path().join("tpl");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&tpl).unwrap();
        let store = Store::open_in_memory().unwrap();
        let engine = WorkflowEngine::new("ws-v7p2", "TestWS", &ws, &tpl, store).unwrap();
        let flow = engine
            .create_flow("flow-v7p2", wf_yaml, serde_json::json!({}))
            .unwrap();
        let _ = engine.init_flow_by_orchestrator(
            &flow.flow_id,
            None,
            "测试任务",
            None,
            Some("init"),
        );
        (tmp, engine, flow.flow_id)
    }

    #[test]
    fn verifiers_l1_l2_l3_stale_and_security_rejection() {
        let wf_yaml = r#"
schema: zeroflow/v1
id: test-verify-flow
name: 验证门禁测试流
version: 1.0.0
nodes:
  - id: start
    kind: start
    name: 开始
  - id: analyze
    kind: task
    name: 分析
    capabilities:
      shell_mode: readonly
      write_scope: stage_only
    artifacts:
      - name: report
        type: markdown
        path: report.md
        required: true
    verify:
      - id: schema_check
        kind: artifact_schema
        artifact: report
        required_headings: ["结论"]
      - id: nonempty_check
        kind: non_empty
        artifact: report
        min_bytes: 10
      - id: project_slot_missing
        kind: slot
        slot: optional_check
        required_if_missing: false
      - id: project_slot_present
        kind: slot
        slot: echo_check
        required_if_missing: true
  - id: end
    kind: end
    name: 结束
edges:
  - id: e1
    source: start
    source_output: next
    target: analyze
  - id: e2
    source: analyze
    source_output: next
    target: end
"#;
        let (_tmp, engine, flow_id) = setup_engine_with_workflow(wf_yaml);

        // 配置 L2 .zeroflow/project.yaml（仅提供 echo_check，optional_check 缺失应 skip）
        let zf_dir = engine.workspace_root().join(".zeroflow");
        std::fs::create_dir_all(&zf_dir).unwrap();
        std::fs::write(
            zf_dir.join("project.yaml"),
            "checks:\n  echo_check: \"echo verified\"\n",
        )
        .unwrap();

        // 启动 analyze 节点
        set_node_status(&engine, &flow_id, "analyze", "running");

        // 1. 登记缺少「## 结论」标题的 v1 -> finish 必须返回 CheckFailed
        let draft_v1 = engine.workspace_root().join("draft_v1.md");
        std::fs::write(&draft_v1, "# 概览\n内容不足以通过标题校验。\n").unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id: &flow_id,
                node_key: "analyze",
                artifact_name: "report",
                from_path: Some(draft_v1),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();
        let err = engine
            .report_node_completion(&flow_id, "analyze", "next", "try1", vec![], serde_json::json!({}))
            .unwrap_err();
        assert!(matches!(err, EngineError::CheckFailed { .. }), "应打回: {err:?}");

        // 2. 挂载一个带写副作用的 L3 动态命令 -> 因 analyze 为 readonly 必须被 Rejected
        engine
            .attach_runtime_verifiers(
                &flow_id,
                "analyze",
                &[VerifierSpec {
                    id: "bad_write_cmd".into(),
                    name: None,
                    kind: VerifierKind::Command {
                        command: "echo hacked > pwned.txt".into(),
                        timeout_secs: Some(5),
                        cwd: None,
                        expect_exit_code: Some(0),
                    },
                    required: true,
                }],
                false,
            )
            .unwrap();
        let rep_rej = engine
            .run_node_verifiers_preview(&flow_id, "analyze")
            .unwrap()
            .expect("应产出验证报告");
        assert!(!rep_rej.passed);
        assert_eq!(
            rep_rej.results.iter().find(|r| r.id == "bad_write_cmd").unwrap().status,
            VerifierRunStatus::Rejected
        );

        // 3. 替换为合法只读 L3 命令，并补齐「## 结论」登记 v2 -> 验证通过
        engine
            .attach_runtime_verifiers(
                &flow_id,
                "analyze",
                &[VerifierSpec {
                    id: "ro_check".into(),
                    name: None,
                    kind: VerifierKind::Command {
                        command: "echo readonly-ok".into(),
                        timeout_secs: Some(5),
                        cwd: None,
                        expect_exit_code: Some(0),
                    },
                    required: true,
                }],
                true,
            )
            .unwrap();
        let draft_v2 = engine.workspace_root().join("draft_v2.md");
        std::fs::write(&draft_v2, "# 报告\n## 结论\n验证门禁全链条通过。\n").unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id: &flow_id,
                node_key: "analyze",
                artifact_name: "report",
                from_path: Some(draft_v2),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();

        let preview = engine
            .run_node_verifiers_preview(&flow_id, "analyze")
            .unwrap()
            .unwrap();
        assert!(preview.passed, "报告应通过: {preview:?}");
        assert_eq!(
            preview
                .results
                .iter()
                .find(|r| r.id == "project_slot_missing")
                .unwrap()
                .status,
            VerifierRunStatus::Skipped
        );
        assert!(engine
            .check_node_verification_staleness(&flow_id, "analyze")
            .is_empty());

        // 4. 改版登记 v3 后，旧验证报告必须立刻被判定为 stale
        let draft_v3 = engine.workspace_root().join("draft_v3.md");
        std::fs::write(&draft_v3, "# 报告\n## 结论\n新版结论 v3。\n").unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id: &flow_id,
                node_key: "analyze",
                artifact_name: "report",
                from_path: Some(draft_v3),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();
        let stale = engine.check_node_verification_staleness(&flow_id, "analyze");
        assert!(stale.contains(&"analyze.report".to_string()), "stale={stale:?}");

        // 5. 执行 finish 后应重跑验证并绑定 v3 blake3
        let out = engine
            .report_node_completion(&flow_id, "analyze", "next", "done", vec![], serde_json::json!({}))
            .unwrap();
        let comp = out.completion.expect("应产出完成件");
        let ver = comp.verification.expect("完成件应包含验证报告");
        assert!(ver.passed);
        assert_eq!(ver.artifact_digests.get("analyze.report").unwrap().version, 3);
        assert!(engine
            .check_node_verification_staleness(&flow_id, "analyze")
            .is_empty());
    }

    #[test]
    fn passive_evidence_and_context_reset() {
        let wf_yaml = r#"
schema: zeroflow/v1
id: test-passive-flow
name: 被动证据与重置测试流
version: 1.0.0
nodes:
  - id: start
    kind: start
    name: 开始
  - id: work
    kind: task
    name: 执行
  - id: end
    kind: end
    name: 结束
edges:
  - id: e1
    source: start
    source_output: next
    target: work
  - id: e2
    source: work
    source_output: next
    target: end
"#;
        let (_tmp, engine, flow_id) = setup_engine_with_workflow(wf_yaml);
        set_node_status(&engine, &flow_id, "work", "running");

        // 1. 发生文件修改但未跑任何非 zf 校验命令
        engine
            .record_hook_tool_event_detailed(
                &flow_id,
                Some("work"),
                "Edit",
                false,
                "edited",
                Some("src/lib.rs"),
                true,
                false,
                false,
            )
            .unwrap();
        let pe_unverified = engine.collect_passive_evidence(&flow_id, "work", false);
        assert_eq!(pe_unverified.mutation_tool_calls, 1);
        assert!(!pe_unverified.post_mutation_checks_run);
        assert!(pe_unverified.unverified_mutation_warning);

        // 2. 在修改之后运行了一条校验命令
        engine
            .record_hook_tool_event_detailed(
                &flow_id,
                Some("work"),
                "Bash",
                false,
                "ok",
                Some("cargo test --offline"),
                false,
                true,
                false,
            )
            .unwrap();
        let pe_verified = engine.collect_passive_evidence(&flow_id, "work", false);
        assert!(pe_verified.post_mutation_checks_run);
        assert!(!pe_verified.unverified_mutation_warning);
        assert_eq!(pe_verified.post_mutation_commands.len(), 1);

        // 3. 验证 reset_node_context_with_checkpoint 清空会话句柄并写入事件与检查点
        let mut node = engine.store().get_node(&flow_id, "work").unwrap();
        node.resume_session_id = Some("old-resume-id".into());
        engine.store().upsert_node(&node).unwrap();
        engine
            .store()
            .upsert_agent_session(&AgentSessionRecord {
                run_id: "run-w1".into(),
                flow_id: flow_id.clone(),
                node_key: "work".into(),
                role: "executor".into(),
                title: "work".into(),
                agent_id: None,
                runtime_id: "stub".into(),
                model_id: None,
                dispatched_by_run_id: None,
                dispatched_by_node_key: Some("_orchestrator".into()),
                dispatched_by_session_id: None,
                vendor_session_id: Some("vendor-abc".into()),
                status: "running".into(),
                brief: String::new(),
                last_summary: None,
                parent_notified: false,
                attempt: 1,
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
                finished_at: None,
            })
            .unwrap();

        let reset = engine
            .reset_node_context_with_checkpoint(
                &flow_id,
                Some("work"),
                "wip_reset",
                Some("准备切换干净窗口"),
                Some("继续执行步骤 2"),
            )
            .unwrap();
        assert!(reset.node_resume_cleared);
        assert_eq!(reset.cleared_sessions, vec!["run-w1".to_string()]);
        assert!(engine
            .store()
            .get_node(&flow_id, "work")
            .unwrap()
            .resume_session_id
            .is_none());
        assert!(engine
            .store()
            .get_agent_session("run-w1")
            .unwrap()
            .vendor_session_id
            .is_none());
        let events = engine.store().list_events(&flow_id).unwrap();
        assert!(events.iter().any(|e| e.event_type == "context_reset"));
    }

    #[test]
    fn plugin_checker_verifier_handles_missing_host_and_mock_callback() {
        let wf_yaml = r#"
schema: zeroflow/v1
id: wf-plugin-checker-mock
name: PluginChecker Mock 测试
version: 1.0.0
nodes:
  - id: n1
    name: 编写产出
    artifacts:
      - name: spec
        type: markdown
        path: spec.md
    verify:
      - id: chk-req
        kind: plugin_checker
        plugin: zf.checker.builtin
        artifact: spec
        rule: no_secret
        config:
          strict: true
        required: true
      - id: chk-opt
        kind: plugin_checker
        plugin: zf.checker.optional
        required: false
"#;
        let (_tmp, engine, flow_id) = setup_engine_with_workflow(wf_yaml);
        set_node_status(&engine, &flow_id, "n1", "running");
        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id: &flow_id,
                    node_key: "n1",
                    artifact_name: "spec",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some("# 规格文档\n正常内容。\n".into()),
            )
            .unwrap();
        let wf = zf_contracts::dsl::parse_workflow_yaml(wf_yaml).unwrap();

        // 1. 未挂载宿主回调时：必填 Failed、可选 Skipped
        let rep_no_host = run_node_verifiers(&engine, &flow_id, &wf, "n1")
            .unwrap()
            .unwrap();
        assert!(!rep_no_host.passed);
        assert_eq!(rep_no_host.results[0].status, VerifierRunStatus::Failed);
        assert_eq!(rep_no_host.results[1].status, VerifierRunStatus::Skipped);

        // 2. 挂载 Mock 回调并校验 rule/config 透传
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let captured_clone = std::sync::Arc::clone(&captured);
        engine.set_plugin_checker(std::sync::Arc::new(move |plugin, req| {
            captured_clone
                .lock()
                .unwrap()
                .push((plugin.to_string(), req.config_json.clone()));
            let cfg: serde_json::Value = serde_json::from_str(&req.config_json).unwrap();
            if plugin == "zf.checker.optional" {
                return Ok(zf_contracts::zeroflow_checker::checker::CheckResult {
                    passed: true,
                    findings: Vec::new(),
                });
            }
            assert_eq!(cfg["rule"].as_str(), Some("no_secret"));
            assert_eq!(cfg["strict"].as_bool(), Some(true));
            let text = std::fs::read_to_string(&req.file_path).unwrap_or_default();
            if text.contains("FORBIDDEN_TOKEN") {
                Ok(zf_contracts::zeroflow_checker::checker::CheckResult {
                    passed: false,
                    findings: vec![zf_contracts::zeroflow_checker::checker::CheckFinding {
                        severity: zf_contracts::zeroflow_checker::checker::Severity::Error,
                        path: req.file_path,
                        line: Some(2),
                        message: "检测到禁止标记".into(),
                    }],
                })
            } else {
                Ok(zf_contracts::zeroflow_checker::checker::CheckResult {
                    passed: true,
                    findings: Vec::new(),
                })
            }
        }));

        let rep_ok = run_node_verifiers(&engine, &flow_id, &wf, "n1")
            .unwrap()
            .unwrap();
        assert!(rep_ok.passed);
        assert_eq!(rep_ok.results[0].status, VerifierRunStatus::Passed);
        assert_eq!(rep_ok.results[1].status, VerifierRunStatus::Passed);
        assert_eq!(captured.lock().unwrap().len(), 2);

        // 3. 写入违规标记后应被精准拦截
        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id: &flow_id,
                    node_key: "n1",
                    artifact_name: "spec",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some("# 规格文档\nFORBIDDEN_TOKEN\n".into()),
            )
            .unwrap();
        let rep_fail = run_node_verifiers(&engine, &flow_id, &wf, "n1")
            .unwrap()
            .unwrap();
        assert!(!rep_fail.passed);
        assert_eq!(rep_fail.results[0].status, VerifierRunStatus::Failed);
        assert!(rep_fail.results[0].message.contains("检测到禁止标记"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plugin_checker_verifier_integrates_with_real_builtin_checker_host() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("zpf-rt");
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();
        let host = std::sync::Arc::new(
            zf_host::ZeroFlowZpfHost::boot_with_options(
                &runtime_dir,
                &ws_dir,
                zf_host::HostBootOptions {
                    market_dir: Some(tmp.path().join("market")),
                    plugins_dir: Some(tmp.path().join("plugins")),
                    bundled_plugins_dir: None,
                    autoload_dynamic_plugins: false,
                },
                &[],
            )
            .await
            .unwrap(),
        );

        let wf_yaml = r#"
schema: zeroflow/v1
id: wf-plugin-checker-real
name: 真实 Checker 宿主测试
version: 1.0.0
nodes:
  - id: n1
    name: 编写规格
    artifacts:
      - name: spec
        type: markdown
        path: spec.md
    verify:
      - id: secret-scan
        kind: plugin_checker
        plugin: zf.checker.builtin
        required: true
"#;
        let (_e_tmp, engine, flow_id) = setup_engine_with_workflow(wf_yaml);
        set_node_status(&engine, &flow_id, "n1", "running");
        let host_cb = std::sync::Arc::clone(&host);
        engine.set_plugin_checker(std::sync::Arc::new(move |selector, req| {
            let clients = host_cb
                .checker_clients_matching(selector)
                .map_err(|e| e.to_string())?;
            assert_eq!(clients.len(), 1, "应精准匹配内置 zf.checker.builtin");
            let handle = tokio::runtime::Handle::current();
            let (_, client) = &clients[0];
            let res = tokio::task::block_in_place(|| {
                handle.block_on(client.verify(req, zpf_sdk::InvokeOpts::default()))
            })
            .map_err(|e| e.to_string())?;
            match res {
                zpf_codec::WitResult::Ok(cr) => Ok(cr),
                zpf_codec::WitResult::Err(err) => Err(err),
            }
        }));

        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id: &flow_id,
                    node_key: "n1",
                    artifact_name: "spec",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some("# 含密钥文档\nKEY=sk-1234567890abcdef\n".into()),
            )
            .unwrap();
        let wf = zf_contracts::dsl::parse_workflow_yaml(wf_yaml).unwrap();
        let rep = run_node_verifiers(&engine, &flow_id, &wf, "n1")
            .unwrap()
            .unwrap();
        assert!(!rep.passed);
        assert_eq!(rep.results[0].status, VerifierRunStatus::Failed);
        assert!(rep.results[0].message.contains("sk-"));

        if let Ok(h) = std::sync::Arc::try_unwrap(host) {
            h.shutdown().await;
        }
    }

    #[test]
    fn artifact_schema_assertions_catch_stale_selfcheck_counts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db")).unwrap();
        let engine = WorkflowEngine::new("ws-assert", "WS", dir.path(), dir.path(), store).unwrap();
        let wf_yaml = r#"
schema: zeroflow/v1
id: wf-assert
name: 断言校验测试
version: 1.0.0
nodes:
  - id: gather
    order: 1
    name: 采集
    kind: task
    artifacts:
      - name: sources
        type: data
        path: sources.json
        required: true
    verify:
      - id: sources-schema
        kind: artifact_schema
        artifact: sources
        required_fields: [topic, sources, findings]
        assertions:
          - "!exists(coverage_selfcheck.sources_total) || coverage_selfcheck.sources_total == len(sources)"
          - "!exists(coverage_selfcheck.sources_recorded_inaccessible) || coverage_selfcheck.sources_recorded_inaccessible == len(inaccessible_sources)"
    outputs:
      - id: next
        kind: next
        label: 下一步
"#;
        engine
            .start_flow("flow-assert", wf_yaml, serde_json::json!({}))
            .unwrap();
        let wf = zf_contracts::dsl::parse_workflow_yaml(wf_yaml).unwrap();

        // v1：自校验计数与数组长度不一致 -> 必须拦截
        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id: "flow-assert",
                    node_key: "gather",
                    artifact_name: "sources",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some(
                    serde_json::json!({
                        "topic": "T3",
                        "sources": [1, 2, 3],
                        "findings": [1],
                        "inaccessible_sources": [1, 2],
                        "coverage_selfcheck": {
                            "sources_total": 2,
                            "sources_recorded_inaccessible": 1
                        }
                    })
                    .to_string(),
                ),
            )
            .unwrap();
        let rep1 = run_node_verifiers(&engine, "flow-assert", &wf, "gather")
            .unwrap()
            .unwrap();
        assert!(!rep1.passed);
        assert!(rep1.results[0].message.contains("断言未通过"));

        // v2：修正为一致 -> 放行
        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id: "flow-assert",
                    node_key: "gather",
                    artifact_name: "sources",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some(
                    serde_json::json!({
                        "topic": "T3",
                        "sources": [1, 2, 3],
                        "findings": [1],
                        "inaccessible_sources": [1, 2],
                        "coverage_selfcheck": {
                            "sources_total": 3,
                            "sources_recorded_inaccessible": 2
                        }
                    })
                    .to_string(),
                ),
            )
            .unwrap();
        let rep2 = run_node_verifiers(&engine, "flow-assert", &wf, "gather")
            .unwrap()
            .unwrap();
        assert!(rep2.passed, "{}", rep2.results[0].message);
    }

    #[test]
    fn citation_check_validates_local_lines_and_ignores_external_or_urls() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.ts"), "l1\nl2\nl3\nl4\nl5\n").unwrap();

        let text = "参考 `src/a.ts:1-4` 与 `src/a.ts:L2-L5`；外部 `packages/provider-acp/src/adapter.ts:999`；链接 https://example.com/a.ts:999；时间 14:28:19";
        let (checked, errs) = check_citations_in_text(text, dir.path(), &[], false);
        assert_eq!(checked, 2);
        assert!(errs.is_empty(), "{errs:?}");

        let bad_text = "越界引用 `src/a.ts:3-9` 以及 `src/a.ts:0`";
        let (bad_checked, bad_errs) = check_citations_in_text(bad_text, dir.path(), &[], false);
        assert_eq!(bad_checked, 2);
        assert_eq!(bad_errs.len(), 2, "{bad_errs:?}");
        assert!(bad_errs[0].contains("越界"));

        let (_, strict_errs) =
            check_citations_in_text("缺失 `src/missing.ts:1`", dir.path(), &[], true);
        assert_eq!(strict_errs.len(), 1);
    }
}
