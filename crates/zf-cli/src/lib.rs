use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use serde::Serialize;

pub mod bot_cli;
pub mod hook;
pub mod mcp;
pub mod wf;

/// 全局输出格式（默认 json 便于机器与 AI 解析，text 便于人类阅读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliOutputFormat {
    Json,
    Text,
}

/// 经规范化拆解后的 `zf plugin cmd` 入参结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedPluginCmdInput {
    pub args: Vec<String>,
    pub plugins_dir: Option<PathBuf>,
    pub flow_id: Option<String>,
    pub workspace_id: Option<String>,
    pub output_format: CliOutputFormat,
}

/// 解析 `--format` / `-f` / `--output` 的取值。
pub fn parse_cli_output_format_value(raw: &str) -> Result<CliOutputFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "json" => Ok(CliOutputFormat::Json),
        "text" => Ok(CliOutputFormat::Text),
        other => bail!("未知的输出格式 `{other}`（仅支持 json 或 text）"),
    }
}

/// 从 `trailing_var_arg` 捕获的原始参数中提取 `--` 之前的已知 CLI 选项。
///
/// 约定：
/// - 仅扫描位于 `--` 之前的 `raw_args[..scan_end]`，`--` 之后的全部参数原样透传给插件；
/// - 若已知选项（`--format`/`-f`/`--output`/`--plugins-dir`/`--flow-id`/`--workspace-id`）
///   位于 `--` 之前末尾缺少参数值或 `=` 后为空，返回明确中文错误，绝不静默透传；
/// - 重复出现的已知选项统一采用后者覆盖前者（last-wins），保证前置与后置语义完全对称。
pub fn normalize_plugin_cmd_args_with_after_dd(
    raw_args: &[String],
    after_dd_len: usize,
    explicit_plugins_dir: &Option<PathBuf>,
    explicit_flow_id: &Option<String>,
    explicit_workspace_id: &Option<String>,
    initial_format: CliOutputFormat,
) -> Result<NormalizedPluginCmdInput> {
    let scan_end = raw_args.len().saturating_sub(after_dd_len);

    let mut clean_args = Vec::with_capacity(raw_args.len());
    let mut plugins_dir = explicit_plugins_dir.clone();
    let mut flow_id = explicit_flow_id.clone();
    let mut workspace_id = explicit_workspace_id.clone();
    let mut output_format = initial_format;

    let mut i = 0;
    while i < scan_end {
        let token = &raw_args[i];
        if let Some(val) = token.strip_prefix("--plugins-dir=") {
            if val.trim().is_empty() {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            plugins_dir = Some(PathBuf::from(val));
            i += 1;
            continue;
        }
        if token == "--plugins-dir" {
            if i + 1 >= scan_end {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            plugins_dir = Some(PathBuf::from(val));
            i += 2;
            continue;
        }
        if let Some(val) = token.strip_prefix("--flow-id=") {
            if val.trim().is_empty() {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            flow_id = Some(val.to_string());
            i += 1;
            continue;
        }
        if token == "--flow-id" {
            if i + 1 >= scan_end {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            flow_id = Some(val.clone());
            i += 2;
            continue;
        }
        if let Some(val) = token.strip_prefix("--workspace-id=") {
            if val.trim().is_empty() {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            workspace_id = Some(val.to_string());
            i += 1;
            continue;
        }
        if token == "--workspace-id" {
            if i + 1 >= scan_end {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            workspace_id = Some(val.clone());
            i += 2;
            continue;
        }
        if let Some((flag_name, val)) = token
            .strip_prefix("--format=")
            .map(|v| ("--format", v))
            .or_else(|| token.strip_prefix("-f=").map(|v| ("-f", v)))
            .or_else(|| token.strip_prefix("--output=").map(|v| ("--output", v)))
        {
            if val.trim().is_empty() {
                bail!("选项 `{flag_name}` 缺少参数值");
            }
            output_format = parse_cli_output_format_value(val)?;
            i += 1;
            continue;
        }
        if token == "--format" || token == "-f" || token == "--output" {
            if i + 1 >= scan_end {
                bail!("选项 `{token}` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `{token}` 缺少参数值");
            }
            output_format = parse_cli_output_format_value(val)?;
            i += 2;
            continue;
        }
        clean_args.push(token.clone());
        i += 1;
    }
    clean_args.extend_from_slice(&raw_args[scan_end..]);

    Ok(NormalizedPluginCmdInput {
        args: clean_args,
        plugins_dir,
        flow_id,
        workspace_id,
        output_format,
    })
}

/// 结合进程 `std::env::args()` 计算 `--` 边界并规范化 `zf plugin cmd` 入参。
pub fn normalize_plugin_cmd_args(
    raw_args: &[String],
    explicit_plugins_dir: &Option<PathBuf>,
    explicit_flow_id: &Option<String>,
    explicit_workspace_id: &Option<String>,
    initial_format: CliOutputFormat,
) -> Result<NormalizedPluginCmdInput> {
    let argv: Vec<String> = std::env::args().collect();
    let after_dd_len = argv
        .iter()
        .position(|a| a == "--")
        .map(|idx| argv.len().saturating_sub(idx + 1))
        .unwrap_or(0);
    normalize_plugin_cmd_args_with_after_dd(
        raw_args,
        after_dd_len,
        explicit_plugins_dir,
        explicit_flow_id,
        explicit_workspace_id,
        initial_format,
    )
}

/// 检测目录是否真实可写（创建并立即删除探针文件），仅用于非只读命令的密钥库落盘判定。
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(
        ".zf-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// `zf plugin` CLI 挂载 `Store` 与 `SecretVault` 的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCliStoragePaths {
    pub db_path: PathBuf,
    pub secrets_dir: PathBuf,
}

/// 按命令读写语义解析 `zf plugin` CLI 的 `Store` 与 `SecretVault` 路径：
/// - 只读子命令（`list`/`ext`/`mode`/`verify-lock`）绝不在上层目录创建 `secrets/` 或写入探测文件：
///   仅当 `parent/desktop.db` 或 `parent/secrets` 已存在时只读复用，否则回落到随进程清理的 `rt_tmp`；
/// - 写/执行子命令（如 `cmd`/`add` 等）：若 `parent/secrets` 已存在且可写则复用；否则仅当
///   `parent/desktop.db` 已存在（确为真实 `$ZEROFLOW_HOME`）时按需创建 `parent/secrets`；
///   其余情形统一回落至 `rt_tmp`，保持 `Store` 与 `SecretVault` 生命周期一致。
pub fn resolve_plugin_cli_storage_paths(
    plugins_dir: &Path,
    rt_tmp: &Path,
    readonly: bool,
) -> PluginCliStoragePaths {
    let parent_dir = plugins_dir.parent().filter(|p| !p.as_os_str().is_empty());
    let existing_parent_db = parent_dir
        .map(|p| p.join("desktop.db"))
        .filter(|p| p.is_file());
    let existing_parent_secrets = parent_dir
        .map(|p| p.join("secrets"))
        .filter(|p| p.is_dir());

    let db_path = existing_parent_db
        .clone()
        .unwrap_or_else(|| rt_tmp.join("cli-plugin.db"));

    let secrets_dir = if readonly {
        existing_parent_secrets.unwrap_or_else(|| rt_tmp.join("secrets"))
    } else if let Some(existing_dir) = existing_parent_secrets {
        if is_dir_writable(&existing_dir) {
            existing_dir
        } else {
            let fallback = rt_tmp.join("secrets");
            let _ = std::fs::create_dir_all(&fallback);
            fallback
        }
    } else if existing_parent_db.is_some() {
        parent_dir
            .map(|p| p.join("secrets"))
            .filter(|dir| std::fs::create_dir_all(dir).is_ok() && is_dir_writable(dir))
            .unwrap_or_else(|| {
                let fallback = rt_tmp.join("secrets");
                let _ = std::fs::create_dir_all(&fallback);
                fallback
            })
    } else {
        let fallback = rt_tmp.join("secrets");
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    };

    PluginCliStoragePaths {
        db_path,
        secrets_dir,
    }
}

/// `zf plugin init` 支持的插件脚手架语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginInitLang {
    Js,
    Ts,
    Rust,
}

impl PluginInitLang {
    /// 返回小写语言标识字符串（`js` / `ts` / `rust`）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Js => "js",
            Self::Ts => "ts",
            Self::Rust => "rust",
        }
    }
}

/// 经严格校验并派生目录与标识符后的插件名称信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPluginName {
    pub name: String,
    pub dir_slug: String,
    pub rust_crate_name: String,
}

/// `zf plugin init` 脚手架生成结果。
#[derive(Debug, Clone, Serialize)]
pub struct PluginInitResult {
    pub ok: bool,
    pub name: String,
    pub dir_slug: String,
    pub lang: &'static str,
    pub with_ui: bool,
    pub dir: String,
    pub files: Vec<String>,
}

/// 宿主持有的 3 个核心静态插件名称（严禁被新插件覆盖或冒用）。
const PROTECTED_CORE_PLUGIN_NAMES: &[&str] = &[
    "zf.hook.builtin",
    "zf.vcs.git",
    "zf.checker.builtin",
];

/// 目录指纹计算时跳过的构建缓存与版本控制目录名。
const FINGERPRINT_SKIP_DIRS: &[&str] = &[".git", "node_modules", "target"];

/// 目录指纹计算时直接参与全字节哈希的单文件上限（16 MiB）。
const MAX_FINGERPRINT_FULL_HASH_BYTES: u64 = 16 * 1024 * 1024;

/// 校验单个插件名称分段（用于裸包名、`@scope` 与 `/pkg`）。
fn is_valid_plugin_segment(seg: &str, max_len: usize) -> bool {
    if seg.is_empty() || seg.len() > max_len || seg == "." || seg == ".." || seg.contains("..") {
        return false;
    }
    let bytes = seg.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    seg.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// 严格校验插件名称并派生安全的目录 `dir_slug` 与 Rust crate 名。
///
/// 支持 `my-plugin` 或 `@scope/my-plugin` 两种合法形态；
/// 拒绝空白、控制字符、`..`、反斜杠、多级 `/` 越界路径与 3 个核心静态插件保留名。
pub fn validate_and_derive_plugin_name(raw: &str) -> Result<ValidatedPluginName> {
    if raw.is_empty() {
        bail!("插件名称不能为空");
    }
    if raw.len() > 128 {
        bail!("插件名称长度超过上限（最多 128 字符）");
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | ':' | '\0'))
    {
        bail!("插件名称 `{raw}` 包含非法空白、控制字符或路径分隔符");
    }
    if raw.contains("..") {
        bail!("插件名称 `{raw}` 禁止包含 `..` 路径穿越片段");
    }
    let lower = raw.to_ascii_lowercase();
    if PROTECTED_CORE_PLUGIN_NAMES.iter().any(|&p| p == lower) {
        bail!("插件名称 `{raw}` 为 ZeroFlow 系统核心静态插件保留名，禁止创建同名插件");
    }

    if let Some(rest) = raw.strip_prefix('@') {
        let Some((scope, pkg)) = rest.split_once('/') else {
            bail!("带作用域的插件名称 `{raw}` 必须符合 `@scope/name` 格式");
        };
        if pkg.contains('/') || pkg.contains('@') || scope.contains('@') {
            bail!("插件名称 `{raw}` 包含多余的 `/` 或 `@` 分隔符");
        }
        if !is_valid_plugin_segment(scope, 64) || !is_valid_plugin_segment(pkg, 64) {
            bail!(
                "插件名称 `{raw}` 的作用域或包名非法（仅允许 ASCII 字母数字及 `.` `_` `-`，且首尾须为字母数字）"
            );
        }
    } else {
        if raw.contains('/') || raw.contains('@') {
            bail!("普通插件名称 `{raw}` 不得包含 `/` 或 `@`（如需作用域请使用 `@scope/name`）");
        }
        if !is_valid_plugin_segment(raw, 128) {
            bail!(
                "插件名称 `{raw}` 非法（仅允许 ASCII 字母数字及 `.` `_` `-`，且首尾须为字母数字）"
            );
        }
    }

    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let dir_slug = slug.trim_matches('-').to_string();
    if dir_slug.is_empty() || dir_slug == "." || dir_slug == ".." {
        bail!("无法从插件名称 `{raw}` 派生合法目录名");
    }
    if dir_slug.len() > 64 {
        bail!(
            "从插件名称 `{raw}` 派生的目录名长度（{} 字符）超过上限（最多 64 字符）",
            dir_slug.len()
        );
    }

    let raw_crate = dir_slug.replace('-', "_");
    let rust_crate_name = if raw_crate
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_digit())
    {
        format!("zf_{raw_crate}")
    } else {
        raw_crate
    };

    Ok(ValidatedPluginName {
        name: raw.to_string(),
        dir_slug,
        rust_crate_name,
    })
}

/// 生成符合 ZeroFlow L2 隔离微前端安全规范的 `ui/dist/index.html`。
/// 零外链依赖，全量复用 `--zf-*` 主题令牌自适应亮/暗双模式，严禁访问宿主全局对象。
fn render_l2_ui_index_html(plugin_name: &str) -> String {
    let escaped_title = plugin_name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        r#"<!doctype html>
<html lang="zh-Hans">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>{escaped_title} — ZeroFlow 插件面板</title>
  <style>
    :root {{
      color-scheme: light dark;
    }}
    * {{
      box-sizing: border-box;
    }}
    body {{
      margin: 0;
      padding: var(--zf-card-pad, 16px);
      font-family: var(--zf-font-sans, system-ui, -apple-system, sans-serif);
      font-size: var(--zf-text-sm, 13px);
      line-height: 1.5;
      background: var(--zf-bg-canvas, Canvas);
      color: var(--zf-text-primary, CanvasText);
    }}
    .card {{
      display: flex;
      flex-direction: column;
      gap: var(--zf-space-3, 12px);
      padding: var(--zf-card-pad, 16px);
      border-radius: var(--zf-radius-lg, 12px);
      background: var(--zf-bg-surface, Canvas);
      border: 1px solid var(--zf-border-subtle, GrayText);
    }}
    .header {{
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: var(--zf-space-2, 8px);
    }}
    h1 {{
      margin: 0;
      font-size: var(--zf-text-md, 15px);
      font-weight: 600;
    }}
    .pill {{
      padding: 2px 8px;
      border-radius: var(--zf-radius-sm, 6px);
      font-size: var(--zf-text-xs, 12px);
      font-weight: 500;
      background: var(--zf-accent-soft, ButtonFace);
      color: var(--zf-accent, ButtonText);
      border: 1px solid var(--zf-accent-border, GrayText);
    }}
    .desc {{
      margin: 0;
      font-size: var(--zf-text-xs, 12px);
      color: var(--zf-text-muted, GrayText);
    }}
    .toolbar {{
      display: flex;
      flex-wrap: wrap;
      gap: var(--zf-space-2, 8px);
    }}
    button {{
      cursor: pointer;
      padding: 6px 12px;
      border-radius: var(--zf-radius-md, 8px);
      font-size: var(--zf-text-xs, 12px);
      font-weight: 500;
      border: 1px solid var(--zf-border-default, GrayText);
      background: var(--zf-bg-elevated, ButtonFace);
      color: var(--zf-text-primary, ButtonText);
      transition: background-color 140ms ease, border-color 140ms ease;
    }}
    button.primary {{
      background: var(--zf-accent, Highlight);
      color: var(--zf-accent-fg, HighlightText);
      border-color: var(--zf-accent, Highlight);
    }}
    button:focus-visible {{
      outline: 2px solid var(--zf-focus-ring, Highlight);
      outline-offset: 1px;
    }}
    pre {{
      margin: 0;
      padding: var(--zf-space-3, 12px);
      border-radius: var(--zf-radius-md, 8px);
      background: var(--zf-bg-inset, Canvas);
      border: 1px solid var(--zf-border-subtle, GrayText);
      font-family: var(--zf-font-mono, ui-monospace, monospace);
      font-size: var(--zf-text-xs, 12px);
      overflow: auto;
      white-space: pre-wrap;
      word-break: break-word;
    }}
  </style>
</head>
<body>
  <main class="card">
    <div class="header">
      <h1 id="panel-title">{escaped_title}</h1>
      <span id="theme-pill" class="pill">等待握手…</span>
    </div>
    <p class="desc">本面板运行在受控隔离沙箱中，自动响应 ZeroFlow 亮/暗模式与 --zf-* 设计令牌。</p>
    <div class="toolbar">
      <button id="btn-ping" class="primary" type="button">触发插件动作</button>
      <button id="btn-inc" type="button">计数 +1</button>
      <button id="btn-config" type="button">读取脱敏配置</button>
      <button id="btn-toast" type="button">发送提示</button>
    </div>
    <pre id="output">等待宿主下发 zf:init 握手…</pre>
  </main>

  <script>
    (() => {{
      const CHANNEL = "zeroflow-plugin-ui";
      let hostSource = null;
      let sessionNonce = "";
      let readyAckSent = false;
      let reqSeq = 0;
      const pending = new Map();

      const outputEl = document.getElementById("output");
      const themePillEl = document.getElementById("theme-pill");
      const titleEl = document.getElementById("panel-title");

      function applyTheme(themePayload) {{
        if (!themePayload || typeof themePayload !== "object") return;
        const root = document.documentElement;
        if (typeof themePayload.mode === "string") {{
          root.dataset.mode = themePayload.mode;
          themePillEl.textContent = themePayload.mode === "dark" ? "暗色模式" : "亮色模式";
        }}
        if (typeof themePayload.theme === "string") {{
          root.dataset.theme = themePayload.theme;
        }}
        if (typeof themePayload.density === "string") {{
          root.dataset.density = themePayload.density;
        }}
        const tokens = themePayload.tokens;
        if (tokens && typeof tokens === "object") {{
          for (const [key, value] of Object.entries(tokens)) {{
            if (key.startsWith("--zf-") && typeof value === "string") {{
              root.style.setProperty(key, value);
            }}
          }}
        }}
      }}

      function sendToHost(message) {{
        if (!hostSource || typeof hostSource.postMessage !== "function" || !sessionNonce) {{
          throw new Error("尚未完成宿主安全握手");
        }}
        hostSource.postMessage(
          Object.assign({{ channel: CHANNEL, nonce: sessionNonce }}, message),
          "*",
        );
      }}

      function callRpc(type, extra) {{
        return new Promise((resolve, reject) => {{
          const requestId = `req-${{Date.now()}}-${{++reqSeq}}`;
          pending.set(requestId, {{ resolve, reject }});
          try {{
            sendToHost(Object.assign({{ type, requestId }}, extra || {{}}));
          }} catch (err) {{
            pending.delete(requestId);
            reject(err);
          }}
        }});
      }}

      window.addEventListener("message", (ev) => {{
        const msg = ev.data;
        if (!msg || typeof msg !== "object" || msg.channel !== CHANNEL) return;

        if (msg.type === "zf:init" && typeof msg.nonce === "string" && msg.nonce.length > 0) {{
          if (hostSource && ev.source !== hostSource) return;
          hostSource = ev.source;
          sessionNonce = msg.nonce;
          if (typeof msg.pluginName === "string") {{
            titleEl.textContent = msg.pluginName;
          }}
          applyTheme(msg.theme);
          if (!readyAckSent) {{
            readyAckSent = true;
            outputEl.textContent = JSON.stringify(
              {{
                status: "connected",
                pluginName: msg.pluginName,
                slotId: msg.slotId,
                context: msg.context ?? {{}},
              }},
              null,
              2,
            );
            sendToHost({{ type: "zf:ready" }});
          }}
          return;
        }}

        if (!hostSource || ev.source !== hostSource || !sessionNonce || msg.nonce !== sessionNonce) return;

        if (msg.type === "zf:theme") {{
          applyTheme(msg.theme);
          return;
        }}

        if (msg.type === "zf:context") {{
          outputEl.textContent = JSON.stringify(
            {{ event: "zf:context", context: msg.context ?? {{}} }},
            null,
            2,
          );
          return;
        }}

        if (msg.type === "zf:response" && typeof msg.requestId === "string") {{
          const entry = pending.get(msg.requestId);
          if (!entry) return;
          pending.delete(msg.requestId);
          if (msg.ok) {{
            entry.resolve(msg.result);
          }} else {{
            entry.reject(new Error(String(msg.error ?? "插件 RPC 调用失败")));
          }}
        }}
      }});

      document.getElementById("btn-ping").addEventListener("click", async () => {{
        try {{
          const res = await callRpc("zf:action", {{
            actionId: "ping",
            payload: {{ source: "l2-panel" }},
          }});
          outputEl.textContent = JSON.stringify(res, null, 2);
        }} catch (err) {{
          outputEl.textContent = `执行动作失败：${{String(err)}}`;
        }}
      }});

      document.getElementById("btn-inc").addEventListener("click", async () => {{
        try {{
          const res = await callRpc("zf:action", {{
            actionId: "increment",
            payload: {{ delta: 1 }},
          }});
          outputEl.textContent = JSON.stringify(res, null, 2);
        }} catch (err) {{
          outputEl.textContent = `执行计数失败：${{String(err)}}`;
        }}
      }});

      document.getElementById("btn-config").addEventListener("click", async () => {{
        try {{
          const cfg = await callRpc("zf:get-config");
          outputEl.textContent = JSON.stringify(cfg, null, 2);
        }} catch (err) {{
          outputEl.textContent = `读取配置失败：${{String(err)}}`;
        }}
      }});

      document.getElementById("btn-toast").addEventListener("click", () => {{
        try {{
          sendToHost({{
            type: "zf:toast",
            level: "ok",
            message: "插件 L2 隔离面板通信正常",
          }});
        }} catch (err) {{
          outputEl.textContent = `发送提示失败：${{String(err)}}`;
        }}
      }});
    }})();
  </script>
</body>
</html>
"#
    )
}

/// 生成免构建 ESM JS 插件入口 `index.mjs`。
fn render_js_plugin_entry(validated: &ValidatedPluginName, with_ui: bool) -> String {
    let name_lit = serde_json::to_string(&validated.name).unwrap_or_else(|_| "\"plugin\"".into());
    let cmd_lit = serde_json::to_string(&format!("/{}", validated.dir_slug))
        .unwrap_or_else(|_| "\"/plugin\"".into());
    let ui_block = if with_ui {
        format!(
            r#"
  // L1 声明式侧边栏插槽（零 XSS，100% 复用 ZeroFlow 原生组件与主题令牌）
  ctx.uiSlot(
    "overview",
    {{
      kind: "sidebar",
      layer: "declarative",
      title: `${{{name_lit}}} 概览`,
      icon: "sparkles",
      order: 10,
    }},
    {{
      async render(uiCtx) {{
        const cfg = ctx.config();
        return {{
          title: {name_lit},
          subtitle: "L1 声明式概览面板",
          badge: {{ text: "已激活", tone: "ok" }},
          summary: "无需手写 CSS，自动适配 ZeroFlow 亮/暗双模式与紧凑密度。",
          blocks: [
            {{
              type: "metrics",
              items: [
                {{ label: "交互次数", value: String(actionCount), tone: "accent" }},
                {{ label: "当前前缀", value: String(cfg.greeting_prefix ?? "你好"), tone: "info" }},
              ],
            }},
            {{
              type: "kv",
              title: "当前上下文",
              items: [
                {{ label: "工作空间", value: String(uiCtx.workspace_id ?? "全局"), mono: true }},
                {{ label: "工作流", value: String(uiCtx.flow_id ?? "未绑定"), mono: true }},
              ],
            }},
            {{
              type: "actions",
              items: [
                {{
                  action_id: "increment",
                  label: "计数 +1",
                  variant: "primary",
                  payload: {{ delta: 1 }},
                }},
                {{
                  action_id: "refresh",
                  label: "刷新状态",
                  variant: "secondary",
                }},
              ],
            }},
          ],
        }};
      }},
      async onAction(actionId, payload) {{
        if (actionId === "increment") {{
          actionCount += Number(payload?.delta ?? 1);
          return {{ ok: true, actionId, actionCount }};
        }}
        if (actionId === "refresh") {{
          return {{ ok: true, actionId, actionCount }};
        }}
        return {{ ok: false, error: `未知动作: ${{actionId}}` }};
      }},
    }},
  );

  // L2 隔离 iframe 微前端抽屉标签页（入口路径严格位于 ui/ 目录内）
  ctx.uiSlot(
    "workbench",
    {{
      kind: "drawer-tab",
      layer: "iframe",
      title: `${{{name_lit}}} 交互面板`,
      icon: "panel-right",
      entry: "ui/dist/index.html",
      order: 20,
    }},
    {{
      async onAction(actionId, payload, uiCtx) {{
        if (actionId === "increment") {{
          actionCount += Number(payload?.delta ?? 1);
          return {{ ok: true, layer: "iframe", actionId, actionCount }};
        }}
        if (actionId === "ping") {{
          return {{
            ok: true,
            layer: "iframe",
            plugin: {name_lit},
            actionCount,
            workspace_id: uiCtx?.workspace_id ?? null,
          }};
        }}
        return {{ ok: false, error: `未知动作: ${{actionId}}` }};
      }},
    }},
  );
"#
        )
    } else {
        String::new()
    };

    format!(
        r#"// ZeroFlow 免构建 ESM 插件入口（由 `zf plugin init` 自动生成）
import {{ defineZeroFlowPlugin }} from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin(async (ctx) => {{
  let actionCount = 0;

  // 1. 注册自定义工具（自动命名空间化为 `<plugin_slug>__greet`）
  ctx.tool(
    "greet",
    {{
      description: "返回插件配置问候语与运行状态",
      inputSchema: {{
        type: "object",
        properties: {{
          target: {{ type: "string", description: "问候对象名称" }},
        }},
      }},
    }},
    async (args, execCtx) => {{
      const cfg = ctx.config();
      const prefix = String(cfg.greeting_prefix ?? "你好");
      const target = String(args?.target ?? "ZeroFlow");
      return {{
        ok: true,
        plugin: {name_lit},
        message: `${{prefix}}，${{target}}`,
        actionCount,
        workspace_id: execCtx?.workspace_id ?? null,
      }};
    }},
  );

  // 2. 注册斜杠命令（可在终端使用 `zf plugin cmd` 或桌面端聊天直接触发）
  ctx.command(
    {cmd_lit},
    {{
      description: "执行插件快速自检并记录最近一次输入参数",
      argumentHint: "[参数]",
    }},
    async (args, cmdCtx) => {{
      const input = String(args ?? "").trim() || "ready";
      await ctx.storage.set("last_command_input", {{
        input,
        source: cmdCtx?.source ?? "cli",
      }});
      const saved = await ctx.storage.get("last_command_input");
      return `[${{{name_lit}}}] 命令已执行: ${{saved?.input ?? input}} (来源: ${{saved?.source ?? "cli"}})`;
    }},
  );

  // 3. 注册设置表单 Schema（敏感字段标注 `x-secret: true`，由宿主 SecretVault 加密托管）
  ctx.settingsSchema({{
    type: "object",
    properties: {{
      greeting_prefix: {{
        type: "string",
        title: "问候前缀",
        default: "你好",
      }},
      api_token: {{
        type: "string",
        title: "访问令牌",
        description: "安全存储于宿主 SecretVault，绝不以明文落盘或回传",
        "x-secret": true,
      }},
    }},
  }});

  ctx.onConfigChange((nextConfig) => {{
    ctx.log("info", `配置已热更新，问候前缀=${{String(nextConfig.greeting_prefix ?? "你好")}}`);
  }});
{ui_block}}});
"#
    )
}

/// 生成 Node 22+ 原生 strip-types 兼容的免构建 TypeScript 插件入口 `index.ts`。
fn render_ts_plugin_entry(validated: &ValidatedPluginName, with_ui: bool) -> String {
    let name_lit = serde_json::to_string(&validated.name).unwrap_or_else(|_| "\"plugin\"".into());
    let cmd_lit = serde_json::to_string(&format!("/{}", validated.dir_slug))
        .unwrap_or_else(|_| "\"/plugin\"".into());
    let ui_block = if with_ui {
        format!(
            r#"
  // L1 声明式侧边栏插槽（零 XSS，100% 复用 ZeroFlow 原生组件与主题令牌）
  ctx.uiSlot(
    "overview",
    {{
      kind: "sidebar",
      layer: "declarative",
      title: `${{{name_lit}}} 概览`,
      icon: "sparkles",
      order: 10,
    }},
    {{
      async render(uiCtx: Record<string, unknown>) {{
        const cfg = ctx.config() as PluginSettings;
        return {{
          title: {name_lit},
          subtitle: "L1 声明式概览面板 (TypeScript)",
          badge: {{ text: "已激活", tone: "ok" }},
          summary: "基于 Node 22+ 原生 strip-types 免构建运行，自动适配亮/暗双模式。",
          blocks: [
            {{
              type: "metrics",
              items: [
                {{ label: "交互次数", value: String(actionCount), tone: "accent" }},
                {{ label: "当前前缀", value: String(cfg.greeting_prefix ?? "你好"), tone: "info" }},
              ],
            }},
            {{
              type: "kv",
              title: "当前上下文",
              items: [
                {{ label: "工作空间", value: String(uiCtx.workspace_id ?? "全局"), mono: true }},
                {{ label: "工作流", value: String(uiCtx.flow_id ?? "未绑定"), mono: true }},
              ],
            }},
            {{
              type: "actions",
              items: [
                {{
                  action_id: "increment",
                  label: "计数 +1",
                  variant: "primary",
                  payload: {{ delta: 1 }},
                }},
                {{
                  action_id: "refresh",
                  label: "刷新状态",
                  variant: "secondary",
                }},
              ],
            }},
          ],
        }};
      }},
      async onAction(actionId: string, payload: Record<string, unknown>) {{
        if (actionId === "increment") {{
          actionCount += Number(payload?.delta ?? 1);
          return {{ ok: true, actionId, actionCount }};
        }}
        if (actionId === "refresh") {{
          return {{ ok: true, actionId, actionCount }};
        }}
        return {{ ok: false, error: `未知动作: ${{actionId}}` }};
      }},
    }},
  );

  // L2 隔离 iframe 微前端抽屉标签页（入口路径严格位于 ui/ 目录内）
  ctx.uiSlot(
    "workbench",
    {{
      kind: "drawer-tab",
      layer: "iframe",
      title: `${{{name_lit}}} 交互面板`,
      icon: "panel-right",
      entry: "ui/dist/index.html",
      order: 20,
    }},
    {{
      async onAction(
        actionId: string,
        payload: Record<string, unknown>,
        uiCtx: Record<string, unknown>,
      ) {{
        if (actionId === "increment") {{
          actionCount += Number(payload?.delta ?? 1);
          return {{ ok: true, layer: "iframe", actionId, actionCount }};
        }}
        if (actionId === "ping") {{
          return {{
            ok: true,
            layer: "iframe",
            plugin: {name_lit},
            actionCount,
            workspace_id: uiCtx?.workspace_id ?? null,
          }};
        }}
        return {{ ok: false, error: `未知动作: ${{actionId}}` }};
      }},
    }},
  );
"#
        )
    } else {
        String::new()
    };

    format!(
        r#"// ZeroFlow 免构建 TypeScript 插件入口（兼容 Node 22+ 原生 --experimental-strip-types）
import {{ defineZeroFlowPlugin }} from "@zeroflow/plugin-sdk";

interface PluginSettings {{
  greeting_prefix?: string;
}}

interface GreetArgs {{
  target?: string;
}}

export default defineZeroFlowPlugin(async (ctx: any) => {{
  let actionCount: number = 0;

  // 1. 注册自定义工具
  ctx.tool(
    "greet",
    {{
      description: "返回插件配置问候语与运行状态",
      inputSchema: {{
        type: "object",
        properties: {{
          target: {{ type: "string", description: "问候对象名称" }},
        }},
      }},
    }},
    async (args: GreetArgs, execCtx: Record<string, unknown>) => {{
      const cfg = ctx.config() as PluginSettings;
      const prefix: string = String(cfg.greeting_prefix ?? "你好");
      const target: string = String(args?.target ?? "ZeroFlow");
      return {{
        ok: true,
        plugin: {name_lit},
        message: `${{prefix}}，${{target}}`,
        actionCount,
        workspace_id: execCtx?.workspace_id ?? null,
      }};
    }},
  );

  // 2. 注册斜杠命令
  ctx.command(
    {cmd_lit},
    {{
      description: "执行插件快速自检并记录最近一次输入参数",
      argumentHint: "[参数]",
    }},
    async (args: string, cmdCtx: Record<string, unknown>) => {{
      const input: string = String(args ?? "").trim() || "ready";
      await ctx.storage.set("last_command_input", {{
        input,
        source: String(cmdCtx?.source ?? "cli"),
      }});
      const saved = (await ctx.storage.get("last_command_input")) as
        | {{ input?: string; source?: string }}
        | null;
      return `[${{{name_lit}}}] 命令已执行: ${{saved?.input ?? input}} (来源: ${{saved?.source ?? "cli"}})`;
    }},
  );

  // 3. 注册设置表单 Schema（敏感字段标注 `x-secret: true`）
  ctx.settingsSchema({{
    type: "object",
    properties: {{
      greeting_prefix: {{
        type: "string",
        title: "问候前缀",
        default: "你好",
      }},
      api_token: {{
        type: "string",
        title: "访问令牌",
        description: "安全存储于宿主 SecretVault，绝不以明文落盘或回传",
        "x-secret": true,
      }},
    }},
  }});

  ctx.onConfigChange((nextConfig: PluginSettings) => {{
    ctx.log("info", `配置已热更新，问候前缀=${{String(nextConfig.greeting_prefix ?? "你好")}}`);
  }});
{ui_block}}});
"#
    )
}

/// 生成 Rust 原生插件最小骨架（`zpf.toml`、`Cargo.toml`、`src/lib.rs`）。
fn render_rust_plugin_files(validated: &ValidatedPluginName, with_ui: bool) -> (String, String, String) {
    let target = zf_host::host_target_triple();
    let lib_ext = if cfg!(target_os = "macos") {
        "dylib"
    } else if cfg!(target_os = "windows") {
        "dll"
    } else {
        "so"
    };
    let lib_prefix = if cfg!(target_os = "windows") { "" } else { "lib" };
    let artifact_rel = format!("lib/{lib_prefix}{}.{lib_ext}", validated.rust_crate_name);
    let ui_provides = if with_ui {
        "\n[[provides]]\ninterface = \"zeroflow.ui/ui-provider@1.0.0\"\n"
    } else {
        ""
    };

    let zpf_toml = format!(
        r#"schema = 2

[plugin]
name = {name:?}
version = "0.1.0"
origin = {origin:?}
description = {desc:?}

[runtime]
loader = "native"

[runtime.native.targets]
{target:?} = {artifact_rel:?}

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
{ui_provides}
[[requires]]
interface = "zeroflow.host/host-api@^1.0"
"#,
        name = validated.name,
        origin = format!("local:{}", validated.dir_slug),
        desc = format!("ZeroFlow Rust 原生插件：{}", validated.name),
    );

    let cargo_toml = format!(
        r#"[package]
name = {crate_name:?}
version = "0.1.0"
edition = "2021"
description = {desc:?}

[lib]
crate-type = ["cdylib", "rlib"]

# 开发接入 ZeroFlow 契约与 ZPF SDK 时，请根据本机或远端仓库位置取消注释并填写依赖：
# [dependencies]
# zf-contracts = {{ path = "../ZeroFlow/crates/zf-contracts" }}
# zpf-codec = {{ path = "../ZeroPluginFW/crates/zpf-codec" }}
# zpf-sdk = {{ path = "../ZeroPluginFW/crates/zpf-sdk" }}
"#,
        crate_name = validated.rust_crate_name.replace('_', "-"),
        desc = format!("ZeroFlow Rust 原生插件：{}", validated.name),
    );

    let ui_note = if with_ui {
        "//! 已同时在 `ui/dist/index.html` 生成 L2 隔离微前端面板模板；实现 `zeroflow.ui/ui-provider@1.0.0` 后即可接入桌面端插槽。\n"
    } else {
        ""
    };

    let lib_rs = format!(
        r#"//! ZeroFlow Rust 原生插件最小骨架：`{plugin_name}`。
//!
//! 接入步骤：
//! 1. 在 `Cargo.toml` 中引入 `zpf-sdk`、`zpf-codec` 与 `zf-contracts`；
//! 2. 实现 `zeroflow.extension/extension@1.0.0`（以及按需实现 `zeroflow.ui/ui-provider@1.0.0`）并标注 `#[zpf_plugin]`；
//! 3. 编译动态库产物拷贝至 `zpf.toml` 声明的 `[runtime.native.targets]` 路径，并使用 Ed25519 私钥签名打包 `.zpk` 后安装。
{ui_note}
/// 插件逻辑名称常量。
pub const PLUGIN_NAME: &str = {plugin_name:?};

/// 插件版本常量。
pub const PLUGIN_VERSION: &str = "0.1.0";

/// 返回插件标识摘要（占位示例函数，可作为最小编译自检入口）。
pub fn plugin_summary() -> String {{
    format!("{{PLUGIN_NAME}}@{{PLUGIN_VERSION}}")
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn summary_contains_plugin_name() {{
        assert!(plugin_summary().contains(PLUGIN_NAME));
    }}
}}
"#,
        plugin_name = validated.name,
    );

    (zpf_toml, cargo_toml, lib_rs)
}

/// 生成中文 `README.md` 快速上手说明。
fn render_plugin_readme(
    validated: &ValidatedPluginName,
    lang: PluginInitLang,
    with_ui: bool,
) -> String {
    let ui_section = if with_ui {
        "\n## 桌面端 UI 插槽\n\n- **L1 声明式侧边栏**：`overview`（零 XSS，100% 复用 ZeroFlow 原生组件与 `--zf-*` 主题令牌）\n- **L2 隔离微前端面板**：`workbench` -> `ui/dist/index.html`（通过 `zf:init` 下发的随机 `nonce` 与白名单 `postMessage` 通信）\n"
    } else {
        ""
    };

    let dev_section = match lang {
        PluginInitLang::Js | PluginInitLang::Ts => format!(
            r#"## 快速开发与烟雾自测

```bash
# 单次热加载并运行结构化烟雾自测（适合 AI 助手与 CI 验收）
zf plugin dev . --once --format json

# 开启文件变更监听热重载模式（按 Ctrl-C 优雅退出）
zf plugin dev .

# 测试插件注册的斜杠命令
zf plugin cmd /{slug} hello --format json
```
"#,
            slug = validated.dir_slug
        ),
        PluginInitLang::Rust => r#"## 编译与签名打包说明

1. 在 `Cargo.toml` 补齐 `zpf-sdk`、`zpf-codec` 与 `zf-contracts` 依赖并实现 `#[zpf_plugin]`；
2. 执行 `cargo build --release` 并将动态库拷贝至 `zpf.toml` 声明的 `[runtime.native.targets]` 路径；
3. 按 ZeroFlow 安全策略要求，未签名社区 `native` 插件会被 `SecurityPolicy` 拒绝；请使用 Ed25519 私钥签名打包 `.zpk` 后再安装。
"#
        .to_string(),
    };

    format!(
        r#"# {name}

由 `zf plugin init` 生成的 ZeroFlow v9.0 插件工程（语言：`{lang}`）。
{ui_section}
{dev_section}
## 环境组合包导出

```bash
zf plugin bundle export --id my-env --name "开发环境组合包" --out ./my-env.zf.bundle.toml
```
"#,
        name = validated.name,
        lang = lang.as_str(),
    )
}

/// 去除非根路径末尾的 `/` 与 `\` 分隔符（保留 `/` 与盘符根）。
///
/// 在 POSIX 系统中对带尾部 `/` 的符号链接调用 `lstat` / `symlink_metadata` 会穿透解析其目标，
/// 必须先剥离尾部路径分隔符再执行符号链接检查，避免通过 `symlink/` 绕过安全护栏。
pub fn strip_trailing_separators(path: &Path) -> PathBuf {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        normalized
    }
}

/// 严格校验本地开发插件目录存在且为普通目录（先剥离尾部斜杠防 POSIX 符号链接穿透），返回规范路径。
pub fn validate_local_plugin_dev_dir(dir: &Path) -> Result<PathBuf> {
    let clean_dir = strip_trailing_separators(dir);
    let meta = std::fs::symlink_metadata(&clean_dir)
        .with_context(|| format!("无法访问本地插件目录 `{}`", clean_dir.display()))?;
    if meta.file_type().is_symlink() {
        bail!(
            "本地插件目录 `{}` 为符号链接，出于安全考虑已拒绝加载",
            clean_dir.display()
        );
    }
    if !meta.is_dir() {
        bail!("路径 `{}` 不是有效的本地插件目录", clean_dir.display());
    }
    std::fs::canonicalize(&clean_dir)
        .with_context(|| format!("解析本地插件目录 `{}` 规范路径失败", clean_dir.display()))
}

/// 生成开箱即用的 ZeroFlow 插件脚手架（支持 `js` / `ts` / `rust` 及可选 `--with-ui`）。
///
/// 安全约束：
/// - 严格校验插件名并防目录穿越；
/// - 拒绝写入符号链接（含带尾部 `/` 写法）或已存在的非空目录，防止误覆盖已有源码。
pub fn scaffold_plugin_project(
    name: &str,
    lang: PluginInitLang,
    with_ui: bool,
    target_dir: Option<&Path>,
) -> Result<PluginInitResult> {
    let validated = validate_and_derive_plugin_name(name)?;
    let raw_out_dir = match target_dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir()
            .context("读取当前工作目录失败")?
            .join(&validated.dir_slug),
    };
    let out_dir = strip_trailing_separators(&raw_out_dir);

    // 检查目标路径：若已存在则必须是空普通目录（拒绝文件、符号链接与非空目录）
    match std::fs::symlink_metadata(&out_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                bail!(
                    "目标路径 `{}` 为符号链接，出于安全考虑已拒绝写入脚手架",
                    out_dir.display()
                );
            }
            if !meta.is_dir() {
                bail!(
                    "目标路径 `{}` 已存在且不是目录，已拒绝写入",
                    out_dir.display()
                );
            }
            if std::fs::read_dir(&out_dir)
                .with_context(|| format!("读取目标目录 `{}` 失败", out_dir.display()))?
                .next()
                .is_some()
            {
                bail!(
                    "目标目录 `{}` 已存在且非空，为避免误覆盖已拒绝写入",
                    out_dir.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&out_dir)
                .with_context(|| format!("创建插件目录 `{}` 失败", out_dir.display()))?;
        }
        Err(err) => {
            return Err(err).with_context(|| format!("检查目标目录 `{}` 失败", out_dir.display()));
        }
    }

    let mut files: Vec<String> = Vec::new();
    let write_rel = |rel: &str, content: &str, files: &mut Vec<String>| -> Result<()> {
        let abs = out_dir.join(rel);
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建子目录 `{}` 失败", parent.display()))?;
        }
        std::fs::write(&abs, content)
            .with_context(|| format!("写入脚手架文件 `{}` 失败", abs.display()))?;
        files.push(rel.to_string());
        Ok(())
    };

    match lang {
        PluginInitLang::Js | PluginInitLang::Ts => {
            let entry_file = if lang == PluginInitLang::Ts {
                "index.ts"
            } else {
                "index.mjs"
            };
            let mut provides = vec!["zeroflow.extension/extension@1.0.0"];
            if with_ui {
                provides.push("zeroflow.ui/ui-provider@1.0.0");
            }
            let package_json = serde_json::json!({
                "name": validated.name,
                "version": "0.1.0",
                "description": format!("ZeroFlow {} 插件：{}", lang.as_str().to_uppercase(), validated.name),
                "type": "module",
                "main": format!("./{entry_file}"),
                "zeroflow": {
                    "displayName": validated.name,
                    "loader": "js",
                    "provides": provides,
                    "requires": ["zeroflow.host/host-api@^1.0"],
                }
            });
            write_rel(
                "package.json",
                &format!("{}\n", serde_json::to_string_pretty(&package_json)?),
                &mut files,
            )?;

            let entry_code = if lang == PluginInitLang::Ts {
                render_ts_plugin_entry(&validated, with_ui)
            } else {
                render_js_plugin_entry(&validated, with_ui)
            };
            write_rel(entry_file, &entry_code, &mut files)?;

            if with_ui {
                write_rel(
                    "ui/dist/index.html",
                    &render_l2_ui_index_html(&validated.name),
                    &mut files,
                )?;
            }
        }
        PluginInitLang::Rust => {
            let (zpf_toml, cargo_toml, lib_rs) = render_rust_plugin_files(&validated, with_ui);
            write_rel("zpf.toml", &zpf_toml, &mut files)?;
            write_rel("Cargo.toml", &cargo_toml, &mut files)?;
            write_rel("src/lib.rs", &lib_rs, &mut files)?;
            if with_ui {
                write_rel(
                    "ui/dist/index.html",
                    &render_l2_ui_index_html(&validated.name),
                    &mut files,
                )?;
            }
        }
    }

    write_rel(
        "README.md",
        &render_plugin_readme(&validated, lang, with_ui),
        &mut files,
    )?;

    Ok(PluginInitResult {
        ok: true,
        name: validated.name,
        dir_slug: validated.dir_slug,
        lang: lang.as_str(),
        with_ui,
        dir: out_dir.display().to_string(),
        files,
    })
}

/// 递归收集普通文件相对 POSIX 路径（自动跳过 `.git`/`node_modules`/`target` 与符号链接）。
fn collect_fingerprint_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    for entry in std::fs::read_dir(cur)
        .with_context(|| format!("读取插件目录 `{}` 失败", cur.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == ".DS_Store" || name == "Thumbs.db" {
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        // 绝不跟随符号链接，防止循环引用或越界读取目录外文件
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if FINGERPRINT_SKIP_DIRS.contains(&name) {
                continue;
            }
            collect_fingerprint_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
    Ok(())
}

#[inline]
fn fnv1a_update(h1: &mut u64, h2: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h1 ^= u64::from(b);
        *h1 = h1.wrapping_mul(0x1000_0000_01b3);
        *h2 = h2.wrapping_mul(0x9e37_79b1_85eb_ca87) ^ u64::from(b).wrapping_add(0x517c_c1b7_2722_0a95);
    }
}

/// 计算本地插件源码目录的确定性内容指纹（供 `zf plugin dev` 文件监听热重载使用）。
///
/// 跳过 `.git`、`node_modules`、`target` 以及符号链接；按相对 POSIX 路径排序并摘要文件名、长度与内容。
pub fn compute_plugin_dir_fingerprint(dir: &Path) -> Result<String> {
    let clean_dir = strip_trailing_separators(dir);
    let meta = std::fs::symlink_metadata(&clean_dir)
        .with_context(|| format!("无法访问插件目录 `{}`", clean_dir.display()))?;
    if meta.file_type().is_symlink() {
        bail!("插件目录 `{}` 不允许为符号链接", clean_dir.display());
    }
    if !meta.is_dir() {
        bail!("插件路径 `{}` 不是有效目录", clean_dir.display());
    }

    let mut files = Vec::new();
    collect_fingerprint_files(&clean_dir, &clean_dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut buf = [0u8; 8192];

    for (rel, abs) in files {
        fnv1a_update(&mut h1, &mut h2, rel.as_bytes());
        fnv1a_update(&mut h1, &mut h2, &[0xff]);

        let Ok(file) = std::fs::File::open(&abs) else {
            continue;
        };
        let Ok(fmeta) = file.metadata() else {
            continue;
        };
        let len = fmeta.len();
        fnv1a_update(&mut h1, &mut h2, &len.to_le_bytes());

        if len <= MAX_FINGERPRINT_FULL_HASH_BYTES {
            let mut reader = std::io::BufReader::new(file);
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => fnv1a_update(&mut h1, &mut h2, &buf[..n]),
                    Err(_) => break,
                }
            }
        } else if let Ok(mtime) = fmeta.modified() {
            if let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH) {
                fnv1a_update(&mut h1, &mut h2, &dur.as_nanos().to_le_bytes());
            }
        }
        fnv1a_update(&mut h1, &mut h2, &[0x00]);
    }

    Ok(format!("{h1:016x}{h2:016x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_plugin_cmd_args_errors_when_known_option_missing_value_before_double_dash() {
        for flag in [
            "--format",
            "-f",
            "--output",
            "--plugins-dir",
            "--flow-id",
            "--workspace-id",
        ] {
            let trailing = vec!["world".to_string(), flag.to_string()];
            let err = normalize_plugin_cmd_args_with_after_dd(
                &trailing,
                0,
                &None,
                &None,
                &None,
                CliOutputFormat::Text,
            )
            .expect_err(&format!("选项 `{flag}` 位于末尾缺值时必须报错"));
            assert!(
                err.to_string().contains("缺少参数值"),
                "选项 `{flag}` 错误信息不符预期: {err}"
            );

            let empty_eq = vec!["world".to_string(), format!("{flag}=")];
            let eq_err = normalize_plugin_cmd_args_with_after_dd(
                &empty_eq,
                0,
                &None,
                &None,
                &None,
                CliOutputFormat::Text,
            )
            .expect_err(&format!("选项 `{flag}=` 值为空时必须报错"));
            assert!(
                eq_err.to_string().contains("缺少参数值"),
                "选项 `{flag}=` 错误信息不符预期: {eq_err}"
            );
        }
    }

    #[test]
    fn normalize_plugin_cmd_args_preserves_tokens_after_double_dash() {
        let raw = vec![
            "world".to_string(),
            "--format".to_string(),
            "json".to_string(),
            "--format".to_string(),
            "-f".to_string(),
            "--plugins-dir".to_string(),
        ];
        // 后 3 个 token 位于 `--` 之后，必须原样透传给插件
        let parsed = normalize_plugin_cmd_args_with_after_dd(
            &raw,
            3,
            &None,
            &None,
            &None,
            CliOutputFormat::Text,
        )
        .expect("`--` 之后的选项类参数应原样透传而不报错");
        assert_eq!(parsed.output_format, CliOutputFormat::Json);
        assert_eq!(
            parsed.args,
            vec![
                "world".to_string(),
                "--format".to_string(),
                "-f".to_string(),
                "--plugins-dir".to_string()
            ]
        );
    }

    #[test]
    fn normalize_plugin_cmd_args_overwrites_repeated_options_symmetrically() {
        let raw = vec![
            "hello".to_string(),
            "--plugins-dir".to_string(),
            "/tmp/p2".to_string(),
            "--plugins-dir=/tmp/p3".to_string(),
            "--flow-id".to_string(),
            "flow-2".to_string(),
            "--workspace-id".to_string(),
            "ws-2".to_string(),
            "-f".to_string(),
            "json".to_string(),
            "--format=text".to_string(),
        ];
        let parsed = normalize_plugin_cmd_args_with_after_dd(
            &raw,
            0,
            &Some(PathBuf::from("/tmp/p1")),
            &Some("flow-1".to_string()),
            &Some("ws-1".to_string()),
            CliOutputFormat::Json,
        )
        .expect("重复选项应按 last-wins 对称覆盖");
        assert_eq!(parsed.args, vec!["hello".to_string()]);
        assert_eq!(parsed.plugins_dir, Some(PathBuf::from("/tmp/p3")));
        assert_eq!(parsed.flow_id.as_deref(), Some("flow-2"));
        assert_eq!(parsed.workspace_id.as_deref(), Some("ws-2"));
        assert_eq!(parsed.output_format, CliOutputFormat::Text);
    }

    #[test]
    fn resolve_plugin_cli_storage_paths_avoids_parent_secrets_side_effects() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let rt_tmp = tmp.path().join("rt_tmp");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&rt_tmp).unwrap();

        // 1. 只读命令在独立临时目录（无 desktop.db / 无 secrets/）下绝不创建 parent/secrets
        let ro_paths = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_paths.db_path, rt_tmp.join("cli-plugin.db"));
        assert_eq!(ro_paths.secrets_dir, rt_tmp.join("secrets"));
        assert!(
            !tmp.path().join("secrets").exists(),
            "只读命令绝不能在上层目录创建 secrets/"
        );

        // 2. 写/执行命令在无 desktop.db 且无既有 secrets/ 时统一落 rt_tmp，不污染上层目录
        let rw_isolated = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, false);
        assert_eq!(rw_isolated.db_path, rt_tmp.join("cli-plugin.db"));
        assert_eq!(rw_isolated.secrets_dir, rt_tmp.join("secrets"));
        assert!(!tmp.path().join("secrets").exists());

        // 3. 当存在真实 desktop.db 时：只读命令仍不创建 secrets/；写命令按需创建 parent/secrets
        std::fs::write(tmp.path().join("desktop.db"), b"").unwrap();
        let ro_with_db = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_with_db.db_path, tmp.path().join("desktop.db"));
        assert_eq!(ro_with_db.secrets_dir, rt_tmp.join("secrets"));
        assert!(
            !tmp.path().join("secrets").exists(),
            "即使存在 desktop.db，只读命令也不应主动创建空的 secrets/"
        );

        let rw_with_db = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, false);
        assert_eq!(rw_with_db.db_path, tmp.path().join("desktop.db"));
        assert_eq!(rw_with_db.secrets_dir, tmp.path().join("secrets"));
        assert!(tmp.path().join("secrets").is_dir());

        // 4. 当 parent/secrets 已存在时，只读命令直接复用之
        let ro_reused = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_reused.secrets_dir, tmp.path().join("secrets"));
    }

    #[test]
    fn validate_plugin_name_accepts_valid_and_rejects_traversal_or_invalid() {
        let plain = validate_and_derive_plugin_name("my-demo-plugin").unwrap();
        assert_eq!(plain.name, "my-demo-plugin");
        assert_eq!(plain.dir_slug, "my-demo-plugin");

        let scoped = validate_and_derive_plugin_name("@acme/ui-board").unwrap();
        assert_eq!(scoped.name, "@acme/ui-board");
        assert_eq!(scoped.dir_slug, "acme-ui-board");

        for bad in [
            "",
            "   ",
            "has space",
            "../evil",
            "a/b",
            "@scope/a/b",
            "@scope/..",
            "@/pkg",
            "@scope/",
            "/abs-path",
            "bad\\slash",
            "bad\nline",
            "zf.hook.builtin",
            "zf.vcs.git",
            "zf.checker.builtin",
        ] {
            assert!(
                validate_and_derive_plugin_name(bad).is_err(),
                "非法或受保护插件名 `{bad}` 必须被拒绝"
            );
        }
    }

    #[test]
    fn scaffold_plugin_project_supports_js_ts_rust_with_ui_and_rejects_nonempty_dir() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. JS + --with-ui
        let js_dir = tmp.path().join("js-ui");
        let js_res =
            scaffold_plugin_project("demo-js-ui", PluginInitLang::Js, true, Some(&js_dir))
                .expect("JS + --with-ui 脚手架生成应成功");
        assert!(js_res.ok);
        assert_eq!(js_res.lang, "js");
        assert!(js_res.with_ui);
        let pkg: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(js_dir.join("package.json")).unwrap(),
        )
        .expect("package.json 应为合法 JSON");
        assert_eq!(pkg["type"], "module");
        assert_eq!(pkg["main"], "./index.mjs");
        assert_eq!(pkg["zeroflow"]["loader"], "js");
        let provides = pkg["zeroflow"]["provides"].as_array().unwrap();
        assert!(provides.iter().any(|v| v == "zeroflow.extension/extension@1.0.0"));
        assert!(provides.iter().any(|v| v == "zeroflow.ui/ui-provider@1.0.0"));
        let idx = std::fs::read_to_string(js_dir.join("index.mjs")).unwrap();
        assert!(idx.contains("@zeroflow/plugin-sdk"));
        assert!(idx.contains("x-secret"));
        assert!(idx.contains("ui/dist/index.html"));
        let html = std::fs::read_to_string(js_dir.join("ui/dist/index.html")).unwrap();
        assert!(!html.contains("window.parent"));
        assert!(!html.contains("__TAURI_INTERNALS__"));
        assert!(html.contains("zf:ready") && html.contains("zf:init") && html.contains("zf:action"));

        // 2. 拒绝覆盖已存在非空目录
        let overwrite_err =
            scaffold_plugin_project("demo-js-ui", PluginInitLang::Js, false, Some(&js_dir))
                .expect_err("已存在非空目录必须拒绝覆写");
        assert!(
            overwrite_err.to_string().contains("非空"),
            "错误信息应明确提示目录非空: {overwrite_err}"
        );

        // 3. 允许写入已存在空目录（TS 无 UI）
        let ts_dir = tmp.path().join("ts-empty");
        std::fs::create_dir_all(&ts_dir).unwrap();
        let ts_res =
            scaffold_plugin_project("@team/ts-tool", PluginInitLang::Ts, false, Some(&ts_dir))
                .expect("空目录应允许写入 TS 脚手架");
        assert_eq!(ts_res.lang, "ts");
        assert!(!ts_res.with_ui);
        assert!(ts_dir.join("index.ts").is_file());
        assert!(!ts_dir.join("ui/dist/index.html").exists());
        let ts_pkg: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(ts_dir.join("package.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(ts_pkg["main"], "./index.ts");
        assert_eq!(ts_pkg["zeroflow"]["provides"].as_array().unwrap().len(), 1);

        // 4. Rust 骨架
        let rs_dir = tmp.path().join("rust-plugin");
        let rs_res =
            scaffold_plugin_project("demo-rust", PluginInitLang::Rust, false, Some(&rs_dir))
                .expect("Rust 脚手架生成应成功");
        assert_eq!(rs_res.lang, "rust");
        let zpf_toml = std::fs::read_to_string(rs_dir.join("zpf.toml")).unwrap();
        assert!(zpf_toml.contains("schema = 2"));
        assert!(zpf_toml.contains("loader = \"native\""));
        assert!(rs_dir.join("Cargo.toml").is_file());
        assert!(rs_dir.join("src/lib.rs").is_file());
        assert!(rs_dir.join("README.md").is_file());
    }

    #[test]
    fn compute_plugin_dir_fingerprint_detects_edits_and_ignores_build_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("watch-demo");
        scaffold_plugin_project("watch-demo", PluginInitLang::Js, true, Some(&dir)).unwrap();

        let fp1 = compute_plugin_dir_fingerprint(&dir).unwrap();
        let fp2 = compute_plugin_dir_fingerprint(&dir).unwrap();
        assert_eq!(fp1, fp2, "未变更时目录指纹应保持确定性一致");

        // 写入应被忽略的 .git / node_modules / target 内容不应触发指纹变更
        for ignored in [".git", "node_modules", "target"] {
            let sub = dir.join(ignored);
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("junk.txt"), "noise").unwrap();
        }
        let fp_after_ignored = compute_plugin_dir_fingerprint(&dir).unwrap();
        assert_eq!(fp1, fp_after_ignored, "跳过目录内的变动不应触发指纹变化");

        // 修改 index.mjs 后指纹必须立即变化
        std::fs::write(
            dir.join("index.mjs"),
            format!("{}\n// edit\n", std::fs::read_to_string(dir.join("index.mjs")).unwrap()),
        )
        .unwrap();
        let fp_after_edit = compute_plugin_dir_fingerprint(&dir).unwrap();
        assert_ne!(fp1, fp_after_edit, "源码内容修改后目录指纹必须立即变化");

        // 修改 ui/dist/index.html 也必须立即触发指纹变化
        std::fs::write(
            dir.join("ui/dist/index.html"),
            format!(
                "{}\n<!-- edit -->\n",
                std::fs::read_to_string(dir.join("ui/dist/index.html")).unwrap()
            ),
        )
        .unwrap();
        let fp_after_ui_edit = compute_plugin_dir_fingerprint(&dir).unwrap();
        assert_ne!(fp_after_edit, fp_after_ui_edit, "UI 文件修改后目录指纹必须立即变化");
    }

    #[test]
    fn validate_plugin_name_reports_clear_64_char_dir_slug_limit() {
        let too_long_name = format!("@scope-alpha/{}", "a".repeat(60));
        let err = validate_and_derive_plugin_name(&too_long_name)
            .expect_err("派生目录名超过 64 字符必须被拒绝");
        assert!(
            err.to_string().contains("64"),
            "错误信息应明确提示派生目录名 <= 64 字符限制，实际: {err}"
        );
    }

    #[test]
    fn strip_trailing_separators_preserves_root_and_strips_non_root_tails() {
        assert_eq!(
            strip_trailing_separators(Path::new("/")),
            PathBuf::from("/")
        );
        assert_eq!(
            strip_trailing_separators(Path::new("/tmp/plugin-demo///")),
            PathBuf::from("/tmp/plugin-demo")
        );
        assert_eq!(
            strip_trailing_separators(Path::new("rel/demo/")),
            PathBuf::from("rel/demo")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_dir_with_trailing_slash_is_rejected_fail_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let real_empty = tmp.path().join("real-empty");
        std::fs::create_dir_all(&real_empty).unwrap();
        let link_empty = tmp.path().join("link-empty");
        std::os::unix::fs::symlink(&real_empty, &link_empty).unwrap();
        let link_empty_trailing = PathBuf::from(format!("{}/", link_empty.display()));

        // 1. scaffold_plugin_project 必须拒绝带尾部 `/` 的符号链接目录（不得穿透写入目标目录）
        let init_err = scaffold_plugin_project(
            "symlink-guard",
            PluginInitLang::Js,
            false,
            Some(&link_empty_trailing),
        )
        .expect_err("带尾部 `/` 的符号链接目录必须被 scaffold_plugin_project 拒绝");
        assert!(
            init_err.to_string().contains("符号链接"),
            "scaffold_plugin_project 错误信息应指出符号链接: {init_err}"
        );
        assert!(
            std::fs::read_dir(&real_empty).unwrap().next().is_none(),
            "拒绝后不得向真实目标目录写入任何文件"
        );

        // 2. compute_plugin_dir_fingerprint 必须拒绝带尾部 `/` 的符号链接目录
        let fp_err = compute_plugin_dir_fingerprint(&link_empty_trailing)
            .expect_err("带尾部 `/` 的符号链接目录必须被 compute_plugin_dir_fingerprint 拒绝");
        assert!(
            fp_err.to_string().contains("符号链接"),
            "compute_plugin_dir_fingerprint 错误信息应指出符号链接: {fp_err}"
        );

        // 3. validate_local_plugin_dev_dir 必须拒绝带尾部 `/` 的符号链接目录
        let dev_err = validate_local_plugin_dev_dir(&link_empty_trailing)
            .expect_err("带尾部 `/` 的符号链接目录必须被 validate_local_plugin_dev_dir 拒绝");
        assert!(
            dev_err.to_string().contains("符号链接"),
            "validate_local_plugin_dev_dir 错误信息应指出符号链接: {dev_err}"
        );
    }
}
