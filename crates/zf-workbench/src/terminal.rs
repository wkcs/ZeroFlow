//! 基于 `portable-pty` 的真伪终端（PTY）会话管理器（供本地桌面端与 SSH/WSL 远端 `zf serve` 共用）。

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};

use crate::state::{expand_tilde, WorkbenchBackend};

const MAX_BACKLOG_BYTES: usize = 128 * 1024;
const BASE64_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 编码字节流，避免 PTY 原始字节（如被分包截断的 UTF-8 中文）在 JSON 中损坏。
fn encode_b64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i] as u32;
        let b1 = if i + 1 < input.len() {
            input[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < input.len() {
            input[i + 2] as u32
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 63) as usize] as char);
        if i + 1 < input.len() {
            out.push(BASE64_TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(BASE64_TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// 打开或复用 PTY 终端会话的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PtyOpenResultDto {
    pub session_id: String,
    pub cwd: String,
    pub shell: String,
    pub already_existed: bool,
    pub backlog_b64: String,
}

/// 当前后端登记的 PTY 终端会话摘要（供客户端重连后枚举与恢复）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PtySessionSummaryDto {
    pub session_id: String,
    pub cwd: String,
    pub shell: String,
    pub alive: bool,
}

/// 通过事件总线流式推送给前端 xterm.js 的 PTY 字节帧。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PtyOutputEventDto {
    pub session_id: String,
    pub data_b64: String,
    pub exited: bool,
    pub exit_code: Option<i32>,
}

/// 单个真 PTY 会话状态。
pub struct TerminalSession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    pub cwd: PathBuf,
    pub shell: String,
    alive: Arc<AtomicBool>,
    backlog: Arc<StdMutex<VecDeque<u8>>>,
}

fn resolve_initial_cwd(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let candidate = if trimmed.is_empty() {
        std::env::current_dir().map_err(|e| format!("无法获取当前工作目录: {e}"))?
    } else {
        expand_tilde(trimmed)
    };
    if !candidate.exists() {
        return Err(format!("终端工作目录不存在：{}", candidate.display()));
    }
    if !candidate.is_dir() {
        return Err(format!("终端工作目录不是文件夹：{}", candidate.display()));
    }
    Ok(candidate.canonicalize().unwrap_or(candidate))
}

fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s
}

fn pick_default_shell() -> (String, Vec<String>) {
    #[cfg(unix)]
    {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && PathBuf::from(s).exists())
            .or_else(|| {
                ["/bin/zsh", "/bin/bash", "/bin/sh"]
                    .into_iter()
                    .find(|p| PathBuf::from(p).exists())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "/bin/sh".into());
        // 以登录交互模式启动，完整加载用户 .zshrc / .bash_profile / PATH / 别名与提示符
        (shell, vec!["-l".into()])
    }
    #[cfg(windows)]
    {
        if let Ok(pwsh) = std::env::var("ComSpec") {
            return (pwsh, vec![]);
        }
        ("cmd.exe".into(), vec![])
    }
}

impl WorkbenchBackend {
    /// 打开或幂等复用一个真 PTY 会话，返回近期回放缓冲（`backlog_b64`）。
    pub async fn svc_pty_open(
        &self,
        session_id: &str,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<PtyOpenResultDto, String> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Err("PTY session_id 不能为空".into());
        }
        let safe_cols = cols.max(10);
        let safe_rows = rows.max(2);

        // 若会话仍存活，直接 resize 并返回 backlog，支持标签切换/重连无损恢复
        if let Some(existing_arc) = {
            let map = self.terminals.lock().await;
            map.get(sid).cloned()
        } {
            let session = existing_arc.lock().await;
            if session.alive.load(Ordering::SeqCst) {
                let _ = session.master.resize(PtySize {
                    rows: safe_rows,
                    cols: safe_cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
                let backlog_bytes: Vec<u8> = session
                    .backlog
                    .lock()
                    .map(|q| q.iter().copied().collect())
                    .unwrap_or_default();
                return Ok(PtyOpenResultDto {
                    session_id: sid.to_string(),
                    cwd: display_path(&session.cwd),
                    shell: session.shell.clone(),
                    already_existed: true,
                    backlog_b64: encode_b64(&backlog_bytes),
                });
            }
            // 旧进程已退出，清理后重建
            drop(session);
            let mut map = self.terminals.lock().await;
            map.remove(sid);
        }

        let init_cwd = resolve_initial_cwd(cwd)?;
        let (shell_path, shell_args) = pick_default_shell();
        let shell_name = PathBuf::from(&shell_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| shell_path.clone());

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: safe_rows,
                cols: safe_cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("创建 PTY 失败: {e}"))?;

        let mut cmd = CommandBuilder::new(&shell_path);
        for arg in &shell_args {
            cmd.arg(arg);
        }
        cmd.cwd(&init_cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "ZeroFlow");
        if std::env::var("LANG").is_err() {
            cmd.env("LANG", "en_US.UTF-8");
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("启动登录 Shell ({shell_path}) 失败: {e}"))?;
        // 及时释放 slave 端，保证子进程退出后 reader 能正确收到 EOF
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("克隆 PTY 读取句柄失败: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("获取 PTY 写入句柄失败: {e}"))?;

        let alive = Arc::new(AtomicBool::new(true));
        let backlog = Arc::new(StdMutex::new(VecDeque::with_capacity(8192)));

        let session = TerminalSession {
            master: pair.master,
            writer,
            child,
            cwd: init_cwd.clone(),
            shell: shell_name.clone(),
            alive: Arc::clone(&alive),
            backlog: Arc::clone(&backlog),
        };
        let session_arc = Arc::new(tokio::sync::Mutex::new(session));
        {
            let mut map = self.terminals.lock().await;
            map.insert(sid.to_string(), Arc::clone(&session_arc));
        }

        let sid_owned = sid.to_string();
        let event_tx = self.event_tx.clone();
        let alive_reader = Arc::clone(&alive);
        let backlog_reader = Arc::clone(&backlog);
        let session_for_exit = Arc::clone(&session_arc);

        // 独立 OS 线程阻塞读取 PTY 字节流并推送至事件总线
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let slice = &buf[..n];
                        if let Ok(mut q) = backlog_reader.lock() {
                            for &b in slice {
                                if q.len() >= MAX_BACKLOG_BYTES {
                                    q.pop_front();
                                }
                                q.push_back(b);
                            }
                        }
                        let payload = PtyOutputEventDto {
                            session_id: sid_owned.clone(),
                            data_b64: encode_b64(slice),
                            exited: false,
                            exit_code: None,
                        };
                        if let Ok(val) = serde_json::to_value(payload) {
                            let _ = event_tx.send(crate::state::WorkbenchEvent {
                                event: "zeroflow://pty-output".into(),
                                payload: val,
                            });
                        }
                    }
                    Err(_) => break,
                }
            }

            alive_reader.store(false, Ordering::SeqCst);
            let exit_code = session_for_exit
                .try_lock()
                .ok()
                .and_then(|mut s| s.child.try_wait().ok().flatten())
                .map(|st| st.exit_code() as i32);

            let payload = PtyOutputEventDto {
                session_id: sid_owned,
                data_b64: String::new(),
                exited: true,
                exit_code,
            };
            if let Ok(val) = serde_json::to_value(payload) {
                let _ = event_tx.send(crate::state::WorkbenchEvent {
                    event: "zeroflow://pty-output".into(),
                    payload: val,
                });
            }
        });

        Ok(PtyOpenResultDto {
            session_id: sid.to_string(),
            cwd: display_path(&init_cwd),
            shell: shell_name,
            already_existed: false,
            backlog_b64: String::new(),
        })
    }

    /// 向真 PTY 会话写入原始按键/文本数据。
    pub async fn svc_pty_write(&self, session_id: &str, data: &str) -> Result<(), String> {
        let session_arc = {
            let map = self.terminals.lock().await;
            map.get(session_id.trim())
                .cloned()
                .ok_or_else(|| "PTY 会话不存在".to_string())?
        };
        let mut session = session_arc.lock().await;
        session
            .writer
            .write_all(data.as_bytes())
            .map_err(|e| format!("写入 PTY 失败: {e}"))?;
        session
            .writer
            .flush()
            .map_err(|e| format!("刷新 PTY 失败: {e}"))?;
        Ok(())
    }

    /// 同步 xterm.js 行列尺寸到底层 PTY。
    pub async fn svc_pty_resize(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), String> {
        let session_arc = {
            let map = self.terminals.lock().await;
            match map.get(session_id.trim()) {
                Some(s) => Arc::clone(s),
                None => return Ok(()),
            }
        };
        let session = session_arc.lock().await;
        if !session.alive.load(Ordering::SeqCst) {
            return Ok(());
        }
        session
            .master
            .resize(PtySize {
                rows: rows.max(2),
                cols: cols.max(10),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("调整 PTY 尺寸失败: {e}"))
    }

    /// 关闭真 PTY 会话并终止其子进程树。
    pub async fn svc_pty_close(&self, session_id: &str) -> Result<(), String> {
        let removed = {
            let mut map = self.terminals.lock().await;
            map.remove(session_id.trim())
        };
        if let Some(session_arc) = removed {
            let mut session = session_arc.lock().await;
            session.alive.store(false, Ordering::SeqCst);
            let _ = session.child.kill();
        }
        Ok(())
    }

    /// 枚举当前后端持有的 PTY 终端会话列表（按 session_id 升序排列）。
    pub async fn svc_pty_list(&self) -> Vec<PtySessionSummaryDto> {
        // 先克隆 Arc 并释放 map 锁，避免逐个加会话锁时长时间阻塞其他 PTY 操作
        let entries: Vec<(String, Arc<tokio::sync::Mutex<TerminalSession>>)> = {
            let map = self.terminals.lock().await;
            map.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (session_id, session_arc) in entries {
            let session = session_arc.lock().await;
            out.push(PtySessionSummaryDto {
                session_id,
                cwd: display_path(&session.cwd),
                shell: session.shell.clone(),
                alive: session.alive.load(Ordering::SeqCst),
            });
        }
        out.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        out
    }

    /// 统计当前工作目录位于指定 Worktree 目录（或其子目录）内的活跃内置终端数量。
    pub async fn count_terminals_for_worktree(&self, worktree_path: &Path) -> usize {
        let sessions: Vec<Arc<tokio::sync::Mutex<TerminalSession>>> = {
            let map = self.terminals.lock().await;
            map.values().cloned().collect()
        };
        let mut count = 0usize;
        for session_arc in sessions {
            let session = session_arc.lock().await;
            if session.alive.load(Ordering::SeqCst)
                && is_cwd_in_worktree(&session.cwd, worktree_path)
            {
                count += 1;
            }
        }
        count
    }

    /// 关闭所有工作目录位于指定 Worktree 目录（或其子目录）内的内置终端，解除目录句柄占用。
    pub async fn close_terminals_for_worktree(&self, worktree_path: &Path) -> usize {
        let entries: Vec<(String, Arc<tokio::sync::Mutex<TerminalSession>>)> = {
            let map = self.terminals.lock().await;
            map.iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut matched_ids = Vec::new();
        for (sid, session_arc) in entries {
            let session = session_arc.lock().await;
            if is_cwd_in_worktree(&session.cwd, worktree_path) {
                matched_ids.push(sid);
            }
        }
        if matched_ids.is_empty() {
            return 0;
        }
        let mut closed = 0usize;
        for sid in matched_ids {
            let removed = {
                let mut map = self.terminals.lock().await;
                map.remove(&sid)
            };
            if let Some(session_arc) = removed {
                let mut session = session_arc.lock().await;
                let was_alive = session.alive.swap(false, Ordering::SeqCst);
                let _ = session.child.kill();
                if was_alive {
                    closed += 1;
                }
            }
        }
        closed
    }
}

/// 判断终端工作目录 `cwd` 是否等于 `worktree_path` 或位于其子目录内。
fn is_cwd_in_worktree(cwd: &Path, worktree_path: &Path) -> bool {
    let c_key = crate::worktree::normalize_worktree_path_key(cwd);
    let w_key = crate::worktree::normalize_worktree_path_key(worktree_path);
    if c_key.is_empty() || w_key.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        let c = c_key.replace('\\', "/").to_ascii_lowercase();
        let w = w_key.replace('\\', "/").to_ascii_lowercase();
        c == w || c.starts_with(&format!("{w}/"))
    }
    #[cfg(not(windows))]
    {
        c_key == w_key || c_key.starts_with(&format!("{w_key}/"))
    }
}
