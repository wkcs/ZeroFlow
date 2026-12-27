use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn zf_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zf"))
}

fn run_zf(args: &[&str]) -> std::process::Output {
    Command::new(zf_bin())
        .args(args)
        .output()
        .expect("执行 zf 二进制失败")
}

fn run_hook_pre_tool(stdin_json: &str, envs: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(zf_bin());
    cmd.args(["hook", "pre-tool"])
        .env_remove("ZF_SOCKET")
        .env_remove("ZF_RUN_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("启动 zf hook pre-tool 失败");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(stdin_json.as_bytes())
        .expect("写入 hook stdin 失败");
    child.wait_with_output().expect("等待 hook 执行失败")
}

#[test]
fn wf_cli_full_authoring_lifecycle_and_exit_codes() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let wf_path = tmp.path().join("delivery.zf.yaml");
    let wf_str = wf_path.to_str().unwrap();

    // 1. zf wf init 生成线性工作流骨架
    let init_out = run_zf(&[
        "--format",
        "json",
        "wf",
        "init",
        wf_str,
        "--id",
        "cli-e2e-flow",
        "--name",
        "CLI 端到端验证流",
        "--goal",
        "验证 zf wf 编排命令族全生命周期",
        "--pattern",
        "linear",
    ]);
    assert_eq!(
        init_out.status.code(),
        Some(0),
        "wf init 失败: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(wf_path.exists());

    // 2. zf wf node add 插入一个带交付件与人工审核的新节点
    let add_out = run_zf(&[
        "--format",
        "json",
        "wf",
        "node",
        "add",
        wf_str,
        "--id",
        "spec",
        "--name",
        "规格编写",
        "--goal",
        "沉淀结构化规格文档并完成人类评审",
        "--after",
        "start",
        "--before",
        "analyze",
        "--deliverable",
        "spec:markdown:required:review:desc=技术规格说明书",
        "--criteria",
        "规格文档已通过人工审核",
    ]);
    assert_eq!(
        add_out.status.code(),
        Some(0),
        "wf node add 失败: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );

    // 3. zf wf node update 更新已有节点并追加审核要求
    let upd_out = run_zf(&[
        "--format",
        "json",
        "wf",
        "node",
        "update",
        wf_str,
        "--id",
        "execute",
        "--goal",
        "依据规格完成核心实现与单测",
        "--add-deliverable",
        "patch:code:required:desc=核心实现补丁",
        "--add-criteria",
        "单测全部通过",
    ]);
    assert_eq!(
        upd_out.status.code(),
        Some(0),
        "wf node update 失败: {}",
        String::from_utf8_lossy(&upd_out.stderr)
    );

    // 4. zf wf inspect --view json 验证结构化输出包含 goal / deliverables
    let inspect_out = run_zf(&["wf", "inspect", wf_str, "--view", "json"]);
    assert_eq!(inspect_out.status.code(), Some(0));
    let inspect_json: serde_json::Value =
        serde_json::from_slice(&inspect_out.stdout).expect("inspect 输出应为合法 JSON");
    assert_eq!(inspect_json["id"], "cli-e2e-flow");
    assert!(inspect_json["nodes"].as_array().unwrap().len() >= 4);

    // 5. zf wf lint 通过返回退出码 0
    let lint_ok = run_zf(&["--format", "json", "wf", "lint", wf_str]);
    assert_eq!(
        lint_ok.status.code(),
        Some(0),
        "wf lint 应通过: {}",
        String::from_utf8_lossy(&lint_ok.stdout)
    );
    let lint_json: serde_json::Value =
        serde_json::from_slice(&lint_ok.stdout).expect("lint JSON 解析失败");
    assert_eq!(lint_json["passed"], true);

    // 6. zf wf dry-run 静态推演通过
    let dry_out = run_zf(&["--format", "json", "wf", "dry-run", wf_str]);
    assert_eq!(
        dry_out.status.code(),
        Some(0),
        "wf dry-run 失败: {}",
        String::from_utf8_lossy(&dry_out.stderr)
    );
    let dry_json: serde_json::Value =
        serde_json::from_slice(&dry_out.stdout).expect("dry-run JSON 解析失败");
    assert!(dry_json["stages"].as_array().unwrap().len() >= 3);
    assert!(
        !dry_json["human_review_gates"].as_array().unwrap().is_empty(),
        "dry-run 应识别 spec 的人工审核关口"
    );

    // 7. zf wf edge add 拦截非法环路，合法旁路可正常增删
    let cycle_out = run_zf(&[
        "wf",
        "edge",
        "add",
        wf_str,
        "--from",
        "execute",
        "--to",
        "spec",
    ]);
    assert_ne!(
        cycle_out.status.code(),
        Some(0),
        "向已有拓扑添加反向边成环应被拦截"
    );
    let edge_add_out = run_zf(&[
        "wf",
        "edge",
        "add",
        wf_str,
        "--from",
        "analyze",
        "--to",
        "verify",
        "--label",
        "跳过执行直连验证",
    ]);
    assert_eq!(
        edge_add_out.status.code(),
        Some(0),
        "zf wf edge add 合法边失败: {}",
        String::from_utf8_lossy(&edge_add_out.stderr)
    );
    let edge_rm_out = run_zf(&[
        "wf",
        "edge",
        "remove",
        wf_str,
        "--from",
        "analyze",
        "--to",
        "verify",
    ]);
    assert_eq!(
        edge_rm_out.status.code(),
        Some(0),
        "zf wf edge remove 失败: {}",
        String::from_utf8_lossy(&edge_rm_out.stderr)
    );

    // 8. zf wf node remove --rewire 删除节点并自动桥接
    let rm_out = run_zf(&["wf", "node", "remove", wf_str, "--id", "spec", "--rewire"]);
    assert_eq!(
        rm_out.status.code(),
        Some(0),
        "wf node remove 失败: {}",
        String::from_utf8_lossy(&rm_out.stderr)
    );
    let lint_after_rm = run_zf(&["wf", "lint", wf_str]);
    assert_eq!(lint_after_rm.status.code(), Some(0));

    // 8. 破坏工作流（缺少 end 节点）触发 zf wf lint 返回退出码 3
    let broken_path = tmp.path().join("broken.zf.yaml");
    std::fs::write(
        &broken_path,
        r#"schema: zeroflow/v1
id: broken-flow
name: 破坏的流程
version: 1.0.0
nodes:
  - id: start
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        target: orphan
  - id: orphan
    name: 悬空节点
    kind: task
    outputs:
      - id: next
        kind: next
"#,
    )
    .unwrap();
    let lint_fail = run_zf(&["--format", "json", "wf", "lint", broken_path.to_str().unwrap()]);
    assert_eq!(
        lint_fail.status.code(),
        Some(3),
        "wf lint 失败应返回规范退出码 3，实际: {:?}, stdout: {}",
        lint_fail.status.code(),
        String::from_utf8_lossy(&lint_fail.stdout)
    );
}

#[test]
fn hook_pre_tool_zf_only_matrix_and_ipc_transport_exit_code_1() {
    // 1. ZF_ALLOW_SHELL=0 下允许合法 zf CLI 命令
    let allow_basic = run_hook_pre_tool(
        r#"{"tool_name":"Bash","tool_input":{"command":"zf node finish --output next --summary \"已完成\""}}"#,
        &[("ZF_ALLOW_SHELL", "0")],
    );
    assert_eq!(allow_basic.status.code(), Some(0));
    let allow_stdout = String::from_utf8_lossy(&allow_basic.stdout);
    assert!(
        !allow_stdout.contains("\"deny\""),
        "合法 zf 命令不应被拒绝: {allow_stdout}"
    );

    // 2. ZF_ALLOW_SHELL=0 下允许单引号安全 heredoc 喂入 zf
    let allow_heredoc = run_hook_pre_tool(
        r#"{"tool_name":"Bash","tool_input":{"command":"zf ask --stdin <<'EOF'\n{\"questions\":[{\"header\":\"确认\",\"question\":\"继续？\",\"options\":[{\"label\":\"是\",\"description\":\"继续\"},{\"label\":\"否\",\"description\":\"暂停\"}]}]}\nEOF"}}"#,
        &[("ZF_ALLOW_SHELL", "0")],
    );
    assert_eq!(allow_heredoc.status.code(), Some(0));
    let heredoc_stdout = String::from_utf8_lossy(&allow_heredoc.stdout);
    assert!(
        !heredoc_stdout.contains("\"deny\""),
        "合法单引号 heredoc zf 命令不应被拒绝: {heredoc_stdout}"
    );

    // 2b. ZF_ALLOW_SHELL=0 下允许 `zf node block` 上报阻断
    let allow_block = run_hook_pre_tool(
        r#"{"tool_name":"Bash","tool_input":{"command":"zf node block --reason \"依赖服务不可达\""}}"#,
        &[("ZF_ALLOW_SHELL", "0")],
    );
    assert_eq!(allow_block.status.code(), Some(0));
    let block_stdout = String::from_utf8_lossy(&allow_block.stdout);
    assert!(
        !block_stdout.contains("\"deny\""),
        "合法 zf node block 命令不应被拒绝: {block_stdout}"
    );

    // 3. ZF_ALLOW_SHELL=0 下拦截链式拼接、命令替换与非 zf 命令
    for dangerous in [
        r#"{"tool_name":"Bash","tool_input":{"command":"zf context && rm -rf /tmp/x"}}"#,
        r#"{"tool_name":"Bash","tool_input":{"command":"zf flow note --append \"$(whoami)\""}}"#,
        r#"{"tool_name":"Bash","tool_input":{"command":"cat /etc/hosts"}}"#,
    ] {
        let out = run_hook_pre_tool(dangerous, &[("ZF_ALLOW_SHELL", "0")]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("\"deny\""),
            "危险命令必须被 zf-only 白名单拦截，payload={dangerous}, stdout={stdout}"
        );
    }

    // 4. 原生 AskUserQuestion 必须拦截，引导使用 zf_ask / zf ask
    let ask_out = run_hook_pre_tool(
        r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[]}}"#,
        &[("ZF_ALLOW_SHELL", "1")],
    );
    let ask_stdout = String::from_utf8_lossy(&ask_out.stdout);
    assert!(
        ask_stdout.contains("\"deny\""),
        "原生 AskUserQuestion 必须被拦截: {ask_stdout}"
    );

    // 5. 不可达 IPC socket 应返回 ADR-010 退出码 1（系统/IPC 通信错误）
    let ipc_err = Command::new(zf_bin())
        .args([
            "--format",
            "json",
            "--socket",
            "/tmp/non-existent-zeroflow-e2e-sock.sock",
            "--token",
            "dummy-token",
            "context",
        ])
        .output()
        .expect("执行 zf context 失败");
    assert_eq!(
        ipc_err.status.code(),
        Some(1),
        "IPC 通信错误应返回规范退出码 1，实际: {:?}",
        ipc_err.status.code()
    );
}

#[test]
fn cli_help_is_role_aware_with_run_token() {
    use chrono::{Duration, Utc};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_host::RunTokenSigner;

    let signer = RunTokenSigner::from_secret(b"help-test-secret");

    // 1. 无 ZF_RUN_TOKEN 时不展示角色速查横幅
    let plain_help = Command::new(zf_bin())
        .arg("--help")
        .env_remove("ZF_RUN_TOKEN")
        .output()
        .expect("执行 zf --help 失败");
    assert_eq!(plain_help.status.code(), Some(0));
    let plain_txt = String::from_utf8_lossy(&plain_help.stdout);
    assert!(
        !plain_txt.contains("当前角色："),
        "无令牌时不应展示角色横幅: {plain_txt}"
    );

    // 2. Executor 令牌展示执行节点专属命令速查
    let exec_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-exec-help".into(),
            role: RunRole::Executor,
            workspace_id: "ws-help".into(),
            flow_id: "flow-help".into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let exec_help = Command::new(zf_bin())
        .arg("--help")
        .env("ZF_RUN_TOKEN", &exec_tok)
        .output()
        .expect("执行 executor zf --help 失败");
    assert_eq!(exec_help.status.code(), Some(0));
    let exec_txt = String::from_utf8_lossy(&exec_help.stdout);
    assert!(exec_txt.contains("当前角色：执行节点（executor · clarify）"));
    assert!(exec_txt.contains("zf node check / finish"));
    assert!(exec_txt.contains("zf node block --reason"));
    assert!(exec_txt.contains("zf review status / request"));

    // 3. 顶层总编排令牌展示编排专属命令速查
    let orch_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-orch-help".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-help".into(),
            flow_id: "flow-help".into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec![],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let orch_help = Command::new(zf_bin())
        .arg("--help")
        .env("ZF_RUN_TOKEN", &orch_tok)
        .output()
        .expect("执行 orchestrator zf --help 失败");
    assert_eq!(orch_help.status.code(), Some(0));
    let orch_txt = String::from_utf8_lossy(&orch_help.stdout);
    assert!(orch_txt.contains("当前角色：顶层总编排（root orchestrator）"));
    assert!(orch_txt.contains("zf dispatch run|resume|cancel"));
    assert!(orch_txt.contains("zf flow status / note / archive"));

    // 4. 子工作流编排令牌同样展示 `zf node block` 速查
    let sub_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-sub-help".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-help".into(),
            flow_id: "flow-help".into(),
            node_key: Some("dev-tasks".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec![],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let sub_help = Command::new(zf_bin())
        .arg("--help")
        .env("ZF_RUN_TOKEN", &sub_tok)
        .output()
        .expect("执行 sub-orchestrator zf --help 失败");
    assert_eq!(sub_help.status.code(), Some(0));
    let sub_txt = String::from_utf8_lossy(&sub_help.stdout);
    assert!(sub_txt.contains("当前角色：子工作流编排"));
    assert!(sub_txt.contains("zf node block --reason"));
}
