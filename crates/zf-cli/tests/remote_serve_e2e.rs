//! 端到端验证 `zf serve --info` 与 `zf serve --stdio` 真实子进程模式：
//! 验证独立二进制在独立 `data_dir` 中无源码依赖启动、多路复用 RPC、远端目录浏览与优雅退出。

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage, PROTOCOL_VERSION};

#[tokio::test]
async fn zf_serve_info_and_stdio_real_process_e2e() {
    let zf_bin = env!("CARGO_BIN_EXE_zf");

    // 1. 验证 `zf serve --info` 探针输出
    let info_out = Command::new(zf_bin)
        .args(["serve", "--info"])
        .output()
        .await
        .expect("run zf serve --info");
    assert!(info_out.status.success());
    let info_json: serde_json::Value =
        serde_json::from_slice(&info_out.stdout).expect("parse serve --info json");
    assert_eq!(info_json["protocol"], serde_json::json!(PROTOCOL_VERSION));
    assert!(info_json["os"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(info_json["arch"].as_str().is_some_and(|s| !s.is_empty()));

    // 2. 启动真实 `zf serve --stdio --data-dir <isolated_temp>` 子进程
    let dir = tempfile::tempdir().unwrap();
    let remote_data = dir.path().join("isolated_remote_zeroflow");
    let remote_project = dir.path().join("my_remote_repo");
    std::fs::create_dir_all(remote_project.join(".git")).unwrap();

    // 使用单独释放的内嵌资产目录，确保完全脱离源码仓库也能自包含启动
    let embedded_assets_dir = dir.path().join("standalone_assets");
    zf_workbench::materialize_embedded_assets(&embedded_assets_dir).unwrap();

    let mut child = Command::new(zf_bin)
        .args([
            "serve",
            "--stdio",
            "--data-dir",
            &remote_data.display().to_string(),
            "--builtins-root",
            &embedded_assets_dir.display().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn zf serve --stdio");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();

    // 2a. 等待 Ready 握手帧
    tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("ready timeout")
        .expect("read ready");
    let ready = decode_wire_frame(&line)
        .expect("ready frame prefix")
        .expect("parse ready frame");
    match ready {
        WireMessage::Ready { protocol, host } => {
            assert_eq!(protocol, PROTOCOL_VERSION);
            assert_eq!(host.zeroflow_home, remote_data.display().to_string());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2b. 浏览远端目录并识别 .git 项目
    let req1 = encode_wire_frame(&WireMessage::Request {
        id: 10,
        method: "fs_list_dir".into(),
        params: serde_json::json!({
            "path": dir.path().display().to_string(),
            "include_files": false,
            "show_hidden": false,
        }),
    })
    .unwrap();
    stdin.write_all(&req1).await.unwrap();
    stdin.flush().await.unwrap();

    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res1 = decode_wire_frame(&line).unwrap().unwrap();
    match res1 {
        WireMessage::Response {
            id: 10,
            ok: true,
            result: Some(val),
            ..
        } => {
            let entries = val["entries"].as_array().unwrap();
            assert!(entries
                .iter()
                .any(|e| e["name"] == "my_remote_repo" && e["is_git_repo"] == true));
        }
        other => panic!("unexpected fs_list_dir: {other:?}"),
    }

    // 2c. 在隔离的远端库注册工作空间并验证市场与内置 Agent 均从远端加载
    let req2 = encode_wire_frame(&WireMessage::Request {
        id: 11,
        method: "register_workspace".into(),
        params: serde_json::json!({
            "name": "remote-proj",
            "root_path": remote_project.display().to_string(),
        }),
    })
    .unwrap();
    stdin.write_all(&req2).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res2 = decode_wire_frame(&line).unwrap().unwrap();
    assert!(matches!(
        res2,
        WireMessage::Response {
            id: 11,
            ok: true,
            ..
        }
    ));

    let req3 = encode_wire_frame(&WireMessage::Request {
        id: 12,
        method: "market_search".into(),
        params: serde_json::json!({ "query": "" }),
    })
    .unwrap();
    stdin.write_all(&req3).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res3 = decode_wire_frame(&line).unwrap().unwrap();
    match res3 {
        WireMessage::Response {
            id: 12,
            ok: true,
            result: Some(val),
            ..
        } => {
            let list = val.as_array().unwrap();
            assert!(list.iter().any(|m| m["id"] == "superpowers"));
            assert!(!list.iter().any(|m| m["id"] == "feature-delivery"));
            assert!(!list.iter().any(|m| m["id"] == "hotfix-triage"));
        }
        other => panic!("unexpected market_search: {other:?}"),
    }

    // 2d. 优雅关闭远端服务
    let req4 = encode_wire_frame(&WireMessage::Request {
        id: 13,
        method: "shutdown".into(),
        params: serde_json::json!({}),
    })
    .unwrap();
    stdin.write_all(&req4).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res4 = decode_wire_frame(&line).unwrap().unwrap();
    assert!(matches!(
        res4,
        WireMessage::Response {
            id: 13,
            ok: true,
            ..
        }
    ));

    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("shutdown wait timeout")
        .expect("child wait");
    assert!(status.success());
}
