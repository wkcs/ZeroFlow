//! 零网络端口本地 IPC 服务端与客户端（Windows Named Pipe / Unix Domain Socket）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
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

/// 生成 `zf daemon` 单例守护进程的稳定用户级 IPC 端点（零 TCP/UDP 端口）。
///
/// - Unix：`<data_dir>/daemon.sock`（绑定后设为 `0600`）
/// - Windows：`\\.\pipe\zeroflow-daemon-<data_dir 哈希前 12 位>`（绑定 SID DACL 与拒绝远端连接）
pub fn daemon_socket_endpoint(data_dir: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        let canonical = data_dir
            .canonicalize()
            .unwrap_or_else(|_| data_dir.to_path_buf());
        let hash = blake3::hash(canonical.to_string_lossy().as_bytes())
            .to_hex()
            .to_string();
        format!(r"\\.\pipe\zeroflow-daemon-{}", &hash[..12])
    }
    #[cfg(not(windows))]
    {
        data_dir.join("daemon.sock").display().to_string()
    }
}

/// 复用当前用户 SID DACL 策略创建受保护的 Windows Named Pipe 实例（供 `zf daemon` 复用）。
#[cfg(windows)]
pub fn create_secured_pipe(
    endpoint: &str,
    first_instance: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    win_pipe_security::create_secured_pipe(endpoint, first_instance)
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
        let first_pipe = win_pipe_security::create_secured_pipe(&endpoint, true)?;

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
                        match win_pipe_security::create_secured_pipe(&ep_clone, false) {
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
        use std::os::unix::fs::PermissionsExt;
        use tokio::net::UnixListener;
        let _ = std::fs::remove_file(&endpoint);
        if let Some(parent) = std::path::Path::new(&endpoint).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = UnixListener::bind(&endpoint)?;
        // 严格限定 Unix Domain Socket 仅当前用户可读写（0600）
        let _ = std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600));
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
                    // 并发监听读端 EOF/断连：若客户端在等待阻塞审批期间断开，立即丢弃 handle Future 触发撤回守卫
                    tokio::select! {
                        biased;
                        resp = handler.handle(&claims, env.command) => resp,
                        _ = wait_for_client_disconnect(&mut buf) => return,
                    }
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

/// 持续监控单次请求连接读端直至 EOF 或 IO 错误，忽略客户端可能附带的尾随字节。
async fn wait_for_client_disconnect<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) {
    let mut discard = [0u8; 64];
    loop {
        match reader.read(&mut discard).await {
            Ok(0) | Err(_) => return,
            Ok(_) => continue,
        }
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

/// 长等待审批型本地 IPC 请求结果：区分初始建连不可达与等待期间对端断连/EOF。
#[derive(Debug)]
pub enum UnboundedIpcOutcome {
    /// 成功收到宿主响应。
    Response(IpcResponse),
    /// 建连超时或端点不可达（例如离线模式或守护进程未启动）。
    ConnectUnavailable,
    /// 建连并发送请求后，等待审批期间连接被宿主关闭/重置或解析失败（必须 fail-closed 立即唤醒）。
    DisconnectedDuringWait(String),
}

/// 面向实时阻塞审批（如 `HookPreTool`）的本地 IPC 客户端：
/// 建连阶段使用有界超时 `connect_timeout`，请求发出后的等待读取无短超时上限（对齐 ADR-006），
/// 并在对端关闭连接（EOF）或 IO 异常时立即返回 `DisconnectedDuringWait`。
pub async fn send_ipc_request_unbounded(
    endpoint: &str,
    env: &IpcEnvelope,
    connect_timeout: std::time::Duration,
) -> UnboundedIpcOutcome {
    let Ok(mut payload) = serde_json::to_vec(env) else {
        return UnboundedIpcOutcome::DisconnectedDuringWait("IPC 请求序列化失败".into());
    };
    payload.push(b'\n');

    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let connect_res = tokio::time::timeout(connect_timeout, async {
            loop {
                match ClientOptions::new().open(endpoint) {
                    Ok(c) => return Ok(c),
                    Err(e) if e.raw_os_error() == Some(231) => {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    Err(e) => return Err(e),
                }
            }
        })
        .await;
        let Ok(Ok(stream)) = connect_res else {
            return UnboundedIpcOutcome::ConnectUnavailable;
        };
        exchange_line_unbounded(stream, &payload).await
    }

    #[cfg(not(windows))]
    {
        let connect_res = tokio::time::timeout(
            connect_timeout,
            tokio::net::UnixStream::connect(endpoint),
        )
        .await;
        let Ok(Ok(stream)) = connect_res else {
            return UnboundedIpcOutcome::ConnectUnavailable;
        };
        exchange_line_unbounded(stream, &payload).await
    }
}

async fn exchange_line_unbounded<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    payload: &[u8],
) -> UnboundedIpcOutcome {
    if let Err(err) = stream.write_all(payload).await {
        return UnboundedIpcOutcome::DisconnectedDuringWait(format!("写入宿主 IPC 请求失败: {err}"));
    }
    if let Err(err) = stream.flush().await {
        return UnboundedIpcOutcome::DisconnectedDuringWait(format!("刷新宿主 IPC 请求失败: {err}"));
    }
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    match reader.read_line(&mut resp_line).await {
        Ok(0) => UnboundedIpcOutcome::DisconnectedDuringWait("宿主已关闭连接（EOF）".into()),
        Ok(_) => match serde_json::from_str::<IpcResponse>(resp_line.trim()) {
            Ok(resp) => UnboundedIpcOutcome::Response(resp),
            Err(err) => {
                UnboundedIpcOutcome::DisconnectedDuringWait(format!("宿主响应解析失败: {err}"))
            }
        },
        Err(err) => UnboundedIpcOutcome::DisconnectedDuringWait(format!("读取宿主响应失败: {err}")),
    }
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
                content,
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
                    content,
                    from_git,
                    git_cwd: None,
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
            IpcCommand::ArtifactRead {
                mode,
                target,
                node_key,
                section,
                offset,
                limit,
                from_version,
                to_version,
                latest_only,
            } => match mode.as_str() {
                "list" => {
                    self.handle(
                        claims,
                        IpcCommand::ArtifactList {
                            node_key,
                            latest_only,
                        },
                    )
                    .await
                }
                "diff" => {
                    let Some(tgt) = target else {
                        return IpcResponse::Err {
                            code: "INVALID_PARAMS".into(),
                            message: "mode=diff 时必须传入 target".into(),
                        };
                    };
                    self.handle(
                        claims,
                        IpcCommand::ArtifactDiff {
                            target: tgt,
                            from_version,
                            to_version,
                        },
                    )
                    .await
                }
                other => {
                    let Some(tgt) = target else {
                        return IpcResponse::Err {
                            code: "INVALID_PARAMS".into(),
                            message: format!("mode={other} 时必须传入 target"),
                        };
                    };
                    let level = match other {
                        "section" => zf_contracts::ipc::RecallLevel::Section,
                        "full" => zf_contracts::ipc::RecallLevel::Full,
                        _ => zf_contracts::ipc::RecallLevel::Summary,
                    };
                    self.handle(
                        claims,
                        IpcCommand::ArtifactRecall {
                            target: tgt,
                            level,
                            section,
                            offset,
                            limit,
                        },
                    )
                    .await
                }
            },
            IpcCommand::Context { target, .. } => {
                let node_key = target
                    .or_else(|| claims.node_key.clone())
                    .unwrap_or_else(|| "_orchestrator".into());
                let artifacts = self
                    .store
                    .list_artifact_versions(&claims.flow_id)
                    .unwrap_or_default();
                IpcResponse::Ok {
                    data: serde_json::json!({
                        "flow_id": claims.flow_id,
                        "node_key": node_key,
                        "role": format!("{:?}", claims.role).to_lowercase(),
                        "scope": claims.orchestrator_scope(),
                        "allow_orchestrator_patch": self.workflow.security_floor.allow_orchestrator_patch,
                        "artifacts": artifacts,
                    }),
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
            IpcCommand::HistoryRead {
                scope_key,
                after_seq,
                limit,
                include_tools,
                max_chars_per_item,
                text_offset,
                keyword,
            } => {
                let effective_scope = scope_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| claims.node_key.clone())
                    .unwrap_or_else(|| "_orchestrator".to_string());
                let (channel, node_filter) = if effective_scope == "_orchestrator" {
                    ("orchestrator", None)
                } else {
                    ("subagent", Some(effective_scope.as_str()))
                };
                match self
                    .store
                    .list_transcript_items(&claims.flow_id, Some(channel), node_filter)
                {
                    Ok(raw_items) => {
                        let page = zf_vault::history_read::query_transcript_history(
                            &effective_scope,
                            channel,
                            &raw_items,
                            &zf_vault::history_read::HistoryReadQuery {
                                after_seq,
                                limit,
                                include_tools,
                                max_chars_per_item,
                                text_offset: text_offset.unwrap_or(0),
                                keyword,
                            },
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(page).unwrap_or_default(),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "HISTORY_READ_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }
            other => IpcResponse::Err {
                code: "UNSUPPORTED".into(),
                message: format!("当前轻量金库模式未挂载完整引擎处理器: {other:?}"),
            },
        }
    }
}

/// Windows Named Pipe 安全描述符模块：通过当前进程 Token SID 构造仅允许当前用户与 SYSTEM 访问的 DACL，
/// 并开启 `reject_remote_clients(true)`，消除同机其他本地用户越权连接风险。
#[cfg(windows)]
mod win_pipe_security {
    use std::ffi::c_void;
    use std::ptr;

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const SDDL_REVISION_1: u32 = 1;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    struct LocalMemGuard(*mut c_void);
    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn current_user_sid_string() -> Option<String> {
        unsafe {
            let mut token: *mut c_void = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut needed: u32 = 0;
            GetTokenInformation(token, TOKEN_USER_CLASS, ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr() as *mut c_void,
                needed,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*(buf.as_ptr() as *const SidAndAttributes);
            if user.sid.is_null() {
                return None;
            }
            let mut raw_str: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(user.sid, &mut raw_str) == 0 || raw_str.is_null() {
                return None;
            }
            let _guard = LocalMemGuard(raw_str as *mut c_void);
            let mut len = 0usize;
            while *raw_str.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(raw_str, len);
            String::from_utf16(slice).ok()
        }
    }

    pub fn create_secured_pipe(endpoint: &str, first_instance: bool) -> std::io::Result<NamedPipeServer> {
        let mut opts = ServerOptions::new();
        opts.reject_remote_clients(true);
        if first_instance {
            opts.first_pipe_instance(true);
        }

        if let Some(user_sid) = current_user_sid_string() {
            let sddl = format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;SY)");
            let mut wide: Vec<u16> = sddl.encode_utf16().collect();
            wide.push(0);
            let mut sd: *mut c_void = ptr::null_mut();
            let converted = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            if converted != 0 && !sd.is_null() {
                let _sd_guard = LocalMemGuard(sd);
                let mut sa = SecurityAttributes {
                    n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                    lp_security_descriptor: sd,
                    b_inherit_handle: 0,
                };
                return unsafe {
                    opts.create_with_security_attributes_raw(
                        endpoint,
                        &mut sa as *mut SecurityAttributes as *mut c_void,
                    )
                };
            }
        }

        opts.create(endpoint)
    }
}

#[cfg(all(test, unix))]
mod unbounded_ipc_tests {
    use super::*;
    use std::time::Duration;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn send_ipc_request_unbounded_waits_for_decision_wakes_on_eof_and_handles_missing_socket() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("missing.sock");
        let sample_env = IpcEnvelope {
            token: "tok".into(),
            command: IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"cargo test"}"#.into(),
                call_id: Some("c1".into()),
            },
        };
        assert!(matches!(
            send_ipc_request_unbounded(
                &missing.display().to_string(),
                &sample_env,
                Duration::from_secs(2),
            )
            .await,
            UnboundedIpcOutcome::ConnectUnavailable
        ));

        let sock = tmp.path().join("unbounded.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let (seen_ok_tx, seen_ok_rx) = oneshot::channel::<()>();
        let (rel_ok_tx, rel_ok_rx) = oneshot::channel::<()>();
        let (seen_eof_tx, seen_eof_rx) = oneshot::channel::<()>();
        let (rel_eof_tx, rel_eof_rx) = oneshot::channel::<()>();

        let srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = tokio::io::split(stream);
            let mut br = BufReader::new(r);
            let mut line = String::new();
            br.read_line(&mut line).await.unwrap();
            let _ = seen_ok_tx.send(());
            let _ = rel_ok_rx.await;
            let body = serde_json::to_string(&IpcResponse::Ok {
                data: serde_json::json!({ "decision": "allow" }),
            })
            .unwrap();
            w.write_all(format!("{body}\n").as_bytes()).await.unwrap();
            w.flush().await.unwrap();

            let (stream2, _) = listener.accept().await.unwrap();
            let (r2, w2) = tokio::io::split(stream2);
            let mut br2 = BufReader::new(r2);
            let mut line2 = String::new();
            br2.read_line(&mut line2).await.unwrap();
            let _ = seen_eof_tx.send(());
            let _ = rel_eof_rx.await;
            drop(br2);
            drop(w2);
        });

        let ep = sock.display().to_string();
        let ep1 = ep.clone();
        let env1 = sample_env.clone();
        let t1 = tokio::spawn(async move {
            send_ipc_request_unbounded(&ep1, &env1, Duration::from_secs(2)).await
        });
        seen_ok_rx.await.unwrap();
        assert!(!t1.is_finished(), "服务端未回复前必须持续挂起等待");
        let _ = rel_ok_tx.send(());
        assert!(matches!(
            t1.await.unwrap(),
            UnboundedIpcOutcome::Response(IpcResponse::Ok { ref data }) if data["decision"] == "allow"
        ));

        let t2 = tokio::spawn(async move {
            send_ipc_request_unbounded(&ep, &sample_env, Duration::from_secs(2)).await
        });
        seen_eof_rx.await.unwrap();
        let _ = rel_eof_tx.send(());
        assert!(matches!(
            t2.await.unwrap(),
            UnboundedIpcOutcome::DisconnectedDuringWait(ref msg) if msg.contains("EOF")
        ));

        srv.await.unwrap();
    }

    #[tokio::test]
    async fn handle_stream_drops_handler_when_client_disconnects() {
        struct BlockingHandler {
            started: tokio::sync::Mutex<Option<oneshot::Sender<()>>>,
            dropped: Arc<std::sync::Mutex<Option<oneshot::Sender<()>>>>,
        }

        struct DropSignal(Arc<std::sync::Mutex<Option<oneshot::Sender<()>>>>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                if let Some(tx) = self.0.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        }

        #[async_trait]
        impl IpcCommandHandler for BlockingHandler {
            async fn handle(&self, _claims: &RunTokenClaims, _cmd: IpcCommand) -> IpcResponse {
                let _guard = DropSignal(Arc::clone(&self.dropped));
                if let Some(tx) = self.started.lock().await.take() {
                    let _ = tx.send(());
                }
                std::future::pending::<IpcResponse>().await
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("disconnect_drop.sock").display().to_string();
        let signer = RunTokenSigner::random();
        let claims = RunTokenClaims {
            token_id: "tok-disc".into(),
            role: zf_contracts::model::RunRole::Orchestrator,
            workspace_id: "ws-disc".into(),
            flow_id: "f-disc".into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some("run-disc".into()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        };
        let token = signer.sign(&claims).unwrap();
        let (started_tx, started_rx) = oneshot::channel();
        let (dropped_tx, mut dropped_rx) = oneshot::channel();
        let handler = Arc::new(BlockingHandler {
            started: tokio::sync::Mutex::new(Some(started_tx)),
            dropped: Arc::new(std::sync::Mutex::new(Some(dropped_tx))),
        });

        let mut srv = start_ipc_server(sock.clone(), signer, handler).await.unwrap();
        let mut client = tokio::net::UnixStream::connect(&sock).await.unwrap();
        let mut payload = serde_json::to_vec(&IpcEnvelope {
            token,
            command: IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"yarn test"}"#.into(),
                call_id: Some("c-disc".into()),
            },
        })
        .unwrap();
        payload.push(b'\n');
        client.write_all(&payload).await.unwrap();
        client.flush().await.unwrap();

        started_rx.await.unwrap();
        assert!(dropped_rx.try_recv().is_err(), "客户端未断开时不得取消 handler");

        drop(client);
        tokio::time::timeout(Duration::from_secs(2), &mut dropped_rx)
            .await
            .expect("客户端断连后应立即丢弃阻塞中的 handler")
            .unwrap();
        srv.shutdown();
    }
}
