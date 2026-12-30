//! 真实加载 `zf.channel.feishu` 动态库的全链路端到端测试：
//! 1. 启动本地 Mock 飞书 Open API（token / bot info / ws endpoint）与 RFC 6455 WebSocket 服务端；
//! 2. 通过 `ZeroFlowZpfHost` 动态加载真实 `target/zf-plugins/zf.channel.feishu`；
//! 3. 验证 `connect` + `session.events().await` 在 3s 内返回（绝不因缺少 `tx.accept()` 挂死）；
//! 4. 静默等待 500ms 验证连接状态持续为 `connected == true`（绝不秒断）；
//! 5. 推送真实 `pbbp2.Frame`（`im.message.receive_v1`），验证插件回传 Binary ACK 且宿主收到完整 `InboundEvent`；
//! 6. 调用 `session.disconnect()`，验证 2s 内优雅退出且状态更新为 `connected == false`。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ring::digest::{digest, SHA1_FOR_LEGACY_USE_ONLY};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use zf_host::{HostBootOptions, ZeroFlowZpfHost};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

const WS_MAGIC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    while val >= 0x80 {
        out.push(((val as u8) & 0x7f) | 0x80);
        val >>= 7;
    }
    out.push(val as u8);
}

fn write_varint_field(out: &mut Vec<u8>, field_num: u32, val: u64) {
    write_varint(out, ((field_num as u64) << 3) | 0);
    write_varint(out, val);
}

fn write_bytes_field(out: &mut Vec<u8>, field_num: u32, bytes: &[u8]) {
    write_varint(out, ((field_num as u64) << 3) | 2);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// 构造飞书 `pbbp2.Frame` 二进制数据帧（`method = 1`）。
fn encode_feishu_data_frame(seq_id: u64, payload_json: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + payload_json.len());
    write_varint_field(&mut out, 1, seq_id);
    write_varint_field(&mut out, 2, seq_id);
    write_varint_field(&mut out, 3, 42);
    write_varint_field(&mut out, 4, 1); // METHOD_DATA
    // Header { key = "type", value = "event" }
    let mut hbuf = Vec::new();
    write_bytes_field(&mut hbuf, 1, b"type");
    write_bytes_field(&mut hbuf, 2, b"event");
    write_bytes_field(&mut out, 5, &hbuf);
    write_bytes_field(&mut out, 8, payload_json);
    out
}

/// 构造未掩码的 RFC 6455 Binary 服务端帧。
fn encode_ws_server_binary(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.push(0x82); // FIN + Binary
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// 读取一帧来自客户端的掩码 RFC 6455 帧，返回 `(opcode, payload)`。
async fn read_ws_client_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.ok()?;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).await.ok()?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).await.ok()?;
        len = u64::from_be_bytes(ext) as usize;
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).await.ok()?;
        Some(m)
    } else {
        None
    };
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await.ok()?;
    if let Some(m) = mask {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Some((opcode, data))
}

async fn write_http_json(stream: &mut TcpStream, body: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn spawn_mock_feishu_server() -> (
    String,
    oneshot::Receiver<()>,
    oneshot::Receiver<Vec<u8>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let ws_url = format!("ws://{addr}/ws?service_id=42");

    let (ws_ready_tx, ws_ready_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    let ws_ready_tx = Arc::new(tokio::sync::Mutex::new(Some(ws_ready_tx)));
    let ack_tx = Arc::new(tokio::sync::Mutex::new(Some(ack_tx)));

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let ws_url_c = ws_url.clone();
            let ws_ready_c = Arc::clone(&ws_ready_tx);
            let ack_c = Arc::clone(&ack_tx);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 1024];
                let header_end = loop {
                    match stream.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        }
                    }
                };
                let req_head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let first_line = req_head.lines().next().unwrap_or("");

                if first_line.starts_with("POST /open-apis/auth/v3/tenant_access_token/internal") {
                    write_http_json(
                        &mut stream,
                        r#"{"code":0,"tenant_access_token":"mock-token","expire":7200}"#,
                    )
                    .await;
                } else if first_line.starts_with("GET /open-apis/bot/v3/info") {
                    write_http_json(
                        &mut stream,
                        r#"{"code":0,"bot":{"open_id":"ou_mock_bot","app_name":"Mock Feishu Bot"}}"#,
                    )
                    .await;
                } else if first_line.starts_with("POST /callback/ws/endpoint") {
                    let body = serde_json::json!({
                        "code": 0,
                        "data": {
                            "URL": ws_url_c,
                            "ClientConfig": {
                                "PingInterval": 60,
                                "ReconnectInterval": 2
                            }
                        }
                    })
                    .to_string();
                    write_http_json(&mut stream, &body).await;
                } else if first_line.starts_with("GET /ws") {
                    let key = req_head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("Sec-WebSocket-Key") {
                                Some(v.trim().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default();
                    let accept_raw = format!("{key}{WS_MAGIC_GUID}");
                    let digest_val = digest(&SHA1_FOR_LEGACY_USE_ONLY, accept_raw.as_bytes());
                    let accept_b64 = encode_base64(digest_val.as_ref());
                    let upgrade = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_b64}\r\n\r\n"
                    );
                    if stream.write_all(upgrade.as_bytes()).await.is_err() {
                        return;
                    }
                    let _ = stream.flush().await;
                    if let Some(tx) = ws_ready_c.lock().await.take() {
                        let _ = tx.send(());
                    }

                    // 等宿主完成 events() 握手并开始监听后，推送一条真实 im.message.receive_v1 数据帧
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let evt_json = serde_json::json!({
                        "header": {
                            "event_id": "evt_live_001",
                            "event_type": "im.message.receive_v1"
                        },
                        "event": {
                            "sender": {
                                "sender_id": { "open_id": "ou_alice" },
                                "sender_type": "user"
                            },
                            "message": {
                                "message_id": "om_live_001",
                                "chat_id": "oc_live_group",
                                "chat_type": "group",
                                "content": r#"{"text":"实测飞书长连接消息"}"#,
                                "create_time": "1735570000000"
                            }
                        }
                    });
                    let pb = encode_feishu_data_frame(7, &serde_json::to_vec(&evt_json).unwrap());
                    let ws_bin = encode_ws_server_binary(&pb);
                    if stream.write_all(&ws_bin).await.is_err() {
                        return;
                    }
                    let _ = stream.flush().await;

                    // 等待插件回传包含状态码 200 的 ACK Binary 帧（跳过首帧心跳 ping 控制帧），直到连接关闭
                    while let Some((opcode, payload)) = read_ws_client_frame(&mut stream).await {
                        if opcode == 2 {
                            let text = String::from_utf8_lossy(&payload);
                            if text.contains("200") && text.contains("biz_rt") {
                                if let Some(tx) = ack_c.lock().await.take() {
                                    let _ = tx.send(payload);
                                }
                            }
                        } else if opcode == 8 {
                            break;
                        }
                    }
                }
            });
        }
    });

    (base_url, ws_ready_rx, ack_rx, handle)
}

#[tokio::test]
async fn feishu_dylib_long_connection_accepts_receives_acks_and_disconnects() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bundled_dir = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("zf-plugins");
    assert!(
        bundled_dir.join("zf.channel.feishu").is_dir(),
        "请先执行 `node scripts/build-plugins.mjs --plugins zf-channel-feishu` 生成动态库"
    );

    let (base_url, ws_ready_rx, ack_rx, server_task) = spawn_mock_feishu_server().await;

    let tmp = tempfile::tempdir().unwrap();
    let rt_dir = tmp.path().join("zpf_rt");
    let ws_dir = tmp.path().join("ws");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&rt_dir).unwrap();
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let host = ZeroFlowZpfHost::boot_with_options(
        &rt_dir,
        &ws_dir,
        HostBootOptions {
            market_dir: None,
            plugins_dir: Some(plugins_dir),
            bundled_plugins_dir: Some(bundled_dir),
            autoload_dynamic_plugins: true,
        },
        &[],
    )
    .await
    .unwrap();

    let adapter = host.channel_adapter("feishu").unwrap();
    let cfg = serde_json::json!({
        "app_id": "cli_mock_live",
        "app_secret": "mock-secret-value",
        "region": "feishu",
        "base_url": base_url,
    })
    .to_string();

    // 1. connect() 与 events() 必须在 3s 内返回（绝不挂死）
    let session = match tokio::time::timeout(
        Duration::from_secs(3),
        adapter.connect("live-acc".into(), cfg, InvokeOpts::default()),
    )
    .await
    .expect("connect() 不应超时")
    .unwrap()
    {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("connect() 失败: {e}"),
    };

    let mut stream = tokio::time::timeout(
        Duration::from_secs(3),
        session.events(InvokeOpts::default()),
    )
    .await
    .expect("session.events() 必须在 3s 内完成握手并返回（tx.accept() 生效）")
    .unwrap();

    // 确认 Mock 飞书 WS 已真实建立连接
    tokio::time::timeout(Duration::from_secs(2), ws_ready_rx)
        .await
        .expect("飞书插件必须建立真实 WebSocket 连接")
        .unwrap();

    // 2. 静默等待 500ms 后状态必须持续为 connected（绝不秒断）
    tokio::time::sleep(Duration::from_millis(500)).await;
    let st = session.status(InvokeOpts::default()).await.unwrap();
    assert!(st.connected, "连接建立 500ms 后仍应保持 connected");
    assert_eq!(st.bot_external_id.as_deref(), Some("ou_mock_bot"));

    // 3. 接收插件转发的真实入站事件并校验 ACK 回执
    let ev = tokio::time::timeout(Duration::from_secs(3), stream.recv())
        .await
        .expect("应在 3s 内收到 Mock 飞书推送的 InboundEvent")
        .expect("事件流不应提前关闭")
        .unwrap();
    assert_eq!(ev.account_id, "live-acc");
    assert_eq!(ev.chat_id, "oc_live_group");
    assert_eq!(ev.sender_id, "ou_alice");
    assert_eq!(ev.text, "实测飞书长连接消息");

    let ack_bytes = tokio::time::timeout(Duration::from_secs(2), ack_rx)
        .await
        .expect("插件必须立即回传 ACK 帧")
        .unwrap();
    let ack_text = String::from_utf8_lossy(&ack_bytes);
    assert!(ack_text.contains("200"), "ACK 帧应包含状态码 200");

    // 4. 调用 disconnect() 必须在 2s 内优雅退出
    let disc = tokio::time::timeout(
        Duration::from_secs(2),
        session.disconnect(InvokeOpts::default()),
    )
    .await
    .expect("disconnect() 不应超时")
    .unwrap();
    assert!(matches!(disc, WitResult::Ok(())));

    let st_after = session.status(InvokeOpts::default()).await.unwrap();
    assert!(!st_after.connected, "断开后状态应为 disconnected");

    let end_item = tokio::time::timeout(Duration::from_secs(2), stream.recv())
        .await
        .expect("断开后事件流应在 2s 内结束");
    assert!(end_item.is_none(), "断开后流应正常结束");

    server_task.abort();
    host.shutdown().await;
}
