//! 受控 `zf-plugin://` 自定义协议处理器：为 L2 隔离 `iframe` 插件微前端面板提供安全的 `ui/` 静态资源与严格 CSP 服务。

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uuid::Uuid;

use tauri::http::header::{self, HeaderValue};
use tauri::http::{Method, Request, Response, StatusCode};
use tauri::Manager;
use zf_host::{sanitize_single_csp_net_host, MAX_PLUGIN_SLUG_LEN};
use zf_remote::LOCAL_HOST_ID;
use zf_workbench::{contains_host_abs_path, PluginUiAssetDto};

use crate::state::{call_host_target, HostHub};

/// `zf-plugin://` 协议规范允许的静态资产根目录前缀。
const UI_PREFIX: &str = "ui/";

/// 解码单个十六进制 ASCII 字符。
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 严格百分号解码：拒绝非法 `%XX`、百分号编码斜杠 `%2f`、NUL 字节、控制字符、反斜杠与非法 UTF-8。
fn strict_percent_decode(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let (decoded_byte, was_encoded) = if b == b'%' {
            if i + 2 >= bytes.len() {
                return Err("非法插件资源 URI：百分号编码不完整".into());
            }
            let hi = hex_val(bytes[i + 1])
                .ok_or_else(|| "非法插件资源 URI：包含无效百分号编码".to_string())?;
            let lo = hex_val(bytes[i + 2])
                .ok_or_else(|| "非法插件资源 URI：包含无效百分号编码".to_string())?;
            i += 3;
            ((hi << 4) | lo, true)
        } else {
            i += 1;
            (b, false)
        };

        if decoded_byte == 0 || decoded_byte < 0x20 || decoded_byte == 0x7f {
            return Err("非法插件资源 URI：路径包含 NUL 或控制字符".into());
        }
        if decoded_byte == b'\\' {
            return Err("非法插件资源 URI：路径禁止包含反斜杠".into());
        }
        if was_encoded && decoded_byte == b'/' {
            return Err("非法插件资源 URI：禁止使用百分号编码的路径分隔符".into());
        }
        out.push(decoded_byte);
    }

    let decoded =
        String::from_utf8(out).map_err(|_| "非法插件资源 URI：路径不是合法 UTF-8".to_string())?;
    if decoded.chars().any(char::is_control) {
        return Err("非法插件资源 URI：路径包含控制字符".into());
    }
    Ok(decoded)
}

/// 审计一次解码后的路径中是否存在疑似双重编码的路径穿越、隐藏分隔符、反斜杠或控制字符。
///
/// 对合法普通字面百分号（如 `100%-ok.png`）保持放行，但凡展开合法 `%XX` 后出现
/// `..` / `.` / 空段 / `\` / `\0` / 控制字符 / 新增 `/` 一律拒绝。
fn audit_double_encoded_traversal(decoded_rel: &str) -> Result<(), String> {
    if !decoded_rel.contains('%') {
        return Ok(());
    }
    let bytes = decoded_rel.as_bytes();
    let mut expanded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                let b = (hi << 4) | lo;
                if b == 0 || b < 0x20 || b == 0x7f || b == b'\\' || b == b'/' {
                    return Err("非法插件资源 URI：检测到疑似双重编码路径穿越或危险字符".into());
                }
                expanded.push(b);
                i += 3;
                continue;
            }
        }
        expanded.push(bytes[i]);
        i += 1;
    }

    let audit_str = String::from_utf8_lossy(&expanded);
    if audit_str.chars().any(char::is_control) {
        return Err("非法插件资源 URI：检测到双重编码控制字符".into());
    }
    for seg in audit_str.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("非法插件资源 URI：检测到双重编码路径穿越".into());
        }
    }
    Ok(())
}

/// 校验插件 slug：仅允许非空小写 `[a-z0-9_-]` 且不超过 256 字节。
fn validate_plugin_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty()
        || slug.len() > MAX_PLUGIN_SLUG_LEN
        || !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    {
        return Err(format!(
            "非法插件 UI slug（仅允许非空小写 [a-z0-9_-] 且不超过 {MAX_PLUGIN_SLUG_LEN} 字节）"
        ));
    }
    Ok(())
}

/// 解析并校验跨平台 `zf-plugin://` URI，返回 `(plugin_slug, normalized_rel_path)`。
///
/// 兼容全部三端形态：
/// - `zf-plugin://localhost/<plugin-slug>/<rel-path>`（跨平台规范主格式）
/// - `http://zf-plugin.localhost/<plugin-slug>/<rel-path>` 与 `https://zf-plugin.localhost/<plugin-slug>/<rel-path>`（Windows WebView2）
/// - `zf-plugin://<plugin-slug>/<rel-path>`（直接 host 兼容形态）
pub fn parse_zf_plugin_uri(uri: &str) -> Result<(String, String), String> {
    if uri.is_empty() || uri.chars().any(char::is_control) {
        return Err("非法插件资源 URI：不能为空或包含控制字符".into());
    }

    // 先剥离 `#fragment`，再剥离 `?query`（防止 fragment 中含 `?` 干扰）
    let without_frag = uri.split_once('#').map_or(uri, |(before, _)| before);
    let clean = without_frag
        .split_once('?')
        .map_or(without_frag, |(before, _)| before);

    let (scheme_raw, after_scheme) = clean
        .split_once("://")
        .ok_or_else(|| "非法插件资源 URI：缺少协议头".to_string())?;
    let scheme = scheme_raw.to_ascii_lowercase();

    let (authority, raw_path) = after_scheme
        .split_once('/')
        .ok_or_else(|| "非法插件资源 URI：缺少资源路径".to_string())?;
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || authority.contains('\\')
        || authority.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("非法插件资源 URI：主机段包含非法字符或端口/用户信息".into());
    }

    let (raw_slug, raw_rel_path) = match scheme.as_str() {
        "http" | "https" => {
            if !authority.eq_ignore_ascii_case("zf-plugin.localhost") {
                return Err("非法插件资源 URI：不支持的协议主机".into());
            }
            raw_path
                .split_once('/')
                .ok_or_else(|| "非法插件资源 URI：缺少插件资源路径".to_string())?
        }
        "zf-plugin" => {
            if authority.eq_ignore_ascii_case("localhost") {
                raw_path
                    .split_once('/')
                    .ok_or_else(|| "非法插件资源 URI：缺少插件资源路径".to_string())?
            } else {
                (authority, raw_path)
            }
        }
        _ => return Err("不支持的插件资源协议".into()),
    };

    validate_plugin_slug(raw_slug)?;

    if raw_rel_path.is_empty()
        || raw_rel_path.contains('\\')
        || raw_rel_path.contains('\0')
        || raw_rel_path.chars().any(char::is_control)
    {
        return Err("非法插件资源 URI：资源路径非法".into());
    }

    let decoded = strict_percent_decode(raw_rel_path)?;
    if decoded.starts_with('/') {
        return Err("非法插件资源 URI：路径包含空段（多余前导斜杠）".into());
    }
    let rel = decoded.as_str();
    if !rel.starts_with(UI_PREFIX) || rel.len() <= UI_PREFIX.len() {
        return Err("非法插件资源 URI：仅允许访问 `ui/` 目录下的静态文件".into());
    }

    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("非法插件资源 URI：路径包含空段或路径穿越片段".into());
        }
        if seg.contains('\\') || seg.contains('\0') || seg.chars().any(char::is_control) {
            return Err("非法插件资源 URI：路径包含禁止字符".into());
        }
    }

    audit_double_encoded_traversal(rel)?;

    Ok((raw_slug.to_string(), rel.to_string()))
}

/// 构造严格防注入的插件 `Content-Security-Policy` 响应头。
///
/// 注意：不设置 `frame-ancestors 'none'`，以便宿主桌面端 `iframe` 正常嵌入，同时封禁
/// `object-src`、`base-uri`、`form-action`，并对 `allowed_net_hosts` 做二次白名单清洗。
pub fn build_plugin_csp_header(allowed_net_hosts: &[String]) -> String {
    let mut seen = BTreeSet::new();
    let mut sources = Vec::new();
    for raw in allowed_net_hosts {
        // 远端传回的白名单同样需要在桌面端重新校验。
        let Some(source) = sanitize_single_csp_net_host(raw) else {
            continue;
        };
        if source.contains("://") {
            if seen.insert(source.clone()) {
                sources.push(source);
            }
        } else {
            for scheme in ["https", "wss"] {
                let entry = format!("{scheme}://{source}");
                if seen.insert(entry.clone()) {
                    sources.push(entry);
                }
            }
        }
    }

    let connect_src = if sources.is_empty() {
        "'none'".to_string()
    } else {
        sources.join(" ")
    };

    format!(
        "default-src 'none'; \
         script-src 'self' 'unsafe-inline' zf-plugin: http://zf-plugin.localhost https://zf-plugin.localhost; \
         style-src 'self' 'unsafe-inline' zf-plugin: http://zf-plugin.localhost https://zf-plugin.localhost; \
         img-src 'self' data: blob: zf-plugin: http://zf-plugin.localhost https://zf-plugin.localhost; \
         font-src 'self' data: zf-plugin: http://zf-plugin.localhost https://zf-plugin.localhost; \
         connect-src {connect_src}; \
         base-uri 'none'; \
         form-action 'none'; \
         object-src 'none'"
    )
}

/// 严格解码 Base64 字节流，并强制校验解码大小不超过 `max_bytes`（防止异常载荷导致 OOM）。
pub fn decode_base64_strict_with_limit(
    input: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let raw = input.as_bytes();
    if raw.len() % 4 != 0 {
        return Err("非法插件 UI 资产 Base64 编码：长度必须为 4 的倍数".into());
    }

    let pad = if raw.ends_with(b"==") {
        2
    } else if raw.ends_with(b"=") {
        1
    } else {
        0
    };
    let expected_len = (raw.len() / 4) * 3 - pad;
    if expected_len as u64 > max_bytes {
        return Err(format!(
            "拒绝读取：插件 UI 静态资产超过大小上限（最大 {max_bytes} 字节）"
        ));
    }

    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("非法插件 UI 资产 Base64 编码：包含无效字符".into()),
        }
    };

    let mut out = Vec::with_capacity(expected_len);
    let total_chunks = raw.len() / 4;
    for (idx, chunk) in raw.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == total_chunks;
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err("非法插件 UI 资产 Base64 编码：填充位置错误".into());
            }
            if (b & 0x0f) != 0 {
                return Err("非法插件 UI 资产 Base64 编码：非规范填充位".into());
            }
        } else {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err("非法插件 UI 资产 Base64 编码：填充位置错误".into());
                }
                if (c & 0x03) != 0 {
                    return Err("非法插件 UI 资产 Base64 编码：非规范填充位".into());
                }
            } else {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }

    if out.len() as u64 > max_bytes {
        return Err(format!(
            "拒绝读取：插件 UI 静态资产超过大小上限（最大 {max_bytes} 字节）"
        ));
    }
    Ok(out)
}

/// 按状态码提供绝对不包含宿主机路径或内部细节的安全兜底中文错误文案。
fn fallback_error_message(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "非法的插件 UI 资源请求",
        StatusCode::FORBIDDEN => "无权访问该插件 UI 资源",
        StatusCode::NOT_FOUND => "请求的插件 UI 资源不存在",
        StatusCode::METHOD_NOT_ALLOWED => "不支持的请求方法",
        StatusCode::BAD_GATEWAY => "远端插件 UI 资源响应异常",
        StatusCode::SERVICE_UNAVAILABLE => "插件 UI 资源服务暂不可用",
        _ => "读取插件 UI 资源失败",
    }
}

/// 将错误文案中的反引号动态片段（`` `...` ``）替换为占位符，防止请求文件名或插件名中的敏感词干扰状态码分类。
fn strip_backtick_segments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after_open)) = rest.split_once('`') {
        out.push_str(before);
        if let Some((_, after_close)) = after_open.split_once('`') {
            out.push_str("`<redacted>`");
            rest = after_close;
        } else {
            out.push('`');
            out.push_str(after_open);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// 清洗错误文案，确保 HTTP 响应体绝不泄露宿主机绝对文件系统路径（复用 `zf_workbench::contains_host_abs_path`）。
pub fn sanitize_error_body(message: &str, status: StatusCode) -> String {
    let trimmed = message.trim();
    if trimmed.is_empty() || contains_host_abs_path(trimmed) {
        return fallback_error_message(status).to_string();
    }
    trimmed.to_string()
}

/// 将底层资产读取或远端 RPC 错误归类为对应 HTTP 状态码与固定安全中文说明（绝不回显底层/远端原始细节）。
pub fn classify_asset_error(err: &str) -> (StatusCode, String) {
    let normalized = strip_backtick_segments(err);
    let status = if normalized.contains("HOST_OFFLINE")
        || normalized.contains("未就绪")
        || normalized.contains("已关闭")
        || normalized.contains("已断开")
        || normalized.contains("未连接")
        || normalized.contains("连接失败")
        || normalized.contains("超时")
        || normalized.contains("正在连接远端主机")
        || normalized.contains("已中断")
    {
        StatusCode::SERVICE_UNAVAILABLE
    } else if normalized.contains("解析远端") || normalized.contains("远端 RPC 执行失败") {
        StatusCode::BAD_GATEWAY
    } else if normalized.contains("非法")
        || normalized.contains("路径穿越")
        || normalized.contains("百分号编码")
        || normalized.contains("不支持的插件资源")
    {
        StatusCode::BAD_REQUEST
    } else if normalized.contains("未处于活跃状态")
        || normalized.contains("拒绝读取")
        || normalized.contains("越界")
        || normalized.contains("逃逸")
        || normalized.contains("未授权")
        || normalized.contains("不是普通")
        || normalized.contains("超过大小上限")
    {
        StatusCode::FORBIDDEN
    } else if normalized.contains("不存在")
        || normalized.contains("未找到")
        || normalized.contains("缺少合法")
        || normalized.contains("根目录")
    {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::FORBIDDEN
    };

    // 统一输出按状态码映射的固定安全中文文案，从根源上保证 0% 路径或内部细节泄露
    (status, fallback_error_message(status).to_string())
}

// 只保留尚未发起加载的入口与已授权子资源主机绑定。请求编号可见于 URL，真正的凭据只经 IPC 和受控响应交付。
const ENTRY_TTL: Duration = Duration::from_secs(30);
const ACTIVE_HOST_TTL: Duration = Duration::from_secs(3600);
const MAX_PENDING_ENTRIES: usize = 256;
const MAX_ACTIVE_HOSTS: usize = 256;

/// 单次待加载插件 UI 入口记录，严格绑定目标 `host_id`（绝不默认回退 `local`）。
pub struct PluginUiEntry {
    pub webview: String,
    pub slug: String,
    pub path: String,
    pub host_id: String,
    pub proof: Uuid,
    pub created: Instant,
}

struct ActiveHostBinding {
    host_id: String,
    updated: Instant,
}

struct PluginUiEntriesInner {
    pending: HashMap<Uuid, PluginUiEntry>,
    active_hosts: HashMap<(String, String), ActiveHostBinding>,
}

impl Default for PluginUiEntriesInner {
    fn default() -> Self {
        Self {
            pending: HashMap::new(),
            active_hosts: HashMap::new(),
        }
    }
}

#[derive(Default)]
pub struct PluginUiEntries(Mutex<PluginUiEntriesInner>);

/// 从 query 字符串中严格提取唯一 `zf_l2=<val>` 参数；若重复出现返回 `Err(())`。
fn extract_l2_token(query: Option<&str>) -> Result<Option<&str>, ()> {
    let Some(q) = query.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut found: Option<&str> = None;
    for pair in q.split('&') {
        if let Some(val) = pair.strip_prefix("zf_l2=") {
            if found.is_some() {
                return Err(());
            }
            found = Some(val);
        }
    }
    Ok(found)
}

impl PluginUiEntries {
    #[cfg(test)]
    fn register(&self, webview: &str, url: &str) -> Result<(Uuid, Uuid), String> {
        self.register_for_host(webview, url, LOCAL_HOST_ID)
    }

    /// 登记与特定 `host_id` 绑定的单次插件 UI 入口，返回 `(entry_id, proof)`。
    pub fn register_for_host(
        &self,
        webview: &str,
        url: &str,
        host_id: &str,
    ) -> Result<(Uuid, Uuid), String> {
        if url.len() > 8192 || url.contains(['?', '#']) {
            return Err("插件入口 URL 非法".into());
        }
        let trimmed_host = host_id.trim();
        if trimmed_host.is_empty() {
            return Err("非法插件 UI host_id：不能为空".into());
        }
        let (slug, path) = parse_zf_plugin_uri(url)?;
        let mut inner = self.0.lock().map_err(|_| "插件入口登记失败")?;
        inner
            .pending
            .retain(|_, entry| entry.created.elapsed() < ENTRY_TTL);
        if inner.pending.len() >= MAX_PENDING_ENTRIES {
            return Err("等待加载的插件面板过多".into());
        }
        let id = Uuid::new_v4();
        let proof = Uuid::new_v4();
        inner.pending.insert(
            id,
            PluginUiEntry {
                webview: webview.to_owned(),
                slug,
                path,
                host_id: trimmed_host.to_owned(),
                proof,
                created: Instant::now(),
            },
        );
        Ok((id, proof))
    }

    /// 解析当前 `zf-plugin://` 请求绑定的 `(host_id, 可选一次性 proof)`。
    ///
    /// 安全红线：
    /// - 若携带 `zf_l2=` 参数，必须命中有效未过期且匹配 `(webview, slug, path)` 的入口记录，否则返回 `403`；
    /// - 若为不带 `zf_l2=` 的静态子资源请求，必须命中已由入口授权记录的 `active_hosts[(webview, slug)]`，否则返回 `403`；
    /// - **任何未知、失效或过期请求绝不回退 `local`**。
    pub fn resolve_request_host(
        &self,
        query: Option<&str>,
        webview: &str,
        slug: &str,
        path: &str,
        is_head: bool,
    ) -> Result<(String, Option<Uuid>), StatusCode> {
        let token_opt = extract_l2_token(query).map_err(|_| StatusCode::FORBIDDEN)?;
        let mut inner = self.0.lock().map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        inner
            .pending
            .retain(|_, entry| entry.created.elapsed() < ENTRY_TTL);
        inner
            .active_hosts
            .retain(|_, binding| binding.updated.elapsed() < ACTIVE_HOST_TTL);

        if let Some(raw_token) = token_opt {
            let id = Uuid::parse_str(raw_token).map_err(|_| StatusCode::FORBIDDEN)?;
            let matched = inner.pending.get(&id).is_some_and(|entry| {
                entry.webview == webview && entry.slug == slug && entry.path == path
            });
            if !matched {
                return Err(StatusCode::FORBIDDEN);
            }
            if is_head {
                let host_id = inner
                    .pending
                    .get(&id)
                    .map(|e| e.host_id.clone())
                    .ok_or(StatusCode::FORBIDDEN)?;
                return Ok((host_id, None));
            }
            let entry = inner.pending.remove(&id).ok_or(StatusCode::FORBIDDEN)?;
            if entry.created.elapsed() >= ENTRY_TTL {
                return Err(StatusCode::FORBIDDEN);
            }
            // 超限时淘汰最旧记录，防止内存无界增长
            if inner.active_hosts.len() >= MAX_ACTIVE_HOSTS
                && !inner
                    .active_hosts
                    .contains_key(&(webview.to_owned(), slug.to_owned()))
            {
                if let Some(oldest_key) = inner
                    .active_hosts
                    .iter()
                    .min_by_key(|(_, b)| b.updated)
                    .map(|(k, _)| k.clone())
                {
                    inner.active_hosts.remove(&oldest_key);
                }
            }
            inner.active_hosts.insert(
                (webview.to_owned(), slug.to_owned()),
                ActiveHostBinding {
                    host_id: entry.host_id.clone(),
                    updated: Instant::now(),
                },
            );
            return Ok((entry.host_id, Some(entry.proof)));
        }

        // 不带 zf_l2= 的同源子资源请求：必须命中先前由入口授权过的 (webview, slug) -> host_id 绑定
        let binding = inner
            .active_hosts
            .get_mut(&(webview.to_owned(), slug.to_owned()))
            .ok_or(StatusCode::FORBIDDEN)?;
        if binding.updated.elapsed() >= ACTIVE_HOST_TTL {
            return Err(StatusCode::FORBIDDEN);
        }
        binding.updated = Instant::now();
        Ok((binding.host_id.clone(), None))
    }

    fn cancel(&self, webview: &str, id: Uuid) {
        if let Ok(mut inner) = self.0.lock() {
            if inner
                .pending
                .get(&id)
                .is_some_and(|entry| entry.webview == webview)
            {
                inner.pending.remove(&id);
            }
        }
    }
}

fn is_workbench_url(url: &tauri::Url) -> bool {
    matches!(url.path(), "/" | "/index.html")
        && match (url.scheme(), url.host_str(), url.port()) {
            ("tauri", Some("localhost"), None) => !cfg!(windows),
            ("http", Some("tauri.localhost"), None) => cfg!(windows),
            ("http", Some("localhost"), Some(1420)) => cfg!(dev),
            _ => false,
        }
}

#[tauri::command]
pub async fn prepare_plugin_ui_entry(
    webview: tauri::Webview,
    entries: tauri::State<'_, PluginUiEntries>,
    asset_url: String,
    host_id: Option<String>,
) -> Result<(Uuid, Uuid), String> {
    // 单窗口架构：仅允许主工作台 Webview 申请插件入口凭据，绝不接受子 iframe 或未知来源。
    if webview.label() != "main"
        || webview.label() != webview.window().label()
        || !webview.url().is_ok_and(|url| is_workbench_url(&url))
    {
        return Err("当前窗口未获插件面板授权".into());
    }
    let resolved_host = match host_id {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("非法插件 UI host_id：不能为空".into());
            }
            trimmed.to_string()
        }
        None => LOCAL_HOST_ID.to_string(),
    };
    entries.register_for_host(webview.label(), &asset_url, &resolved_host)
}

#[tauri::command]
pub fn cancel_plugin_ui_entry(
    webview: tauri::Webview,
    entries: tauri::State<'_, PluginUiEntries>,
    id: Uuid,
) {
    entries.cancel(webview.label(), id);
}

/// 在插件脚本之前绑定当前文档的消息端口。保留 UTF-8 BOM 与文档类型，避免触发怪异模式。
fn inject_document_bridge(mut html: Vec<u8>, proof: Uuid) -> Vec<u8> {
    // 只插入本地生成的 UUID，不将 URI、插件元数据或远端内容拼入脚本。
    let bridge = format!(
        r#"<script data-proof="{proof}">{}</script>"#,
        include_str!("plugin_document_bridge.js")
    );
    let content = html
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&html)
        .trim_ascii_start();
    let mut offset = html.len() - content.len();
    if content
        .get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<!doctype"))
    {
        if let Some(end) = content.iter().position(|&b| b == b'>') {
            offset += end + 1;
        }
    }
    html.splice(offset..offset, bridge.bytes());
    html
}

/// 构造正常 `200 OK` 插件静态资产 HTTP 响应（附加严格安全头，支持 `HEAD` 返回空响应体）。
pub fn build_asset_response(
    content_type: &str,
    csp: &str,
    body: Vec<u8>,
    is_head: bool,
    proof: Option<Uuid>,
) -> Response<Vec<u8>> {
    let ct_val = HeaderValue::from_str(content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let csp_val = HeaderValue::from_str(csp)
        .unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"));
    let is_html = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("text/html");
    let resp_body = match (is_head, is_html, proof) {
        (true, _, _) => Vec::new(),
        (false, true, Some(proof)) => inject_document_bridge(body, proof),
        _ => body,
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, ct_val)
        .header(header::CONTENT_SECURITY_POLICY, csp_val)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "no-store")
        .body(resp_body)
        .unwrap_or_else(|_| {
            let mut fallback = Response::new("读取插件 UI 资源失败".as_bytes().to_vec());
            *fallback.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            fallback
        })
}

/// 构造纯文本错误 HTTP 响应（支持 `HEAD` 返回空响应体，`405` 自动附加 `Allow: GET, HEAD`）。
pub fn build_error_response_for_method(
    status: StatusCode,
    message: &str,
    is_head: bool,
) -> Response<Vec<u8>> {
    let safe_body = if is_head {
        Vec::new()
    } else {
        sanitize_error_body(message, status).into_bytes()
    };
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "no-store");
    if status == StatusCode::METHOD_NOT_ALLOWED {
        builder = builder.header(header::ALLOW, "GET, HEAD");
    }
    builder.body(safe_body).unwrap_or_else(|_| {
        let mut fallback = Response::new(if is_head {
            Vec::new()
        } else {
            "插件 UI 资源请求失败".as_bytes().to_vec()
        });
        *fallback.status_mut() = status;
        fallback
    })
}

/// 构造纯文本错误 HTTP 响应（默认非 `HEAD` 请求；统一设置 `nosniff` 且剥离宿主机绝对路径）。
pub fn build_error_response(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    build_error_response_for_method(status, message, false)
}

/// Tauri v2 `zf-plugin://` 异步自定义协议入口（单窗口 `HostHub` 版本）。
///
/// - 每个入口通过 `prepare_plugin_ui_entry` 显式绑定目标 `host_id`（默认 `"local"`）；
/// - 请求经 `call_host_target(&hub.local, &hub.remote, &host_id, "resolve_plugin_ui_asset", ...)` 加载；
/// - **未知/过期 token、未授权子资源或离线远端一律返回错误，绝不回退读取 `local` 插件资产**。
pub fn handle_zf_plugin_protocol<R: tauri::Runtime>(
    ctx: tauri::UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        responder.respond(build_error_response_for_method(
            StatusCode::METHOD_NOT_ALLOWED,
            "仅支持 GET 与 HEAD 请求访问插件 UI 资源",
            false,
        ));
        return;
    }
    let is_head = method == Method::HEAD;

    let uri_str = request.uri().to_string();
    let (slug, rel_path) = match parse_zf_plugin_uri(&uri_str) {
        Ok(parsed) => parsed,
        Err(err) => {
            responder.respond(build_error_response_for_method(
                StatusCode::BAD_REQUEST,
                &err,
                is_head,
            ));
            return;
        }
    };

    let webview_label = ctx.webview_label().to_string();
    if webview_label != "main" {
        responder.respond(build_error_response_for_method(
            StatusCode::FORBIDDEN,
            "当前窗口未获插件面板授权",
            is_head,
        ));
        return;
    }

    let Some(hub) = ctx.app_handle().try_state::<HostHub>() else {
        responder.respond(build_error_response_for_method(
            StatusCode::SERVICE_UNAVAILABLE,
            "工作台后端尚未就绪，请稍后重试",
            is_head,
        ));
        return;
    };

    let Some(entries) = ctx.app_handle().try_state::<PluginUiEntries>() else {
        responder.respond(build_error_response_for_method(
            StatusCode::SERVICE_UNAVAILABLE,
            "插件入口注册表尚未就绪，请稍后重试",
            is_head,
        ));
        return;
    };

    let (host_id, proof) = match entries.resolve_request_host(
        request.uri().query(),
        &webview_label,
        &slug,
        &rel_path,
        is_head,
    ) {
        Ok(resolved) => resolved,
        Err(status) => {
            responder.respond(build_error_response_for_method(
                status,
                fallback_error_message(status),
                is_head,
            ));
            return;
        }
    };

    let local = Arc::clone(&hub.local);
    let remote = Arc::clone(&hub.remote);
    tauri::async_runtime::spawn(async move {
        let res = call_host_target(
            &local,
            &remote,
            &host_id,
            "resolve_plugin_ui_asset",
            serde_json::json!({
                "plugin_slug": slug,
                "rel_path": rel_path,
            }),
        )
        .await;

        match res {
            Ok(val) => match serde_json::from_value::<PluginUiAssetDto>(val) {
                Ok(dto) => match decode_base64_strict_with_limit(
                    &dto.body_base64,
                    zf_host::MAX_UI_ASSET_BYTES,
                ) {
                    Ok(bytes) => {
                        let csp = build_plugin_csp_header(&dto.allowed_net_hosts);
                        responder.respond(build_asset_response(
                            &dto.content_type,
                            &csp,
                            bytes,
                            is_head,
                            proof,
                        ));
                    }
                    Err(err) => {
                        let status = if err.contains("超过大小上限") {
                            StatusCode::FORBIDDEN
                        } else {
                            StatusCode::BAD_GATEWAY
                        };
                        #[cfg(debug_assertions)]
                        eprintln!("[zf-plugin] 资产解码失败 ({host_id}, {status}): {err}");
                        responder.respond(build_error_response_for_method(
                            status,
                            fallback_error_message(status),
                            is_head,
                        ));
                    }
                },
                Err(err) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[zf-plugin] 资产响应反序列化失败 ({host_id}): {err}");
                    responder.respond(build_error_response_for_method(
                        StatusCode::BAD_GATEWAY,
                        fallback_error_message(StatusCode::BAD_GATEWAY),
                        is_head,
                    ));
                }
            },
            Err(err) => {
                let (status, safe_msg) = classify_asset_error(&err);
                #[cfg(debug_assertions)]
                eprintln!("[zf-plugin] 资产 RPC 失败 ({host_id}, {status}): {err}");
                responder.respond(build_error_response_for_method(status, &safe_msg, is_head));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::http::header;

    #[test]
    fn parse_zf_plugin_uri_accepts_all_three_platform_forms() {
        assert_eq!(
            parse_zf_plugin_uri(
                "zf-plugin://localhost/my_plugin/ui/dist/index.html?v=1#top"
            )
            .unwrap(),
            ("my_plugin".to_string(), "ui/dist/index.html".to_string())
        );

        assert_eq!(
            parse_zf_plugin_uri("http://zf-plugin.localhost/my_plugin/ui/dist/app.js").unwrap(),
            ("my_plugin".to_string(), "ui/dist/app.js".to_string())
        );

        assert_eq!(
            parse_zf_plugin_uri(
                "https://zf-plugin.localhost/my-plugin-2/ui/assets/logo.svg?hash=abc#frag?x=1"
            )
            .unwrap(),
            ("my-plugin-2".to_string(), "ui/assets/logo.svg".to_string())
        );

        assert_eq!(
            parse_zf_plugin_uri("zf-plugin://my_plugin/ui/dist/style.css").unwrap(),
            ("my_plugin".to_string(), "ui/dist/style.css".to_string())
        );

        // localhost 与 zf-plugin.localhost 大小写不敏感（RFC 3986 host 规范）
        assert_eq!(
            parse_zf_plugin_uri("zf-plugin://LOCALHOST/my_plugin/ui/dist/index.html").unwrap(),
            ("my_plugin".to_string(), "ui/dist/index.html".to_string())
        );
        assert_eq!(
            parse_zf_plugin_uri("HTTP://ZF-PLUGIN.LOCALHOST/my_plugin/ui/dist/app.js").unwrap(),
            ("my_plugin".to_string(), "ui/dist/app.js".to_string())
        );

        // 合法百分号编码文件名（如空格 %20、百分号 %25）应正常解码
        assert_eq!(
            parse_zf_plugin_uri(
                "zf-plugin://localhost/my_plugin/ui/dist/hello%20world.css"
            )
            .unwrap(),
            ("my_plugin".to_string(), "ui/dist/hello world.css".to_string())
        );
        assert_eq!(
            parse_zf_plugin_uri(
                "zf-plugin://localhost/my_plugin/ui/dist/100%25-ok.png"
            )
            .unwrap(),
            ("my_plugin".to_string(), "ui/dist/100%-ok.png".to_string())
        );
    }

    #[test]
    fn parse_zf_plugin_uri_rejects_traversal_bad_encoding_and_invalid_slugs() {
        let too_long_slug = format!("zf-plugin://localhost/{}/ui/index.html", "a".repeat(257));
        let invalid_cases = [
            // 路径穿越与目录逃逸
            "zf-plugin://localhost/my_plugin/../package.json",
            "zf-plugin://localhost/my_plugin/%2e%2e/package.json",
            "zf-plugin://localhost/my_plugin/ui/%2e%2e/index.mjs",
            "zf-plugin://localhost/my_plugin/ui/%2E%2E/index.mjs",
            "zf-plugin://localhost/my_plugin/ui/%252e%252e/index.mjs",
            "zf-plugin://localhost/my_plugin/ui/%252e%252e%252fpackage.json",
            "zf-plugin://localhost/my_plugin/ui/./dist/index.html",
            "zf-plugin://localhost/my_plugin/ui/%2e/dist/index.html",
            // NUL 与控制字符
            "zf-plugin://localhost/my_plugin/ui/%00index.html",
            "zf-plugin://localhost/my_plugin/ui/%0d%0aindex.html",
            "zf-plugin://localhost/my_plugin/ui/%1findex.html",
            // 反斜杠
            "zf-plugin://localhost/my_plugin/ui\\dist\\index.html",
            "zf-plugin://localhost/my_plugin/ui%5cdist%5cindex.html",
            "zf-plugin://localhost/my_plugin/ui%255cdist%255cindex.html",
            // 不在 ui/ 之下或空路径段
            "zf-plugin://localhost/my_plugin/package.json",
            "zf-plugin://localhost/my_plugin//ui/dist/index.html",
            "zf-plugin://localhost/my_plugin/%2fui/dist/index.html",
            "zf-plugin://localhost/my_plugin/ui/dist/a%2fb.js",
            "zf-plugin://localhost/my_plugin/ui/",
            "zf-plugin://localhost/my_plugin/ui//dist/index.html",
            "zf-plugin://localhost/my_plugin/ui/dist/",
            "zf-plugin://localhost/my_plugin/ui-extra/index.html",
            // 非法百分号编码
            "zf-plugin://localhost/my_plugin/ui/%ZZ.js",
            "zf-plugin://localhost/my_plugin/ui/%2",
            "zf-plugin://localhost/my_plugin/ui/%",
            "zf-plugin://localhost/my_plugin/ui/%FF%FE.html",
            // 非法 slug（大写 / 点 / 空格 / 空 / 超长）
            "zf-plugin://localhost/My_Plugin/ui/index.html",
            "zf-plugin://localhost/my.plugin/ui/index.html",
            "zf-plugin://localhost/my plugin/ui/index.html",
            "zf-plugin://localhost/my%20plugin/ui/index.html",
            "zf-plugin://localhost//ui/index.html",
            "zf-plugin://My_Plugin/ui/index.html",
            "http://zf-plugin.localhost/my.plugin/ui/index.html",
            too_long_slug.as_str(),
            // 非法协议 / 非法主机 / userinfo 伪装
            "file:///etc/passwd",
            "http://evil.localhost/my_plugin/ui/index.html",
            "https://evil@zf-plugin.localhost/my_plugin/ui/index.html",
            "zf-plugin://localhost:8080/my_plugin/ui/index.html",
            "zf-plugin://localhost",
        ];

        for uri in invalid_cases {
            assert!(
                parse_zf_plugin_uri(uri).is_err(),
                "非法插件 URI `{uri}` 必须被拒绝"
            );
        }
    }

    #[test]
    fn build_plugin_csp_header_enforces_strict_directives_and_blocks_injection() {
        // 1. 空列表 -> connect-src 'none'，且绝不设置 frame-ancestors 'none'
        let empty_csp = build_plugin_csp_header(&[]);
        assert!(empty_csp.contains("default-src 'none';"));
        assert!(empty_csp.contains("connect-src 'none';"));
        assert!(empty_csp.contains("base-uri 'none';"));
        assert!(empty_csp.contains("form-action 'none';"));
        assert!(empty_csp.contains("object-src 'none'"));
        assert!(
            !empty_csp.contains("frame-ancestors 'none'"),
            "禁止设置 frame-ancestors 'none' 以免拦截宿主 iframe 嵌入: {empty_csp}"
        );

        // 2. 合法主机缺省协议映射为 https + wss；已带合法协议的原样保留；大小写小写归一化去重；非法 IPv6 与恶意注入彻底清洗
        let mixed_hosts = vec![
            "API.GitHub.COM:443".to_string(),
            "https://Status.Example.COM".to_string(),
            "wss://stream.example.com:8443".to_string(),
            "api.github.com:443".to_string(), // 大小写去重
            "[::1]:8080".to_string(),
            "[0:0::1]:8080".to_string(), // 等价 IPv6 去重
            "[::::]:8080".to_string(),   // 非法 IPv6
            "[1.2.3.4]:8080".to_string(), // 非法 IPv6
            "evil.com; script-src *".to_string(),
            "evil.com' 'unsafe-eval'".to_string(),
            "evil.com\r\nX-Injected: 1".to_string(),
            "javascript:alert(1)".to_string(),
            "*".to_string(),
            "https://*".to_string(),
            "*.com".to_string(),
            "wss://*.net:443".to_string(),
        ];
        let csp = build_plugin_csp_header(&mixed_hosts);
        assert!(
            csp.contains(
                "connect-src https://api.github.com:443 wss://api.github.com:443 https://status.example.com wss://stream.example.com:8443 https://[::1]:8080 wss://[::1]:8080;"
            ),
            "合法主机 connect-src 不符预期: {csp}"
        );
        assert!(!csp.contains("API.GitHub.COM"), "主机名应统一小写归一化: {csp}");
        assert!(!csp.contains("[::::]"), "非法 IPv6 不得残留: {csp}");
        assert!(!csp.contains("[1.2.3.4]"), "非法 IPv6 不得残留: {csp}");
        assert!(!csp.contains("evil.com"), "恶意主机不得残留: {csp}");
        assert!(!csp.contains("script-src *"), "绝不允许 CSP 注入: {csp}");
        assert!(!csp.contains("unsafe-eval"), "绝不允许注入 unsafe-eval: {csp}");
        assert!(!csp.contains("X-Injected"), "绝不允许 CRLF 注入: {csp}");
        assert!(!csp.contains("javascript:"), "绝不允许危险协议: {csp}");

        // 3. 全部都是恶意主机时回退为 connect-src 'none'
        let all_evil = vec![
            "bad.test; script-src *".to_string(),
            "   ".to_string(),
            "\n".to_string(),
        ];
        assert!(build_plugin_csp_header(&all_evil).contains("connect-src 'none';"));
    }

    #[test]
    fn decode_base64_strict_roundtrip_and_rejects_malformed_or_oversized() {
        // 标准往返（空串、1/2/3 字节 padding 与完整二进制）
        let cases: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"ZeroFlow UI\x00\xff", "WmVyb0Zsb3cgVUkA/w=="),
        ];
        for (raw, encoded) in cases {
            let decoded =
                decode_base64_strict_with_limit(encoded, zf_host::MAX_UI_ASSET_BYTES).unwrap();
            assert_eq!(decoded.as_slice(), *raw);
        }

        // 非法 base64 全部拒收
        for bad in [
            "abc",        // 非 4 的倍数
            "Zg=",        // 长度不足
            "Zg==Zg==",   // 中间出现 padding
            "Z=g=",       // 非法 padding 位置
            "====",       // 全 padding
            "Zg=a",       // padding 后出现非 '='
            "Zm9!",       // 非法字符
            "Zm9v\n",     // 含换行空白
            "Zh==",       // 非规范 padding 位（低 4 位非 0）
            "Zm9=",       // 非规范 padding 位（低 2 位非 0）
        ] {
            assert!(
                decode_base64_strict_with_limit(bad, zf_host::MAX_UI_ASSET_BYTES).is_err(),
                "非法 base64 `{bad}` 必须被拒绝"
            );
        }

        // 超大小上限拒收
        let oversize_err = decode_base64_strict_with_limit("Zm9v", 2)
            .expect_err("超过上限的 base64 载荷必须被拒绝");
        assert!(oversize_err.contains("上限"));
    }

    #[test]
    fn entry_proof_is_private_single_use_and_bound_to_window_slug_path_and_host() {
        let entries = PluginUiEntries::default();
        let (id, proof) = entries
            .register_for_host("main", "zf-plugin://localhost/a/ui/index.html", "ssh:prod")
            .unwrap();
        assert_ne!(id, proof);
        let query = format!("zf_l2={id}");
        let resolve =
            |window, slug, path| entries.resolve_request_host(Some(&query), window, slug, path, false);
        assert_eq!(resolve("other", "a", "ui/index.html"), Err(StatusCode::FORBIDDEN));
        assert_eq!(resolve("main", "b", "ui/index.html"), Err(StatusCode::FORBIDDEN));
        assert_eq!(resolve("main", "a", "ui/other.html"), Err(StatusCode::FORBIDDEN));
        // 首次合法消费返回绑定的远端 host_id 与一次性 proof
        assert_eq!(
            resolve("main", "a", "ui/index.html"),
            Ok(("ssh:prod".to_string(), Some(proof)))
        );
        // 再次使用同一一次性 token 必须拒绝（绝不回退 local）
        assert_eq!(resolve("main", "a", "ui/index.html"), Err(StatusCode::FORBIDDEN));
        // 随后的同 slug 子资源无 token 请求继续绑定同一远端 host_id
        assert_eq!(
            entries.resolve_request_host(None, "main", "a", "ui/app.js", false),
            Ok(("ssh:prod".to_string(), None))
        );
        // 未曾授权的 slug 子资源绝不回退 local
        assert_eq!(
            entries.resolve_request_host(None, "main", "unauth", "ui/app.js", false),
            Err(StatusCode::FORBIDDEN)
        );
        // 未知 token 或空 host_id 一律拒绝
        assert_eq!(
            entries.resolve_request_host(
                Some(&format!("zf_l2={}", Uuid::new_v4())),
                "main",
                "a",
                "ui/index.html",
                false
            ),
            Err(StatusCode::FORBIDDEN)
        );
        assert!(entries
            .register_for_host("main", "zf-plugin://localhost/a/ui/index.html", "  ")
            .is_err());
        // 重复 zf_l2 参数拒绝
        assert_eq!(
            entries.resolve_request_host(
                Some(&format!("zf_l2={id}&zf_l2={id}")),
                "main",
                "a",
                "ui/index.html",
                false
            ),
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn entry_registry_limits_expires_and_cancels_pending_requests() {
        let entries = PluginUiEntries::default();
        let url = "http://zf-plugin.localhost/a/ui/index.html";
        assert!(entries
            .register("main", &format!("{url}?zf_l2=other"))
            .is_err());
        let (id, _) = entries.register("main", url).unwrap();
        entries.cancel("other", id);
        assert!(entries.0.lock().unwrap().pending.contains_key(&id));
        entries.cancel("main", id);
        assert!(entries.0.lock().unwrap().pending.is_empty());
        let (expired, _) = entries.register("main", url).unwrap();
        entries
            .0
            .lock()
            .unwrap()
            .pending
            .get_mut(&expired)
            .unwrap()
            .created -= ENTRY_TTL;
        assert_eq!(
            entries.resolve_request_host(
                Some(&format!("zf_l2={expired}")),
                "main",
                "a",
                "ui/index.html",
                false
            ),
            Err(StatusCode::FORBIDDEN)
        );
        for _ in 0..MAX_PENDING_ENTRIES {
            entries.register("main", url).unwrap();
        }
        assert!(entries.register("main", url).is_err());
        for entry in entries.0.lock().unwrap().pending.values_mut() {
            entry.created -= ENTRY_TTL;
        }
        assert!(entries.register("main", url).is_ok());
        assert_eq!(entries.0.lock().unwrap().pending.len(), 1);
    }

    #[test]
    fn only_workbench_url_can_prepare_entries() {
        let accepts = |value| is_workbench_url(&tauri::Url::parse(value).unwrap());
        assert_eq!(accepts("http://localhost:1420/"), cfg!(dev));
        assert_eq!(accepts("tauri://localhost/index.html"), !cfg!(windows));
        assert_eq!(accepts("http://tauri.localhost/index.html"), cfg!(windows));
        assert!(!accepts("zf-plugin://localhost/a/ui/index.html"));
        assert!(!accepts("http://zf-plugin.localhost/index.html"));
        assert!(!accepts("https://example.org/"));
    }

    #[test]
    fn only_html_entry_gets_document_bridge_before_plugin_scripts() {
        let html = "\u{feff} \n<!DOCTYPE html><html><script>plugin()</script></html>";
        let bytes = html.as_bytes().to_vec();
        let proof = Uuid::new_v4();
        let entry = build_asset_response(
            "text/html; charset=utf-8",
            "",
            bytes.clone(),
            false,
            Some(proof),
        );
        let body = std::str::from_utf8(entry.body()).unwrap();
        assert!(body.starts_with("\u{feff} \n<!DOCTYPE html>"));
        assert!(body.contains(&format!(r#"data-proof="{proof}""#)));
        assert!(body.find("new MessageChannel()").unwrap() < body.find("plugin()").unwrap());
        for (mime, proof) in [("text/html", None), ("text/javascript", Some(proof))] {
            let res = build_asset_response(mime, "", bytes.clone(), false, proof);
            assert_eq!(res.body(), &bytes);
        }
        let head = build_asset_response("text/html", "", bytes, true, Some(proof));
        assert!(head.body().is_empty());
    }

    #[test]
    fn response_builders_and_error_sanitizer_enforce_security_headers_and_hide_host_paths() {
        let csp = build_plugin_csp_header(&[]);
        let ok_resp = build_asset_response(
            "text/html; charset=utf-8",
            &csp,
            b"<html></html>".to_vec(),
            false,
            None,
        );
        assert_eq!(ok_resp.status(), StatusCode::OK);
        assert_eq!(
            ok_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap(),
            csp.as_str()
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            ok_resp.headers().get(header::REFERRER_POLICY).unwrap(),
            "no-referrer"
        );
        assert_eq!(
            ok_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert_eq!(ok_resp.body(), b"<html></html>");

        let head_resp = build_asset_response(
            "text/html; charset=utf-8",
            &csp,
            b"<html></html>".to_vec(),
            true,
            None,
        );
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert!(head_resp.body().is_empty(), "HEAD 响应必须返回空 body");
        assert_eq!(
            head_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );

        // 错误响应统一安全头且绝不泄露 macOS/Linux/Windows/非标准顶层目录宿主机绝对路径
        for leaky in [
            "插件 `foo` 根目录 `/Users/alice/Library/ZeroFlow/plugins/foo` 不可访问",
            "无法打开 C:\\Users\\alice\\AppData\\ZeroFlow\\plugins\\foo\\ui\\index.html",
            "无法打开 D:\\ZeroFlow\\plugins\\foo\\ui\\index.html",
            "路径 /var/folders/xx/tmp/plugin/ui/a.js 不存在",
            "路径 /data/zeroflow/plugins/foo/ui/a.js 不存在",
            "路径 /Library/ZeroFlow/plugins/bar 不可访问",
            "路径 /nix/store/abc-plugin/ui/a.js 不存在",
        ] {
            let err_resp = build_error_response(StatusCode::FORBIDDEN, leaky);
            assert_eq!(err_resp.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                err_resp.headers().get(header::CONTENT_TYPE).unwrap(),
                "text/plain; charset=utf-8"
            );
            assert_eq!(
                err_resp
                    .headers()
                    .get(header::X_CONTENT_TYPE_OPTIONS)
                    .unwrap(),
                "nosniff"
            );
            let body_str = String::from_utf8(err_resp.body().clone()).unwrap();
            assert!(!body_str.contains("/Users/"), "泄露了 Unix 路径: {body_str}");
            assert!(!body_str.contains("C:\\"), "泄露了 Windows 路径: {body_str}");
            assert!(!body_str.contains("D:\\"), "泄露了 Windows D 盘路径: {body_str}");
            assert!(!body_str.contains("/var/"), "泄露了临时目录路径: {body_str}");
            assert!(!body_str.contains("/data/"), "泄露了 /data 路径: {body_str}");
            assert!(!body_str.contains("/Library/"), "泄露了 /Library 路径: {body_str}");
            assert!(!body_str.contains("/nix/"), "泄露了 /nix 路径: {body_str}");
        }

        // Minor 1: HEAD 错误响应也返回空 body（保留安全头）；405 响应附加 Allow: GET, HEAD
        let head_err = build_error_response_for_method(
            StatusCode::NOT_FOUND,
            "请求的插件 UI 资源不存在",
            true,
        );
        assert_eq!(head_err.status(), StatusCode::NOT_FOUND);
        assert!(head_err.body().is_empty(), "HEAD 错误响应必须返回空 body");
        assert_eq!(
            head_err
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            head_err.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );

        let method_err = build_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "仅支持 GET 与 HEAD 请求访问插件 UI 资源",
        );
        assert_eq!(method_err.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            method_err.headers().get(header::ALLOW).unwrap(),
            "GET, HEAD"
        );

        // 错误状态码分类覆盖 400 / 403 / 404 / 502 / 503，且屏蔽反引号动态文件名干扰并输出固定安全文案
        let (st_400, msg_400) = classify_asset_error("非法插件 UI slug `Bad`");
        assert_eq!(st_400, StatusCode::BAD_REQUEST);
        assert!(!msg_400.contains("Bad"), "错误响应不得回显动态片段: {msg_400}");

        assert_eq!(
            classify_asset_error("插件 `foo` 未处于活跃状态，拒绝提供 UI 静态资产").0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            classify_asset_error("拒绝读取：插件 `foo` UI 资产解析后逃逸出 `ui/` 目录").0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            classify_asset_error("插件 `foo` UI 静态资产 `ui/a.js` 不存在或不可访问").0,
            StatusCode::NOT_FOUND
        );
        // 反引号文件名含敏感状态关键词（未就绪 / 非法 / 越界）不得误判状态码
        let (st_404_kw1, msg_404_kw1) =
            classify_asset_error("插件 `foo` UI 静态资产 `ui/dist/未就绪.js` 不存在或不可访问");
        assert_eq!(st_404_kw1, StatusCode::NOT_FOUND);
        assert!(!msg_404_kw1.contains("未就绪.js"));
        assert_eq!(
            classify_asset_error("插件 `foo` UI 静态资产 `ui/dist/非法越界.js` 不存在").0,
            StatusCode::NOT_FOUND
        );

        // 远端建连态 / 中断 -> 503
        let (st_503_conn, msg_503_conn) =
            classify_asset_error("正在连接远端主机：dev-box.internal，请稍候重试");
        assert_eq!(st_503_conn, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!msg_503_conn.contains("dev-box.internal"));
        assert_eq!(
            classify_asset_error("远端窗口 `remote-ssh-1` 会话未就绪或已关闭").0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            classify_asset_error("HOST_OFFLINE: 远端主机 `ssh:box` 未连接").0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            classify_asset_error("远端 SSH 传输通道已中断").0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        // 远端响应反序列化失败 / 远端 RPC 执行异常 -> 502
        let (st_502_parse, msg_502_parse) = classify_asset_error(
            "解析远端 `resolve_plugin_ui_asset` 响应失败: missing field `body_base64`",
        );
        assert_eq!(st_502_parse, StatusCode::BAD_GATEWAY);
        assert!(!msg_502_parse.contains("body_base64"));
        assert_eq!(
            classify_asset_error("远端 RPC 执行失败: internal error").0,
            StatusCode::BAD_GATEWAY
        );
    }
}
