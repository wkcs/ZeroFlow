//! `zeroflow:host@1.0.0` 宿主逆向能力静态受保护插件（`zf.host.api`）。
//!
//! 安全模型：
//! - 身份唯一来源：内核强认证的 `call.meta.caller`（格式 `{name}@{version}#{tag}`），
//!   反查 `ZeroFlowZpfHost` 在插件装载时登记的 `AuthenticatedCaller`；
//! - 命名空间隔离：`storage-*` 与 `secret-*` 严格限定在调用方自身 `plugin_namespace(origin, name)`；
//! - 能力门禁：敏感操作要求调用方已授予对应权限（默认全部拒绝）；
//! - 工作区文件只读：严格拦截绝对路径、`..`、`\`、控制字符、符号链接逃逸与超限读取（上限 `1 MiB`）；
//! - 多宿主并发隔离：每个 `ZeroFlowZpfHost` 实例拥有独立的 `Arc<HostApiSharedState>`，
//!   仅在 `BOOT_LOCK` 串行窗口内绑定给对应的 `HostApiPlugin` 实例，运行时零全局状态共享。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use tokio::sync::broadcast;
pub use zf_contracts::zeroflow_host::host_api::{
    self, HostApi, KvEntry, LlmRequest, NotifyRequest,
};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_store::Store;
use zf_vault::SecretVault;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

use crate::plugin_config::{plugin_namespace, secret_vault_key};

/// 宿主逆向能力受保护静态插件名称（不暴露在 `list_plugins()`，禁止卸载）。
pub const HOST_API_PLUGIN_NAME: &str = "zf.host.api";

/// KV 键名最大字节长度。
pub const MAX_KV_KEY_LEN: usize = 256;

/// KV 单值最大字节长度（256 KiB）。
pub const MAX_KV_VALUE_BYTES: usize = 256 * 1024;

/// 单个插件命名空间允许的最大 KV 键数量。
pub const MAX_KV_KEYS_PER_NAMESPACE: usize = 512;

/// 工作区只读单文件上限（1 MiB）。
pub const MAX_WORKSPACE_READ_BYTES: u64 = 1024 * 1024;

pub(crate) const HOST_API_STATIC_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.host.api"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.host" = "^1.0"

[[provides]]
interface = "zeroflow.host/host-api@1.0.0"
"#;

tokio::task_local! {
    /// 经 `HostApiPlugin::invoke` 通过内核 `call.meta.caller` 强认证后的当前调用方身份。
    static CURRENT_CALLER: AuthenticatedCaller;
}

/// 由宿主在插件装载时登记的强认证调用方身份与已授予权限。
#[derive(Debug, Clone)]
pub struct AuthenticatedCaller {
    pub origin: String,
    pub name: String,
    pub permissions: toml::Table,
}

/// 宿主能力桥接接口：解耦 `zf-host` 与上层编排/运行时实现。
#[async_trait]
pub trait HostCapabilityBridge: Send + Sync {
    async fn flow_get(&self, flow_id: &str) -> std::result::Result<String, String>;
    async fn flow_list(&self, workspace_id: Option<&str>) -> std::result::Result<String, String>;
    async fn workspace_read_file(
        &self,
        workspace_id: &str,
        rel_path: &str,
    ) -> std::result::Result<String, String>;
    async fn workspace_diff(
        &self,
        _workspace_id: &str,
        _flow_id: Option<&str>,
    ) -> std::result::Result<String, String> {
        Err("当前宿主未接入工作区 Diff 查询能力".into())
    }
    async fn notify(&self, req: NotifyRequest) -> std::result::Result<(), String>;
    async fn llm_complete(&self, _req: LlmRequest) -> std::result::Result<String, String> {
        Err("当前宿主未接入模型补全能力".into())
    }
}

/// 基于 `Store` 与通知广播总线的默认能力桥接实现。
pub struct DefaultStoreCapabilityBridge {
    store: Arc<Store>,
    notify_tx: broadcast::Sender<Notification>,
}

impl DefaultStoreCapabilityBridge {
    pub fn new(store: Arc<Store>, notify_tx: broadcast::Sender<Notification>) -> Self {
        Self { store, notify_tx }
    }
}

fn validate_non_empty_id(raw: &str, label: &str) -> std::result::Result<(), String> {
    if raw.is_empty() || raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err(format!("{label} 不能为空或包含控制字符"));
    }
    Ok(())
}

/// 校验工作区相对路径：严格拒绝空串、控制字符、反斜杠、绝对路径与 `..`/`.` 组件。
fn validate_workspace_rel_path(rel_path: &str) -> std::result::Result<(), String> {
    if rel_path.is_empty() || rel_path.chars().any(char::is_control) {
        return Err("相对路径不能为空或包含控制字符".into());
    }
    if rel_path.contains('\\') {
        return Err("相对路径禁止包含反斜杠".into());
    }
    let path = Path::new(rel_path);
    if path.is_absolute() {
        return Err("禁止使用绝对路径读取工作区文件".into());
    }
    let mut has_component = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => has_component = true,
            Component::ParentDir | Component::CurDir | Component::RootDir | Component::Prefix(_) => {
                return Err("相对路径包含非法组件（禁止 ..、.、盘符或根路径）".into());
            }
        }
    }
    if !has_component {
        return Err("相对路径不能为空".into());
    }
    Ok(())
}

fn map_notify_kind(level: &str) -> NotifyKind {
    match level.trim().to_ascii_lowercase().as_str() {
        "approval" | "approval-requested" | "approval_requested" => NotifyKind::ApprovalRequested,
        "completed" | "flow-completed" | "flow_completed" | "ok" | "success" => {
            NotifyKind::FlowCompleted
        }
        "failed" | "flow-failed" | "flow_failed" | "error" => NotifyKind::FlowFailed,
        // 未知级别统一回退至 ReviewRequested，避免构造 Unknown 变体
        _ => NotifyKind::ReviewRequested,
    }
}

#[async_trait]
impl HostCapabilityBridge for DefaultStoreCapabilityBridge {
    async fn flow_get(&self, flow_id: &str) -> std::result::Result<String, String> {
        validate_non_empty_id(flow_id, "flow_id")?;
        let flow = self
            .store
            .get_flow(flow_id)
            .map_err(|e| format!("查询工作流 `{flow_id}` 失败: {e}"))?;
        serde_json::to_string(&flow).map_err(|e| format!("序列化工作流失败: {e}"))
    }

    async fn flow_list(&self, workspace_id: Option<&str>) -> std::result::Result<String, String> {
        let mut flows = match workspace_id {
            Some(ws_id) => {
                validate_non_empty_id(ws_id, "workspace_id")?;
                self.store
                    .list_flows_by_workspace(ws_id)
                    .map_err(|e| format!("查询工作区 `{ws_id}` 工作流列表失败: {e}"))?
            }
            None => {
                let workspaces = self
                    .store
                    .list_workspaces()
                    .map_err(|e| format!("查询工作区列表失败: {e}"))?;
                let mut all = Vec::new();
                for ws in workspaces {
                    let ws_flows = self
                        .store
                        .list_flows_by_workspace(&ws.id)
                        .map_err(|e| format!("查询工作区 `{}` 工作流列表失败: {e}", ws.id))?;
                    all.extend(ws_flows);
                }
                all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                all
            }
        };
        if workspace_id.is_some() {
            flows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        }
        serde_json::to_string(&flows).map_err(|e| format!("序列化工作流列表失败: {e}"))
    }

    async fn workspace_read_file(
        &self,
        workspace_id: &str,
        rel_path: &str,
    ) -> std::result::Result<String, String> {
        validate_non_empty_id(workspace_id, "workspace_id")?;
        validate_workspace_rel_path(rel_path)?;

        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| format!("查询工作区 `{workspace_id}` 失败: {e}"))?
            .ok_or_else(|| format!("工作区 `{workspace_id}` 不存在"))?;

        let canon_ws_root = fs::canonicalize(&ws.root_path)
            .map_err(|_| format!("工作区 `{workspace_id}` 根目录不可访问"))?;
        let candidate = canon_ws_root.join(rel_path);
        // 使用 canonicalize 拦截末级及中间目录符号链接逃逸出工作区根目录
        let canon_target = fs::canonicalize(&candidate)
            .map_err(|_| format!("工作区文件 `{rel_path}` 不存在或不可访问"))?;
        if !canon_target.starts_with(&canon_ws_root) {
            return Err(format!("拒绝读取：路径 `{rel_path}` 逃逸出工作区根目录"));
        }

        let file = File::open(&canon_target)
            .map_err(|_| format!("打开工作区文件 `{rel_path}` 失败"))?;
        let meta = file
            .metadata()
            .map_err(|_| format!("读取工作区文件 `{rel_path}` 元数据失败"))?;
        if !meta.is_file() {
            return Err(format!("拒绝读取：`{rel_path}` 不是普通文件"));
        }
        if meta.len() > MAX_WORKSPACE_READ_BYTES {
            return Err(format!(
                "工作区文件 `{rel_path}` 超过只读上限（最大 {MAX_WORKSPACE_READ_BYTES} 字节）"
            ));
        }

        // 以 take(上限 + 1) 二次限制，避免元数据检查与实际读取之间的 TOCTOU 扩容绕过
        let mut buf = Vec::new();
        file.take(MAX_WORKSPACE_READ_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|_| format!("读取工作区文件 `{rel_path}` 内容失败"))?;
        if buf.len() as u64 > MAX_WORKSPACE_READ_BYTES {
            return Err(format!(
                "工作区文件 `{rel_path}` 超过只读上限（最大 {MAX_WORKSPACE_READ_BYTES} 字节）"
            ));
        }
        String::from_utf8(buf).map_err(|_| format!("工作区文件 `{rel_path}` 不是合法 UTF-8 文本"))
    }

    async fn notify(&self, req: NotifyRequest) -> std::result::Result<(), String> {
        let note = Notification {
            kind: map_notify_kind(&req.level),
            flow_id: req.flow_id.unwrap_or_default(),
            workspace_name: "plugin".into(),
            title: req.title,
            summary: req.summary,
            action_id: None,
        };
        // 广播总线暂无订阅者时视为正常丢弃
        let _ = self.notify_tx.send(note);
        Ok(())
    }
}

/// 单个 `ZeroFlowZpfHost` 实例独享的 `zf.host.api` 共享运行态（`callers` 与 `ctx` 解耦，允许先装插件再挂服务）。
pub(crate) struct HostApiSharedState {
    ctx: RwLock<Option<Arc<HostApiContext>>>,
    callers: RwLock<BTreeMap<String, AuthenticatedCaller>>,
}

impl HostApiSharedState {
    pub(crate) fn new() -> Self {
        Self {
            ctx: RwLock::new(None),
            callers: RwLock::new(BTreeMap::new()),
        }
    }

    pub(crate) fn set_context(&self, ctx: Arc<HostApiContext>) {
        *self.ctx.write().unwrap_or_else(|p| p.into_inner()) = Some(ctx);
    }

    pub(crate) fn get_context(&self) -> Option<Arc<HostApiContext>> {
        self.ctx.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn register_caller(&self, caller: AuthenticatedCaller) {
        self.callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(caller.name.clone(), caller);
    }

    pub(crate) fn unregister_caller(&self, name: &str) -> Option<AuthenticatedCaller> {
        self.callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(name)
    }

    pub(crate) fn unregister_caller_if_origin(
        &self,
        name: &str,
        origin: &str,
    ) -> Option<AuthenticatedCaller> {
        let mut guard = self.callers.write().unwrap_or_else(|p| p.into_inner());
        if guard.get(name).is_some_and(|c| c.origin == origin) {
            guard.remove(name)
        } else {
            None
        }
    }

    pub(crate) fn get_caller(&self, name: &str) -> Option<AuthenticatedCaller> {
        self.callers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(name)
            .cloned()
    }
}

/// `BOOT_LOCK` 保护的启动期临时传递槽位（`HostApiPlugin::init` 立即 `take()`，运行时无全局状态）。
pub(crate) static PENDING_HOST_API_STATE: Mutex<Option<Arc<HostApiSharedState>>> = Mutex::new(None);

/// `zf.host.api` 执行所需的宿主依赖上下文。
pub struct HostApiContext {
    pub store: Arc<Store>,
    pub secrets: SecretVault,
    pub bridge: Arc<dyn HostCapabilityBridge>,
}

impl HostApiContext {
    pub fn new(
        store: Arc<Store>,
        secrets: SecretVault,
        bridge: Arc<dyn HostCapabilityBridge>,
    ) -> Self {
        Self {
            store,
            secrets,
            bridge,
        }
    }
}

/// 从内核强认证的 `call.meta.caller`（格式 `{name}@{version}#{tag}`）解析直接调用方插件名。
///
/// 因 scoped 插件（如 `@scope/pkg@1.2.3#local`）含有前导 `@`，必须先 `rsplit_once('#')` 再 `rsplit_once('@')`。
pub fn parse_caller_plugin_name(raw_caller: &str) -> Option<&str> {
    if raw_caller.is_empty()
        || raw_caller.trim() != raw_caller
        || raw_caller.chars().any(char::is_control)
    {
        return None;
    }
    let (name_and_ver, tag) = raw_caller.rsplit_once('#')?;
    if tag.is_empty()
        || tag.contains('#')
        || tag.chars().any(char::is_whitespace)
        || name_and_ver.contains('#')
    {
        return None;
    }
    let (name, version) = name_and_ver.rsplit_once('@')?;
    if name.is_empty() || name == "@" || version.is_empty() || version.contains('@') {
        return None;
    }
    if name.chars().any(char::is_whitespace) || version.chars().any(char::is_whitespace) {
        return None;
    }
    if version.contains('/') || !version.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    Some(name)
}

fn validate_kv_key(key: &str) -> std::result::Result<(), String> {
    if key.is_empty() {
        return Err("KV 键名不能为空".into());
    }
    if key.len() > MAX_KV_KEY_LEN {
        return Err(format!("KV 键名长度超过上限（最大 {MAX_KV_KEY_LEN} 字节）"));
    }
    if key.chars().any(char::is_control) {
        return Err("KV 键名禁止包含控制字符".into());
    }
    Ok(())
}

fn validate_kv_prefix(prefix: &str) -> std::result::Result<(), String> {
    if prefix.len() > MAX_KV_KEY_LEN {
        return Err(format!(
            "KV 前缀长度超过上限（最大 {MAX_KV_KEY_LEN} 字节）"
        ));
    }
    if prefix.chars().any(char::is_control) {
        return Err("KV 前缀禁止包含控制字符".into());
    }
    Ok(())
}

fn validate_kv_value(value_json: &str) -> std::result::Result<(), String> {
    if value_json.len() > MAX_KV_VALUE_BYTES {
        return Err(format!(
            "KV 单值大小超过上限（最大 {MAX_KV_VALUE_BYTES} 字节）"
        ));
    }
    Ok(())
}

fn validate_secret_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() || name.trim() != name {
        return Err("密钥名不能为空或包含首尾空白".into());
    }
    if name.len() > MAX_KV_KEY_LEN {
        return Err(format!("密钥名长度超过上限（最大 {MAX_KV_KEY_LEN} 字节）"));
    }
    if name.contains(':') || name.chars().any(char::is_control) {
        return Err("密钥名禁止包含冒号或控制字符".into());
    }
    Ok(())
}

/// 校验 `[permissions].secrets`：仅允许 `true`、`["*"]` 或包含目标键名的字符串数组；默认拒绝。
fn check_secret_permission(perms: &toml::Table, key: &str) -> bool {
    match perms.get("secrets") {
        Some(toml::Value::Boolean(allowed)) => *allowed,
        Some(toml::Value::Array(arr)) => arr
            .iter()
            .filter_map(toml::Value::as_str)
            .any(|item| item == "*" || item == key),
        _ => false,
    }
}

/// 对齐 `zpf-kernel/src/grants.rs` `[permissions]` 约定检查宿主能力授权。
fn has_host_capability(perms: &toml::Table, candidates: &[&str], nested_key: &[&str]) -> bool {
    if let Some(arr) = perms.get("host").and_then(toml::Value::as_array) {
        if arr
            .iter()
            .filter_map(toml::Value::as_str)
            .any(|item| candidates.contains(&item))
        {
            return true;
        }
    }
    if let Some(mut cur) = perms.get("host").and_then(toml::Value::as_table) {
        if let Some((last, parents)) = nested_key.split_last() {
            let mut valid = true;
            for p in parents {
                match cur.get(*p).and_then(toml::Value::as_table) {
                    Some(next) => cur = next,
                    None => {
                        valid = false;
                        break;
                    }
                }
            }
            if valid && cur.get(*last).and_then(toml::Value::as_bool) == Some(true) {
                return true;
            }
        }
    }
    let dotted = format!("host.{}", nested_key.join("."));
    perms.get(&dotted).and_then(toml::Value::as_bool) == Some(true)
}

fn has_non_empty_string_array(val: Option<&toml::Value>) -> bool {
    val.and_then(toml::Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())))
}

fn check_workspace_read_permission(perms: &toml::Table) -> bool {
    if has_non_empty_string_array(perms.get("fs.read")) {
        return true;
    }
    if let Some(fs_tbl) = perms.get("fs").and_then(toml::Value::as_table) {
        if has_non_empty_string_array(fs_tbl.get("read")) {
            return true;
        }
    }
    has_host_capability(
        perms,
        &["workspace:read", "host:workspace:read"],
        &["workspace", "read"],
    )
}

fn check_flow_read_permission(perms: &toml::Table) -> bool {
    has_host_capability(perms, &["host:flow:read", "flow:read"], &["flow", "read"])
}

fn check_notify_permission(perms: &toml::Table) -> bool {
    has_host_capability(perms, &["host:notify", "notify"], &["notify"])
}

fn check_llm_permission(perms: &toml::Table) -> bool {
    has_host_capability(perms, &["host:llm", "llm"], &["llm"])
}

fn current_caller() -> zpf_sdk::Result<AuthenticatedCaller> {
    CURRENT_CALLER
        .try_with(Clone::clone)
        .map_err(|_| Error::new(ErrorCode::PermissionDenied, "缺少已认证的调用方上下文"))
}

struct HostApiImpl {
    api_ctx: Arc<HostApiContext>,
}

#[zpf_sdk::async_trait]
impl HostApi for HostApiImpl {
    async fn storage_get(&self, key: String) -> zpf_sdk::Result<WitResult<Option<String>, String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_kv_key(&key) {
            return Ok(WitResult::Err(msg));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        match self.api_ctx.store.plugin_kv_get(&ns, &key) {
            Ok(v) => Ok(WitResult::Ok(v)),
            Err(e) => Ok(WitResult::Err(format!("读取插件 KV 失败: {e}"))),
        }
    }

    async fn storage_set(
        &self,
        key: String,
        value_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_kv_key(&key) {
            return Ok(WitResult::Err(msg));
        }
        if let Err(msg) = validate_kv_value(&value_json) {
            return Ok(WitResult::Err(msg));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        let exists = match self.api_ctx.store.plugin_kv_get(&ns, &key) {
            Ok(v) => v.is_some(),
            Err(e) => return Ok(WitResult::Err(format!("检查插件 KV 键失败: {e}"))),
        };
        if !exists {
            let count = match self.api_ctx.store.plugin_kv_list_prefix(&ns, "") {
                Ok(items) => items.len(),
                Err(e) => return Ok(WitResult::Err(format!("统计插件 KV 键数失败: {e}"))),
            };
            if count >= MAX_KV_KEYS_PER_NAMESPACE {
                return Ok(WitResult::Err(format!(
                    "插件 KV 键数量超过上限（最多 {MAX_KV_KEYS_PER_NAMESPACE} 个键）"
                )));
            }
        }
        match self.api_ctx.store.plugin_kv_set(&ns, &key, &value_json) {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(format!("写入插件 KV 失败: {e}"))),
        }
    }

    async fn storage_delete(&self, key: String) -> zpf_sdk::Result<WitResult<(), String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_kv_key(&key) {
            return Ok(WitResult::Err(msg));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        match self.api_ctx.store.plugin_kv_delete(&ns, &key) {
            Ok(_) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(format!("删除插件 KV 失败: {e}"))),
        }
    }

    async fn storage_list(
        &self,
        prefix: String,
    ) -> zpf_sdk::Result<WitResult<Vec<KvEntry>, String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_kv_prefix(&prefix) {
            return Ok(WitResult::Err(msg));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        match self.api_ctx.store.plugin_kv_list_prefix(&ns, &prefix) {
            Ok(items) => Ok(WitResult::Ok(
                items
                    .into_iter()
                    .map(|(key, value_json)| KvEntry { key, value_json })
                    .collect(),
            )),
            Err(e) => Ok(WitResult::Err(format!("列举插件 KV 失败: {e}"))),
        }
    }

    async fn secret_get(&self, name: String) -> zpf_sdk::Result<WitResult<Option<String>, String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_secret_name(&name) {
            return Ok(WitResult::Err(msg));
        }
        if !check_secret_permission(&caller.permissions, &name) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 未获授权读取密钥 `{name}`",
                caller.name
            )));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        let vault_key = secret_vault_key(&ns, &name);
        match self.api_ctx.secrets.get(&vault_key) {
            Ok(val) => Ok(WitResult::Ok(val)),
            Err(_) => Ok(WitResult::Err(format!("读取插件密钥 `{name}` 失败"))),
        }
    }

    async fn secret_set(
        &self,
        name: String,
        value: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_secret_name(&name) {
            return Ok(WitResult::Err(msg));
        }
        if !check_secret_permission(&caller.permissions, &name) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 未获授权写入密钥 `{name}`",
                caller.name
            )));
        }
        if value.is_empty() {
            return Ok(WitResult::Err("密钥值不能为空".into()));
        }
        let ns = plugin_namespace(&caller.origin, &caller.name);
        let vault_key = secret_vault_key(&ns, &name);
        // 严禁在错误中泄漏 value 明文
        match self.api_ctx.secrets.set(&vault_key, &value) {
            Ok(_) => Ok(WitResult::Ok(())),
            Err(_) => Ok(WitResult::Err(format!("写入插件密钥 `{name}` 失败"))),
        }
    }

    async fn workspace_read_file(
        &self,
        workspace_id: String,
        rel_path: String,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let caller = current_caller()?;
        if !check_workspace_read_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少工作区只读权限（fs.read 或 host:workspace:read）",
                caller.name
            )));
        }
        match self
            .api_ctx
            .bridge
            .workspace_read_file(&workspace_id, &rel_path)
            .await
        {
            Ok(content) => Ok(WitResult::Ok(content)),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }

    async fn workspace_diff(
        &self,
        workspace_id: String,
        flow_id: Option<String>,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let caller = current_caller()?;
        if !check_workspace_read_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少工作区只读权限（fs.read 或 host:workspace:read）",
                caller.name
            )));
        }
        match self
            .api_ctx
            .bridge
            .workspace_diff(&workspace_id, flow_id.as_deref())
            .await
        {
            Ok(diff) => Ok(WitResult::Ok(diff)),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }

    async fn flow_get(&self, flow_id: String) -> zpf_sdk::Result<WitResult<String, String>> {
        let caller = current_caller()?;
        if !check_flow_read_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少工作流只读权限（host:flow:read）",
                caller.name
            )));
        }
        match self.api_ctx.bridge.flow_get(&flow_id).await {
            Ok(json) => Ok(WitResult::Ok(json)),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }

    async fn flow_list(
        &self,
        workspace_id: Option<String>,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let caller = current_caller()?;
        if !check_flow_read_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少工作流只读权限（host:flow:read）",
                caller.name
            )));
        }
        match self.api_ctx.bridge.flow_list(workspace_id.as_deref()).await {
            Ok(json) => Ok(WitResult::Ok(json)),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }

    async fn notify(&self, req: NotifyRequest) -> zpf_sdk::Result<WitResult<(), String>> {
        let caller = current_caller()?;
        if !check_notify_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少通知权限（host:notify）",
                caller.name
            )));
        }
        match self.api_ctx.bridge.notify(req).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }

    async fn llm_complete(&self, req: LlmRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        let caller = current_caller()?;
        if !check_llm_permission(&caller.permissions) {
            return Ok(WitResult::Err(format!(
                "权限拒绝：插件 `{}` 缺少模型调用权限（host:llm）",
                caller.name
            )));
        }
        match self.api_ctx.bridge.llm_complete(req).await {
            Ok(text) => Ok(WitResult::Ok(text)),
            Err(msg) => Ok(WitResult::Err(msg)),
        }
    }
}

/// 静态受保护宿主插件 `zf.host.api`。
pub struct HostApiPlugin {
    host_ctx: HostContext,
    state: Arc<HostApiSharedState>,
}

#[zpf_sdk::async_trait]
impl Plugin for HostApiPlugin {
    async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
        let state = PENDING_HOST_API_STATE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .ok_or_else(|| Error::internal("zf.host.api 未收到宿主隔离运行态绑定"))?;
        ctx.register(host_api::INTERFACE, &host_api::register_attributes())?;
        Ok(Self {
            host_ctx: ctx.clone(),
            state,
        })
    }

    async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
        let raw_caller = call.meta.caller.as_deref().ok_or_else(|| {
            Error::new(ErrorCode::PermissionDenied, "拒绝调用：缺少内核认证的调用方身份")
        })?;
        let plugin_name = parse_caller_plugin_name(raw_caller).ok_or_else(|| {
            Error::new(
                ErrorCode::PermissionDenied,
                format!("拒绝调用：无法解析调用方身份 `{raw_caller}`"),
            )
        })?;
        let caller = self.state.get_caller(plugin_name).ok_or_else(|| {
            Error::new(
                ErrorCode::PermissionDenied,
                format!("拒绝调用：插件 `{plugin_name}` 未在宿主登记或已卸载"),
            )
        })?;
        let api_ctx = self
            .state
            .get_context()
            .ok_or_else(|| Error::unavailable("宿主逆向能力服务尚未挂载"))?;
        let server = host_api::serve_host_api(&self.host_ctx, HostApiImpl { api_ctx });
        CURRENT_CALLER.scope(caller, server.dispatch(call)).await
    }
}

pub static HOST_API_STATIC: StaticPlugin =
    static_plugin::<HostApiPlugin>(HOST_API_STATIC_MANIFEST);

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use zf_contracts::zeroflow_host::host_api::HostApiClient;
    use zf_store::{FlowRecord, WorkspaceRecord};

    use crate::zpf_host::{ZeroFlowZpfHost, ZF_PUBLISHER};

    fn make_bridge(
        ws_root: &Path,
    ) -> (
        Arc<Store>,
        SecretVault,
        broadcast::Sender<Notification>,
        broadcast::Receiver<Notification>,
        Arc<DefaultStoreCapabilityBridge>,
        tempfile::TempDir,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let secrets = SecretVault::new(tmp.path().join("secrets"));
        let (tx, rx) = broadcast::channel(16);
        let ws = WorkspaceRecord {
            id: "ws-1".into(),
            name: "测试工作区".into(),
            root_path: ws_root.display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 1,
            skills: vec![],
            mcps: vec![],
            hooks: vec![],
            cli_tools: vec![],
            env: BTreeMap::new(),
            created_at: "2026-12-31T00:00:00Z".into(),
        };
        store.upsert_workspace(&ws).unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-1".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "wf-1".into(),
                workflow_name: "demo".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "name: demo".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                created_at: "2026-12-31T00:00:00Z".into(),
                updated_at: "2026-12-31T00:00:00Z".into(),
            })
            .unwrap();
        let bridge = Arc::new(DefaultStoreCapabilityBridge::new(store.clone(), tx.clone()));
        (store, secrets, tx, rx, bridge, tmp)
    }

    #[test]
    fn parse_caller_plugin_name_handles_scoped_regular_and_invalid() {
        assert_eq!(
            parse_caller_plugin_name("@scope/pkg@1.2.3#local"),
            Some("@scope/pkg")
        );
        assert_eq!(
            parse_caller_plugin_name("@scope/pkg@1.2.3-beta.1#npm"),
            Some("@scope/pkg")
        );
        assert_eq!(
            parse_caller_plugin_name("zf.demo@0.1.0#7q3kx2ab"),
            Some("zf.demo")
        );
        for bad in [
            "",
            "zf.demo",
            "zf.demo@0.1.0",
            "zf.demo@0.1.0#",
            "@scope/pkg#local",
            "@0.1.0#local",
            "zf.demo@#local",
            "zf.demo@abc#local",
            "zf.demo@0.1.0#a#b",
            " zf.demo@0.1.0#local",
            "zf.demo@0.1.0#local\n",
        ] {
            assert_eq!(parse_caller_plugin_name(bad), None, "应当拒绝非法 caller: {bad:?}");
        }
    }

    #[tokio::test]
    async fn default_bridge_reads_flows_notifications_and_blocks_path_escapes() {
        let ws_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        fs::write(ws_dir.path().join("README.md"), "hello world").unwrap();
        fs::write(outside_dir.path().join("secret.txt"), "top-secret").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(
            outside_dir.path().join("secret.txt"),
            ws_dir.path().join("escape_link.txt"),
        )
        .unwrap();

        let (_store, _secrets, _tx, mut rx, bridge, _tmp) = make_bridge(ws_dir.path());

        let flow_json = bridge.flow_get("flow-1").await.unwrap();
        assert!(flow_json.contains("flow-1"));
        let flows_json = bridge.flow_list(Some("ws-1")).await.unwrap();
        assert!(flows_json.contains("flow-1"));
        let all_flows_json = bridge.flow_list(None).await.unwrap();
        assert!(all_flows_json.contains("flow-1"));

        let content = bridge
            .workspace_read_file("ws-1", "README.md")
            .await
            .unwrap();
        assert_eq!(content, "hello world");

        // 拦截绝对路径、..、反斜杠、控制字符与符号链接逃逸
        for bad in [
            "../secret.txt",
            "sub/../../secret.txt",
            "/etc/passwd",
            "a\\b.txt",
            "README.md\0.txt",
            "README.md\n",
            "",
        ] {
            assert!(
                bridge.workspace_read_file("ws-1", bad).await.is_err(),
                "应当拒绝非法路径: {bad:?}"
            );
        }

        #[cfg(unix)]
        assert!(
            bridge
                .workspace_read_file("ws-1", "escape_link.txt")
                .await
                .is_err(),
            "应当拒绝符号链接逃逸"
        );

        // 超过 1 MiB 拒绝读取
        let big = vec![b'a'; (MAX_WORKSPACE_READ_BYTES + 1) as usize];
        fs::write(ws_dir.path().join("big.txt"), big).unwrap();
        assert!(bridge.workspace_read_file("ws-1", "big.txt").await.is_err());

        // notify 映射与广播
        bridge
            .notify(NotifyRequest {
                level: "approval-requested".into(),
                title: "需要审批".into(),
                summary: "请确认".into(),
                flow_id: Some("flow-1".into()),
            })
            .await
            .unwrap();
        let note = rx.recv().await.unwrap();
        assert!(matches!(note.kind, NotifyKind::ApprovalRequested));
        assert_eq!(note.flow_id, "flow-1");
        assert_eq!(note.title, "需要审批");

        // 默认未接入能力返回清晰中文错误
        assert!(bridge.workspace_diff("ws-1", None).await.is_err());
        assert!(bridge
            .llm_complete(LlmRequest {
                runtime_id: None,
                model: None,
                system_prompt: None,
                prompt: "hi".into(),
            })
            .await
            .is_err());
    }

    #[tokio::test]
    async fn host_api_enforces_kv_limits_and_permission_gates() {
        let ws_dir = tempfile::tempdir().unwrap();
        fs::write(ws_dir.path().join("doc.txt"), "doc-content").unwrap();
        let (store, secrets, _tx, mut rx, bridge, _tmp) = make_bridge(ws_dir.path());
        let api_ctx = Arc::new(HostApiContext::new(store, secrets, bridge));
        let imp = HostApiImpl { api_ctx };

        // 1. 插件 A（无高危权限）只能操作自身 KV，其他敏感能力全部被拒
        let caller_a = AuthenticatedCaller {
            origin: "npm:@acme/alpha".into(),
            name: "@acme/alpha".into(),
            permissions: toml::Table::new(),
        };
        let caller_b = AuthenticatedCaller {
            origin: "npm:@acme/beta".into(),
            name: "@acme/beta".into(),
            permissions: toml::from_str(
                r#"
secrets = ["api_key"]
"fs.read" = ["$WORKSPACE"]
host = ["host:flow:read", "host:notify", "host:llm"]
"#,
            )
            .unwrap(),
        };

        CURRENT_CALLER
            .scope(caller_a.clone(), async {
                assert!(matches!(
                    imp.storage_set("k1".into(), r#"{"v":"a"}"#.into()).await.unwrap(),
                    WitResult::Ok(())
                ));
                assert!(matches!(
                    imp.storage_get("k1".into()).await.unwrap(),
                    WitResult::Ok(Some(ref s)) if s == r#"{"v":"a"}"#
                ));
                // 非法 KV 键与超限值被拒
                assert!(matches!(imp.storage_set("".into(), "1".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(imp.storage_set("a\nb".into(), "1".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(
                    imp.storage_set("k".repeat(MAX_KV_KEY_LEN + 1), "1".into()).await.unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.storage_set("big".into(), "x".repeat(MAX_KV_VALUE_BYTES + 1)).await.unwrap(),
                    WitResult::Err(_)
                ));
                // 未授权密钥/文件/工作流/通知/LLM 全部拒绝
                assert!(matches!(imp.secret_set("api_key".into(), "sec".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(imp.secret_get("api_key".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(
                    imp.workspace_read_file("ws-1".into(), "doc.txt".into()).await.unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.workspace_diff("ws-1".into(), None).await.unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(imp.flow_get("flow-1".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(imp.flow_list(None).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(
                    imp.notify(NotifyRequest {
                        level: "info".into(),
                        title: "t".into(),
                        summary: "s".into(),
                        flow_id: None,
                    })
                    .await
                    .unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.llm_complete(LlmRequest {
                        runtime_id: None,
                        model: None,
                        system_prompt: None,
                        prompt: "hi".into(),
                    })
                    .await
                    .unwrap(),
                    WitResult::Err(_)
                ));
            })
            .await;

        // 2. 插件 B 无法读取 A 的 KV；白名单密钥可读写、非白名单密钥被拒
        CURRENT_CALLER
            .scope(caller_b.clone(), async {
                assert!(matches!(imp.storage_get("k1".into()).await.unwrap(), WitResult::Ok(None)));
                assert!(matches!(
                    imp.secret_set("api_key".into(), "beta-secret-val".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
                assert!(matches!(
                    imp.secret_get("api_key".into()).await.unwrap(),
                    WitResult::Ok(Some(ref s)) if s == "beta-secret-val"
                ));
                // 白名单外密钥被拒
                assert!(matches!(imp.secret_get("other_key".into()).await.unwrap(), WitResult::Err(_)));
                // 含冒号密钥名被拒
                assert!(matches!(imp.secret_set("a:b".into(), "v".into()).await.unwrap(), WitResult::Err(_)));
                // 已授权工作区读/流读/通知可用
                assert!(matches!(
                    imp.workspace_read_file("ws-1".into(), "doc.txt".into()).await.unwrap(),
                    WitResult::Ok(ref s) if s == "doc-content"
                ));
                assert!(matches!(
                    imp.flow_get("flow-1".into()).await.unwrap(),
                    WitResult::Ok(ref s) if s.contains("flow-1")
                ));
                assert!(matches!(
                    imp.notify(NotifyRequest {
                        level: "flow-completed".into(),
                        title: "完成".into(),
                        summary: "ok".into(),
                        flow_id: Some("flow-1".into()),
                    })
                    .await
                    .unwrap(),
                    WitResult::Ok(())
                ));
            })
            .await;
        let note = rx.recv().await.unwrap();
        assert!(matches!(note.kind, NotifyKind::FlowCompleted));

        // 3. 单命名空间最多 512 个键（第 513 个新键被拒，覆盖已有键仍允许）
        let caller_cap = AuthenticatedCaller {
            origin: "npm:@acme/cap".into(),
            name: "@acme/cap".into(),
            permissions: toml::Table::new(),
        };
        CURRENT_CALLER
            .scope(caller_cap, async {
                for i in 0..MAX_KV_KEYS_PER_NAMESPACE {
                    assert!(matches!(
                        imp.storage_set(format!("k{i}"), format!("{i}")).await.unwrap(),
                        WitResult::Ok(())
                    ));
                }
                assert!(matches!(
                    imp.storage_set("overflow".into(), "1".into()).await.unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.storage_set("k0".into(), "updated".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
                let listed = imp.storage_list("k10".into()).await.unwrap();
                assert!(matches!(listed, WitResult::Ok(ref v) if !v.is_empty()));
                assert!(matches!(
                    imp.storage_delete("k0".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
                assert!(matches!(
                    imp.storage_set("overflow".into(), "1".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
            })
            .await;
    }

    const TEST_CALLER_A_MANIFEST: &str = r#"
schema = 1
[plugin]
name = "zf.test.hostcaller.a"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"
[runtime]
loader = "native"
[contracts]
"zeroflow.host" = "^1.0"
[[requires]]
interface = "zeroflow.host/host-api@^1.0"
"#;

    const TEST_CALLER_B_MANIFEST: &str = r#"
schema = 1
[plugin]
name = "zf.test.hostcaller.b"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"
[runtime]
loader = "native"
[contracts]
"zeroflow.host" = "^1.0"
[[requires]]
interface = "zeroflow.host/host-api@^1.0"
"#;

    static TEST_CALLER_A_CTX: Mutex<Option<HostContext>> = Mutex::new(None);
    static TEST_CALLER_B_CTX: Mutex<Option<HostContext>> = Mutex::new(None);
    static TEST_HOST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct TestCallerAPlugin;
    #[zpf_sdk::async_trait]
    impl Plugin for TestCallerAPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            *TEST_CALLER_A_CTX.lock().unwrap() = Some(ctx.clone());
            Ok(Self)
        }
        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            Err(Error::invalid_argument(call.method))
        }
    }

    struct TestCallerBPlugin;
    #[zpf_sdk::async_trait]
    impl Plugin for TestCallerBPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            *TEST_CALLER_B_CTX.lock().unwrap() = Some(ctx.clone());
            Ok(Self)
        }
        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            Err(Error::invalid_argument(call.method))
        }
    }

    static TEST_CALLER_A_STATIC: StaticPlugin =
        static_plugin::<TestCallerAPlugin>(TEST_CALLER_A_MANIFEST);
    static TEST_CALLER_B_STATIC: StaticPlugin =
        static_plugin::<TestCallerBPlugin>(TEST_CALLER_B_MANIFEST);

    #[tokio::test]
    async fn zf_host_api_isolates_plugins_and_concurrent_host_instances() {
        let _guard = TEST_HOST_LOCK.lock().await;

        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let store1 = Arc::new(Store::open_in_memory().unwrap());
        let store2 = Arc::new(Store::open_in_memory().unwrap());
        let secrets1 = SecretVault::new(dir1.path().join("secrets"));
        let secrets2 = SecretVault::new(dir2.path().join("secrets"));

        // 并发启动两个独立宿主实例，并分别捕获对应静态调用方插件的 HostContext
        let host1 = ZeroFlowZpfHost::boot_with_extra_plugins(
            dir1.path(),
            dir1.path(),
            &dir1.path().join("market"),
            &[
                ("zf.test.hostcaller.a", &TEST_CALLER_A_STATIC),
                ("zf.test.hostcaller.b", &TEST_CALLER_B_STATIC),
            ],
        )
        .await
        .unwrap();
        let h1_a_ctx = TEST_CALLER_A_CTX.lock().unwrap().take().unwrap();
        let h1_b_ctx = TEST_CALLER_B_CTX.lock().unwrap().take().unwrap();

        let host2 = ZeroFlowZpfHost::boot_with_extra_plugins(
            dir2.path(),
            dir2.path(),
            &dir2.path().join("market"),
            &[("zf.test.hostcaller.a", &TEST_CALLER_A_STATIC)],
        )
        .await
        .unwrap();
        let h2_a_ctx = TEST_CALLER_A_CTX.lock().unwrap().take().unwrap();

        // zf.host.api 必须隐藏且禁止卸载/移除
        assert!(!host1.list_plugins().iter().any(|p| p.name == HOST_API_PLUGIN_NAME));
        assert!(host1.unload_plugin(HOST_API_PLUGIN_NAME).await.is_err());
        assert!(host1.uninstall_plugin(HOST_API_PLUGIN_NAME).await.is_err());

        host1.attach_host_services(store1.clone(), secrets1.clone(), None);
        host2.attach_host_services(store2.clone(), secrets2.clone(), None);

        let h1_a_client = HostApiClient::lookup(&h1_a_ctx, None).unwrap();
        let h1_b_client = HostApiClient::lookup(&h1_b_ctx, None).unwrap();
        let h2_a_client = HostApiClient::lookup(&h2_a_ctx, None).unwrap();

        // 未登记调用方身份时，内核路由进入 zf.host.api 后应被 PermissionDenied 拒绝
        let err = h1_a_client
            .storage_get("shared".into(), InvokeOpts::default())
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);

        // 分别登记调用方权限（A 拥有 secrets = true；B 无 secrets）
        host1.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.a".into(),
            permissions: toml::from_str("secrets = true\n").unwrap(),
        });
        host1.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.b".into(),
            permissions: toml::Table::new(),
        });
        host2.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.a".into(),
            permissions: toml::from_str("secrets = true\n").unwrap(),
        });

        // 在 host1 与 host2 分别写入同名 KV 与 Secret，验证完全隔离不串扰
        assert!(matches!(
            h1_a_client
                .storage_set("shared".into(), r#"{"host":1}"#.into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));
        assert!(matches!(
            h1_a_client
                .secret_set("tok".into(), "host1-secret".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));
        assert!(matches!(
            h2_a_client
                .storage_set("shared".into(), r#"{"host":2}"#.into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));
        assert!(matches!(
            h2_a_client
                .secret_set("tok".into(), "host2-secret".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));

        // 插件 B 无法读到插件 A 的 KV；也无权读 secret
        assert!(matches!(
            h1_b_client
                .storage_get("shared".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(None)
        ));
        assert!(matches!(
            h1_b_client
                .secret_get("tok".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Err(_)
        ));

        // 两个宿主实例之间互不覆盖
        assert!(matches!(
            h1_a_client
                .storage_get("shared".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == r#"{"host":1}"#
        ));
        assert!(matches!(
            h2_a_client
                .storage_get("shared".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == r#"{"host":2}"#
        ));
        assert!(matches!(
            h1_a_client
                .secret_get("tok".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == "host1-secret"
        ));
        assert!(matches!(
            h2_a_client
                .secret_get("tok".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == "host2-secret"
        ));

        host1.shutdown().await;
        host2.shutdown().await;
    }
}
