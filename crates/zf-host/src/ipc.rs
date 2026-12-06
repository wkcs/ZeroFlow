//! 零网络端口本地 IPC 服务端与客户端（Windows Named Pipe / Unix Domain Socket）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use zf_contracts::dsl::WorkflowSpec;
use zf_contracts::ipc::{check_rbac, IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::RunTokenClaims;
use zf_store::Store;
use zf_vault::{ArtifactVault, RegisterInput};

use crate::token::RunTokenSigner;

#[async_trait]
pub trait IpcCommandHandler: Send + Sync {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse;
}

/// 生成默认单机零端口端点路径（Windows Named Pipe 或 Unix Domain Socket）。
pub fn default_socket_endpoint(tag: &str) -> String {
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\zeroflow-{}-{tag}", std::process::id())
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
            .join(format!("zeroflow-{}-{tag}.sock", std::process::id()))
            .display()
            .to_string()
    }
}

pub struct IpcServerHandle {
    pub endpoint: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl IpcServerHandle {
    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub async fn start_ipc_server(
    endpoint: String,
    signer: RunTokenSigner,
    handler: Arc<dyn IpcCommandHandler>,
) -> Result<IpcServerHandle> {
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let ep_clone = endpoint.clone();

    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let first_pipe = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&endpoint)?;

        tokio::spawn(async move {
            let mut server = first_pipe;
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    res = server.connect() => {
                        if res.is_err() {
                            break;
                        }
                        let conn = server;
                        let signer_c = signer.clone();
                        let handler_c = Arc::clone(&handler);
                        tokio::spawn(async move {
                            handle_stream(conn, &signer_c, &*handler_c).await;
                        });
                        match ServerOptions::new().create(&ep_clone) {
                            Ok(next) => server = next,
                            Err(_) => break,
                        }
                    }
                }
            }
        });
    }

    #[cfg(not(windows))]
    {
        use tokio::net::UnixListener;
        let _ = std::fs::remove_file(&endpoint);
        if let Some(parent) = std::path::Path::new(&endpoint).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = UnixListener::bind(&endpoint)?;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, _)) => {
                                let signer_c = signer.clone();
                                let handler_c = Arc::clone(&handler);
                                tokio::spawn(async move {
                                    handle_stream(stream, &signer_c, &*handler_c).await;
                                });
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&ep_clone);
        });
    }

    Ok(IpcServerHandle {
        endpoint,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    signer: &RunTokenSigner,
    handler: &dyn IpcCommandHandler,
) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut buf = BufReader::new(reader);
    let mut line = String::new();
    if buf.read_line(&mut line).await.is_err() || line.trim().is_empty() {
        return;
    }

    let resp = match serde_json::from_str::<IpcEnvelope>(&line) {
        Err(e) => IpcResponse::Err {
            code: "INVALID_REQUEST".into(),
            message: format!("IPC 载荷解析失败: {e}"),
        },
        Ok(env) => match signer.verify(&env.token) {
            Err(e) => IpcResponse::Err {
                code: "UNAUTHORIZED".into(),
                message: e.to_string(),
            },
            Ok(claims) => {
                if let Err(msg) = check_rbac(&claims, &env.command) {
                    IpcResponse::Err {
                        code: "FORBIDDEN".into(),
                        message: msg,
                    }
                } else {
                    handler.handle(&claims, env.command).await
                }
            }
        },
    };

    if let Ok(mut bytes) = serde_json::to_vec(&resp) {
        bytes.push(b'\n');
        let _ = writer.write_all(&bytes).await;
        let _ = writer.flush().await;
    }
}

/// 客户端通过本地 UDS / Named Pipe 发送单次受权请求。
pub async fn send_ipc_request(endpoint: &str, env: &IpcEnvelope) -> Result<IpcResponse> {
    let mut payload = serde_json::to_vec(env)?;
    payload.push(b'\n');

    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let client = loop {
            match ClientOptions::new().open(endpoint) {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(231) => {
                    // ERROR_PIPE_BUSY: 短暂退避等待下一个服务端实例
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        exchange_line(client, &payload).await
    }

    #[cfg(not(windows))]
    {
        let client = tokio::net::UnixStream::connect(endpoint).await?;
        exchange_line(client, &payload).await
    }
}

async fn exchange_line<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    payload: &[u8],
) -> Result<IpcResponse> {
    stream.write_all(payload).await?;
    stream.flush().await?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await?;
    let resp: IpcResponse = serde_json::from_str(resp_line.trim())?;
    Ok(resp)
}

/// 面向 M1 独立金库服务的默认 IPC 处理器（M2 中将由完整 Engine 处理器扩展）。
pub struct VaultIpcHandler {
    pub store: Store,
    pub vault: ArtifactVault,
    pub workflow: WorkflowSpec,
    pub template_root: PathBuf,
}

#[async_trait]
impl IpcCommandHandler for VaultIpcHandler {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
        match cmd {
            IpcCommand::ArtifactRegister {
                name,
                target_node,
                from_path,
                from_git,
                metadata,
                ..
            } => {
                let node_key = target_node
                    .or_else(|| claims.node_key.clone())
                    .unwrap_or_else(|| self.workflow.nodes[0].id.clone());
                let Some(node_spec) = self.workflow.nodes.iter().find(|n| n.id == node_key) else {
                    return IpcResponse::Err {
                        code: "NOT_FOUND".into(),
                        message: format!("未知节点 `{node_key}`"),
                    };
                };
                let Some(art_spec) = node_spec.artifacts.iter().find(|a| a.name == name) else {
                    return IpcResponse::Err {
                        code: "NOT_FOUND".into(),
                        message: format!("节点 `{node_key}` 未声明交付件 `{name}`"),
                    };
                };
                let meta_map: BTreeMap<String, serde_json::Value> =
                    serde_json::from_value(metadata).unwrap_or_default();
                let dir_rel = format!("{:02}-{}", node_spec.order, node_spec.id);
                match self.vault.register_artifact(RegisterInput {
                    flow_id: claims.flow_id.clone(),
                    node_key,
                    spec: art_spec.clone(),
                    dir_rel_path: dir_rel,
                    from_path: from_path.map(PathBuf::from),
                    from_git,
                    registered_by: format!("{:?}", claims.role).to_lowercase(),
                    template_root: self.template_root.clone(),
                    metadata: meta_map,
                }) {
                    Ok(rec) => IpcResponse::Ok {
                        data: serde_json::to_value(rec).unwrap_or_default(),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "REGISTER_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactRecall {
                target,
                level,
                section,
                offset,
                limit,
            } => match self
                .vault
                .recall_artifact(&claims.flow_id, &target, level, section.as_deref(), offset, limit)
            {
                Ok(out) => IpcResponse::Ok {
                    data: serde_json::to_value(out).unwrap_or_default(),
                },
                Err(e) => IpcResponse::Err {
                    code: "RECALL_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactVerify {
                target_node,
                completeness_only,
            } => match self.vault.check_deliverable_completeness(
                &claims.flow_id,
                &self.workflow,
                target_node.as_deref(),
                !completeness_only,
            ) {
                Ok(check) => IpcResponse::Ok {
                    data: serde_json::json!({
                        "passed": check.passed,
                        "complete": check.complete,
                        "integrity_ok": check.integrity_ok,
                        "target_node": check.target_node,
                        "verified": check.registered,
                        "required": check.required,
                        "registered": check.registered,
                        "missing": check.missing,
                        "optional_registered": check.optional_registered,
                        "tampered_files": check.tampered_files,
                        "items": check.items,
                        "inherited_from_nodes": check.inherited_from_nodes,
                    }),
                },
                Err(e) => IpcResponse::Err {
                    code: "VERIFY_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactList {
                node_key,
                latest_only,
            } => match self.store.list_artifact_versions(&claims.flow_id) {
                Ok(list) => {
                    let filtered: Vec<_> = list
                        .into_iter()
                        .filter(|a| node_key.as_ref().is_none_or(|k| &a.node_key == k))
                        .collect();
                    if latest_only {
                        let mut best: std::collections::HashMap<String, _> =
                            std::collections::HashMap::new();
                        for a in filtered {
                            best.entry(a.artifact_key.clone())
                                .and_modify(|cur: &mut zf_store::ArtifactVersionRecord| {
                                    if a.version > cur.version {
                                        *cur = a.clone();
                                    }
                                })
                                .or_insert(a);
                        }
                        let mut out: Vec<_> = best.into_values().collect();
                        out.sort_by(|a, b| a.artifact_key.cmp(&b.artifact_key));
                        IpcResponse::Ok {
                            data: serde_json::to_value(out).unwrap_or_default(),
                        }
                    } else {
                        IpcResponse::Ok {
                            data: serde_json::to_value(filtered).unwrap_or_default(),
                        }
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "STORE_ERROR".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::ArtifactInspect { target, version } => {
                match self.store.list_artifact_versions(&claims.flow_id) {
                    Ok(list) => {
                        let versions: Vec<_> = list
                            .into_iter()
                            .filter(|a| a.artifact_key == target)
                            .collect();
                        let selected = match version {
                            Some(v) => versions.iter().find(|a| a.version == v).cloned(),
                            None => versions.last().cloned(),
                        };
                        match selected {
                            Some(art) => IpcResponse::Ok {
                                data: serde_json::json!({
                                    "artifact": art,
                                    "versions_count": versions.len(),
                                    "versions": versions,
                                }),
                            },
                            None => IpcResponse::Err {
                                code: "NOT_FOUND".into(),
                                message: format!("未找到交付件 `{target}`"),
                            },
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "STORE_ERROR".into(),
                        message: e.to_string(),
                    },
                }
            }
            IpcCommand::ArtifactDiff {
                target,
                from_version,
                to_version,
            } => match self
                .vault
                .diff_artifact(&claims.flow_id, &target, from_version, to_version)
            {
                Ok(diff) => IpcResponse::Ok {
                    data: serde_json::json!({ "diff": diff }),
                },
                Err(e) => IpcResponse::Err {
                    code: "DIFF_FAILED".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::FlowStatus { .. } => match self.store.get_flow(&claims.flow_id) {
                Ok(flow) => {
                    let nodes = self.store.list_nodes(&claims.flow_id).unwrap_or_default();
                    IpcResponse::Ok {
                        data: serde_json::json!({ "flow": flow, "nodes": nodes }),
                    }
                }
                Err(e) => IpcResponse::Err {
                    code: "NOT_FOUND".into(),
                    message: e.to_string(),
                },
            },
            IpcCommand::FlowNote { append } => {
                if let Err(e) = self
                    .store
                    .append_orchestrator_note(&claims.flow_id, &append)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        self.vault
                            .refresh_flow_docs(&claims.flow_id)
                            .map_err(|e| e.to_string())
                    })
                {
                    return IpcResponse::Err {
                        code: "NOTE_FAILED".into(),
                        message: e,
                    };
                }
                IpcResponse::Ok {
                    data: serde_json::json!({ "appended": true }),
                }
            }
            other => IpcResponse::Err {
                code: "UNSUPPORTED".into(),
                message: format!("当前轻量金库模式未挂载完整引擎处理器: {other:?}"),
            },
        }
    }
}
