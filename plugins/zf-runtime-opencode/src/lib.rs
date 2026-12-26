//! OpenCode CLI Runtime 适配器（通过隔离 `XDG_CONFIG_HOME` 注入受限 `opencode.json`）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, McpServerSpec,
    McpTransport, ModelDescriptor, RuntimeCapability, RuntimeInfo, SkillDeliveryMode,
    SlashCommandDescriptor, TransportMode,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

struct OpenCodeSession {
    req: ExecRequest,
    binary: String,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for OpenCodeSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let uid = &uuid::Uuid::new_v4().simple().to_string()[..12];
        let isolated_xdg = std::env::temp_dir().join(format!("zf-opencode-{uid}"));
        let cfg_dir = isolated_xdg.join("opencode");
        let _ = std::fs::create_dir_all(&cfg_dir);

        let mcp_map = build_opencode_mcp_map(&self.req.mcp_servers);

        let mut instructions = Vec::new();
        if !self.req.system_prompt.trim().is_empty() {
            let sys_file = cfg_dir.join("zeroflow-system.md");
            if std::fs::write(&sys_file, &self.req.system_prompt).is_ok() {
                instructions.push(sys_file.display().to_string());
            }
        }

        let mut cfg_obj = serde_json::json!({
            "$schema": "https://opencode.ai/config.json",
            "mcp": mcp_map,
            "permission": { "question": "deny" }
        });
        if !instructions.is_empty() {
            cfg_obj["instructions"] = serde_json::json!(instructions);
        }
        let _ = std::fs::write(cfg_dir.join("opencode.json"), cfg_obj.to_string());

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd).args(["run", "--format", "json"]);
        if !self.req.model.trim().is_empty() {
            cmd.args(["--model", &self.req.model]);
        }
        for att in &self.req.attachments {
            if Path::new(&att.path).is_file() {
                cmd.args(["--file", &att.path]);
            }
        }
        cmd.arg(&self.req.prompt)
            .env("XDG_CONFIG_HOME", &isolated_xdg)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(rsid) = &self.req.resume_session_id {
            cmd.args(["--session", rsid]);
        }
        for kv in &self.req.env {
            cmd.env(&kv.key, &kv.value);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `opencode` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = out.send(&AgentEvent::Failed("opencode stdout 不可用".into())).await;
            let _ = out.end();
            return Ok(());
        };
        let stderr_handle = child.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        *self.child.lock().await = Some(child);

        let mut lines = BufReader::new(stdout).lines();
        let mut completed_sent = false;
        let mut last_error: Option<String> = None;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if let Some(sid) = v.get("sessionID").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
                }
                let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if ev_type == "error" || v.get("error").is_some() {
                    let err_msg = v
                        .pointer("/error/data/message")
                        .or_else(|| v.pointer("/error/message"))
                        .or_else(|| v.get("error"))
                        .or_else(|| v.get("message"))
                        .and_then(|s| s.as_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "OpenCode 执行返回错误".into());
                    last_error = Some(err_msg.clone());
                    let _ = out.send(&AgentEvent::Failed(err_msg)).await;
                    completed_sent = true;
                    continue;
                }
                if let Some(txt) = v.pointer("/part/text").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::TextDelta(txt.to_string())).await;
                }
            }
        }
        let exit_status = if let Some(mut c) = self.child.lock().await.take() {
            c.wait().await.ok()
        } else {
            None
        };
        let exit_ok = exit_status.map(|s| s.success()).unwrap_or(false);
        let stderr_text = match stderr_handle {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        let _ = std::fs::remove_dir_all(&isolated_xdg);
        if !completed_sent {
            if exit_ok && last_error.is_none() {
                let _ = out.send(&AgentEvent::Completed(None)).await;
            } else {
                let msg = if let Some(err) = last_error {
                    err
                } else if !stderr_text.is_empty() {
                    format!("OpenCode 执行失败: {stderr_text}")
                } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                    format!("OpenCode 进程异常退出（exit code={code}）")
                } else {
                    "OpenCode 进程异常退出".into()
                };
                let _ = out.send(&AgentEvent::Failed(msg)).await;
            }
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("OpenCode run 模式请通过 `--session` 恢复".into()))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
    }
}

async fn kill_child_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut tk = Command::new("taskkill");
        tk.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = tk.status().await;
    }
    let _ = child.kill().await;
}

struct OpenCodeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for OpenCodeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let custom = binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && Path::new(s).is_file())
            .map(ToString::to_string);
        let bin = custom.or_else(|| find_binary("opencode"));
        let ver = bin.as_deref().and_then(|b| read_version(b, &env));
        let online = bin.is_some() && ver.is_some();
        let models = if online {
            read_opencode_models(bin.as_deref().unwrap(), &env)
        } else {
            Vec::new()
        };
        let slash_commands = if online {
            scan_opencode_commands(None)
        } else {
            Vec::new()
        };
        Ok(RuntimeInfo {
            id: "opencode".into(),
            display_name: "OpenCode CLI".into(),
            cli_version: ver,
            binary_path: bin,
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪 · 已发现 {} 个模型", models.len())
            } else {
                "未检测到 opencode CLI".into()
            }),
            capabilities: RuntimeCapability {
                transport: TransportMode::OneShotCli,
                supports_resume: true,
                supports_followup: false,
                supports_mcp: true,
                supports_tool_policy: false,
                supports_reasoning_effort: false,
                supports_compact: false,
                skill_delivery: SkillDeliveryMode::PromptIndexOnly,
                instructions_each_start: true,
                hooks: HookCapabilities {
                    pre_tool_use: false,
                    post_tool_use: false,
                    session_start: false,
                    pre_compact: false,
                    stop: false,
                },
            },
            models,
            slash_commands,
        })
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(scan_opencode_commands(cwd.as_deref()))
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let custom = req
            .binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && Path::new(s).is_file())
            .map(ToString::to_string);
        let Some(binary) = custom.or_else(|| find_binary("opencode")) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `opencode` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(OpenCodeSession {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
        })))
    }
}

/// 将结构化 `McpServerSpec` 列表转换为 OpenCode `opencode.json` 中的 `mcp` 字段映射。
fn build_opencode_mcp_map(servers: &[McpServerSpec]) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for srv in servers {
        match srv.transport {
            McpTransport::Stdio => {
                if let Some(cmd) = &srv.command {
                    let mut cmd_vec = vec![serde_json::Value::String(cmd.clone())];
                    for a in &srv.args {
                        cmd_vec.push(serde_json::Value::String(a.clone()));
                    }
                    let mut entry = serde_json::json!({
                        "type": "local",
                        "command": cmd_vec,
                        "enabled": true,
                    });
                    if !srv.env.is_empty() {
                        let mut env_obj = serde_json::Map::new();
                        for kv in &srv.env {
                            env_obj.insert(kv.key.clone(), serde_json::Value::String(kv.value.clone()));
                        }
                        entry["environment"] = serde_json::Value::Object(env_obj);
                    }
                    out.insert(srv.id.clone(), entry);
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                if let Some(url) = &srv.url {
                    let mut entry = serde_json::json!({
                        "type": "remote",
                        "url": url,
                        "enabled": true,
                    });
                    if !srv.headers.is_empty() {
                        let mut hdr_obj = serde_json::Map::new();
                        for kv in &srv.headers {
                            hdr_obj.insert(kv.key.clone(), serde_json::Value::String(kv.value.clone()));
                        }
                        entry["headers"] = serde_json::Value::Object(hdr_obj);
                    }
                    out.insert(srv.id.clone(), entry);
                }
            }
        }
    }
    serde_json::Value::Object(out)
}

fn read_opencode_models(bin: &str, env: &[EnvPair]) -> Vec<ModelDescriptor> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("models");
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.contains('/'))
        .map(|id| ModelDescriptor {
            id: id.to_string(),
            display_name: id.to_string(),
            context_window: 0,
            description: None,
            is_default: false,
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
        })
        .collect()
}

fn find_binary(name: &str) -> Option<String> {
    #[cfg(windows)]
    let out = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("where.exe")
            .arg(name)
            .creation_flags(0x0800_0000)
            .output()
            .ok()?
    };
    #[cfg(not(windows))]
    let out = std::process::Command::new("which").arg(name).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_version(bin: &str, env: &[EnvPair]) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--version");
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn scan_opencode_commands(cwd: Option<&str>) -> Vec<SlashCommandDescriptor> {
    let mut dirs: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push((Path::new(dir).join(".opencode").join("commands"), "project"));
    }
    if let Some(cfg_home) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".config"))
        })
    {
        dirs.push((cfg_home.join("opencode").join("commands"), "user"));
    }
    scan_markdown_command_dirs(&dirs)
}

fn scan_markdown_command_dirs(dirs: &[(PathBuf, &'static str)]) -> Vec<SlashCommandDescriptor> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (dir, source) in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::trim) else {
                continue;
            };
            if stem.is_empty() || !seen.insert(stem.to_ascii_lowercase()) {
                continue;
            }
            let raw = std::fs::read_to_string(&path).unwrap_or_default();
            let (desc, hint) = parse_command_frontmatter(&raw);
            out.push(SlashCommandDescriptor {
                name: stem.to_string(),
                description: desc,
                argument_hint: hint,
                kind: "command".to_string(),
                source: Some((*source).to_string()),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn parse_command_frontmatter(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            let mut desc = None;
            let mut hint = None;
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if val.is_empty() {
                        continue;
                    }
                    if key == "description" && desc.is_none() {
                        desc = Some(val.to_string());
                    } else if (key == "argument-hint" || key == "argument_hint") && hint.is_none() {
                        hint = Some(val.to_string());
                    }
                }
            }
            return (desc, hint);
        }
    }
    let first_non_empty = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|s| s.chars().take(120).collect());
    (first_non_empty, None)
}

pub struct OpenCodeRuntimePlugin {
    server: AdapterServer<OpenCodeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for OpenCodeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "opencode")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, OpenCodeRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}
