//! `zeroflow:host@1.0.0` 宿主逆向能力静态受保护插件（`zf.host.api`）。
//!
//! 安全模型：
//! - 身份唯一来源：内核强认证的 `call.meta.caller`（格式 `{name}@{version}#{tag}`），
//!   解析为 `(name, version, tag)` 后精确反查 `ZeroFlowZpfHost` 登记的 `AuthenticatedCaller`；
//! - 防同名多来源/多版本覆盖：同一 `(name, version, tag)` 出现不同 `origin` 时立即置为歧义态（fail-closed）；
//! - 命名空间隔离：`storage-*` 与 `secret-*` 严格限定在调用方自身 `plugin_namespace(storage_origin, name)`；
//! - 能力门禁：敏感操作要求调用方经 `declared ∩ granted` 求交后具备对应权限（默认全部拒绝）；
//! - 工作区文件只读：严格拦截绝对路径、`..`、`\`、控制字符、符号链接逃逸与超限读取（上限 `1 MiB`）；
//! - 多宿主并发隔离：每个 `ZeroFlowZpfHost` 实例拥有独立的 `Arc<HostApiSharedState>`，
//!   仅在 `BOOT_LOCK` 串行窗口内绑定给对应的 `HostApiPlugin` 实例，运行时零全局状态共享。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::broadcast;
pub use zf_contracts::zeroflow_host::host_api::{
    self, HostApi, KvEntry, LlmRequest, NotifyRequest,
};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_store::Store;
use zf_vault::SecretVault;
use zpf_codec::WitResult;
use zpf_kernel::ids::{short_fingerprint, PluginOrigin};
use zpf_sdk::prelude::*;

use crate::plugin_config::{plugin_namespace, secret_vault_key, secret_vault_prefix};

/// 宿主逆向能力受保护静态插件名称（不暴露在 `list_plugins()`，禁止卸载）。
pub const HOST_API_PLUGIN_NAME: &str = "zf.host.api";

/// KV 键名最大字节长度。
pub const MAX_KV_KEY_LEN: usize = 256;

/// KV 单值最大字节长度（256 KiB）。
pub const MAX_KV_VALUE_BYTES: usize = 256 * 1024;

/// 单个插件命名空间允许的最大 KV 键数量。
pub const MAX_KV_KEYS_PER_NAMESPACE: usize = 512;

/// 单个插件密钥值最大字节长度（64 KiB）。
pub const MAX_SECRET_VALUE_BYTES: usize = 64 * 1024;

/// 单个插件命名空间允许的最大密钥数量。
pub const MAX_SECRETS_PER_NAMESPACE: usize = 64;

/// 通知标题的最大字节长度。
pub const MAX_NOTIFY_TITLE_BYTES: usize = 256;

/// 通知摘要的最大字节长度。
pub const MAX_NOTIFY_SUMMARY_BYTES: usize = 4096;

/// 每个插件命名空间在滑动窗口内的通知上限。
pub const MAX_NOTIFY_PER_WINDOW: usize = 30;

/// 通知限流滑动窗口的秒数。
pub const NOTIFY_RATE_WINDOW_SECS: u64 = 60;

/// 工作区只读单文件上限（1 MiB）。
pub const MAX_WORKSPACE_READ_BYTES: u64 = 1024 * 1024;

/// 调用方路由身份键：`(name, version, tag)`。
pub type CallerKey = (String, String, String);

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

/// 根据 `Manifest::effective_publisher()` 计算与内核 `PluginId::fmt` 一致的短标签。
pub fn compute_caller_tag(publisher: &str) -> String {
    PluginOrigin::parse(publisher)
        .map(|origin| origin.short_tag())
        .unwrap_or_else(|_| short_fingerprint(publisher).to_string())
}

/// 由宿主在插件装载时登记的强认证调用方身份与已授予权限。
#[derive(Debug, Clone)]
pub struct AuthenticatedCaller {
    /// 核验或锁记录中的插件逻辑来源（如 `npm:@acme/pkg`、`local:...`、`ed25519:...`）。
    pub origin: String,
    /// 用于 KV / Config / Secret 命名空间隔离的确定性来源：
    /// 仅 `Verified` 使用 `ed25519:...`；`Community`/`Dev` 统一使用 `derive_local_origin(&plugin_dir)`，
    /// 防止安装当次与重启重载时因锁钳制发生命名空间漂移。
    pub storage_origin: String,
    pub name: String,
    pub version: String,
    pub tag: String,
    pub permissions: toml::Table,
}

impl AuthenticatedCaller {
    pub fn key(&self) -> CallerKey {
        (self.name.clone(), self.version.clone(), self.tag.clone())
    }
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

        let store = Arc::clone(&self.store);
        let workspace_id = workspace_id.to_owned();
        let rel_path = rel_path.to_owned();
        tokio::task::spawn_blocking(move || {
            let ws = store
                .get_workspace(&workspace_id)
                .map_err(|e| format!("查询工作区 `{workspace_id}` 失败: {e}"))?
                .ok_or_else(|| format!("工作区 `{workspace_id}` 不存在"))?;

            let canon_ws_root = fs::canonicalize(&ws.root_path)
                .map_err(|_| format!("工作区 `{workspace_id}` 根目录不可访问"))?;
            let candidate = canon_ws_root.join(&rel_path);
            // 使用 canonicalize 拦截末级及中间目录符号链接逃逸出工作区根目录
            let canon_target = fs::canonicalize(&candidate)
                .map_err(|_| format!("工作区文件 `{rel_path}` 不存在或不可访问"))?;
            if !canon_target.starts_with(&canon_ws_root) {
                return Err(format!("拒绝读取：路径 `{rel_path}` 逃逸出工作区根目录"));
            }

            // FIFO 在打开时就可能阻塞，因此先检查路径类型，打开后再复核句柄。
            let target_meta = fs::symlink_metadata(&canon_target)
                .map_err(|_| format!("读取工作区文件 `{rel_path}` 元数据失败"))?;
            if !target_meta.is_file() {
                return Err(format!("拒绝读取：`{rel_path}` 不是普通文件"));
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
            String::from_utf8(buf)
                .map_err(|_| format!("工作区文件 `{rel_path}` 不是合法 UTF-8 文本"))
        })
        .await
        .map_err(|e| format!("工作区文件读取任务执行失败：{e}"))?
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

#[derive(Default)]
struct CallerRegistry {
    /// 按 `(name, version, tag)` 分组保留所有活跃来源条目；
    /// 同一 key 下存在多个不同来源时进入 `ambiguous`，路由时一律 fail-closed 拒绝。
    active: BTreeMap<CallerKey, Vec<AuthenticatedCaller>>,
    ambiguous: BTreeSet<CallerKey>,
}

impl CallerRegistry {
    fn refresh_ambiguity(&mut self, key: &CallerKey) {
        match self.active.get(key) {
            Some(list) if list.len() > 1 => {
                self.ambiguous.insert(key.clone());
            }
            Some(list) if list.len() == 1 => {
                self.ambiguous.remove(key);
            }
            _ => {
                self.active.remove(key);
                self.ambiguous.remove(key);
            }
        }
    }

    fn insert(&mut self, caller: AuthenticatedCaller) -> Option<AuthenticatedCaller> {
        let key = caller.key();
        let origin = caller.origin.clone();
        let list = self.active.entry(key.clone()).or_default();
        let previous = if let Some(slot) = list.iter_mut().find(|c| c.origin == origin) {
            Some(std::mem::replace(slot, caller))
        } else {
            list.push(caller);
            None
        };
        self.refresh_ambiguity(&key);
        previous
    }

    fn restore_or_remove(
        &mut self,
        key: &CallerKey,
        origin: &str,
        previous: Option<AuthenticatedCaller>,
    ) {
        if let Some(prev) = previous {
            let list = self.active.entry(key.clone()).or_default();
            if let Some(slot) = list.iter_mut().find(|c| c.origin == origin) {
                *slot = prev;
            } else {
                list.push(prev);
            }
        } else if let Some(list) = self.active.get_mut(key) {
            list.retain(|c| c.origin != origin);
        }
        self.refresh_ambiguity(key);
    }

    fn remove_exact(
        &mut self,
        name: &str,
        version: &str,
        tag: &str,
        origin: &str,
    ) -> Option<AuthenticatedCaller> {
        let key = (name.to_string(), version.to_string(), tag.to_string());
        let list = self.active.get_mut(&key)?;
        let pos = list.iter().position(|c| c.origin == origin)?;
        let removed = list.remove(pos);
        self.refresh_ambiguity(&key);
        Some(removed)
    }

    fn remove_matching_origin_or_storage(
        &mut self,
        name: &str,
        version: &str,
        origin: &str,
        storage_origin: &str,
    ) -> Vec<AuthenticatedCaller> {
        let keys: Vec<CallerKey> = self
            .active
            .keys()
            .filter(|(n, v, _)| n == name && v == version)
            .cloned()
            .collect();
        let mut removed = Vec::new();
        for key in keys {
            if let Some(list) = self.active.get_mut(&key) {
                let mut i = 0;
                while i < list.len() {
                    if list[i].origin == origin || list[i].storage_origin == storage_origin {
                        removed.push(list.remove(i));
                    } else {
                        i += 1;
                    }
                }
            }
            self.refresh_ambiguity(&key);
        }
        removed
    }

    fn remove_by_name(&mut self, name: &str) -> Vec<AuthenticatedCaller> {
        let keys: Vec<CallerKey> = self
            .active
            .keys()
            .filter(|(n, _, _)| n == name)
            .cloned()
            .collect();
        let mut removed = Vec::new();
        for key in keys {
            if let Some(list) = self.active.remove(&key) {
                removed.extend(list);
            }
            self.ambiguous.remove(&key);
        }
        removed
    }

    fn lookup(&self, key: &CallerKey) -> std::result::Result<AuthenticatedCaller, String> {
        if self.ambiguous.contains(key) {
            return Err(format!(
                "拒绝调用：插件 `{}@{}` (#{}) 存在多来源歧义，已按 fail-closed 拦截",
                key.0, key.1, key.2
            ));
        }
        match self.active.get(key) {
            Some(list) if list.len() == 1 => Ok(list[0].clone()),
            Some(list) if list.len() > 1 => Err(format!(
                "拒绝调用：插件 `{}@{}` (#{}) 存在多来源歧义，已按 fail-closed 拦截",
                key.0, key.1, key.2
            )),
            _ => Err(format!(
                "拒绝调用：插件 `{}@{}` (#{}) 未在宿主登记或已卸载",
                key.0, key.1, key.2
            )),
        }
    }

    /// 只读反查指定插件名当前所有活跃调用方登记的 `storage_origin`（去重排序）。
    fn lookup_storage_origins_by_name(&self, name: &str) -> Vec<String> {
        let mut origins = BTreeSet::new();
        for ((n, _, _), list) in &self.active {
            if n == name {
                for caller in list {
                    origins.insert(caller.storage_origin.clone());
                }
            }
        }
        origins.into_iter().collect()
    }
}

/// 装入期调用方预登记守卫：在 `install_spec` 之前生效以支持 `init()`/`start()` 调用 `zf.host.api`；
/// 若未显式 `commit()`（装入失败或提前返回），析构时精确恢复旧条目或移除新条目，绝不误伤既有运行实例。
pub(crate) struct CallerRegistrationGuard<'a> {
    state: &'a HostApiSharedState,
    key: CallerKey,
    origin: String,
    previous: Option<AuthenticatedCaller>,
    committed: bool,
}

impl CallerRegistrationGuard<'_> {
    pub(crate) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for CallerRegistrationGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.state
                .callers
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .restore_or_remove(&self.key, &self.origin, self.previous.take());
        }
    }
}

/// 单个 `ZeroFlowZpfHost` 实例独享的 `zf.host.api` 共享运行态（`callers` 与 `ctx` 解耦，允许先装插件再挂服务）。
pub(crate) struct HostApiSharedState {
    ctx: RwLock<Option<Arc<HostApiContext>>>,
    callers: RwLock<CallerRegistry>,
}

impl HostApiSharedState {
    pub(crate) fn new() -> Self {
        Self {
            ctx: RwLock::new(None),
            callers: RwLock::new(CallerRegistry::default()),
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
            .insert(caller);
    }

    pub(crate) fn register_caller_guarded(
        &self,
        caller: AuthenticatedCaller,
    ) -> CallerRegistrationGuard<'_> {
        let key = caller.key();
        let origin = caller.origin.clone();
        let previous = self
            .callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(caller);
        CallerRegistrationGuard {
            state: self,
            key,
            origin,
            previous,
            committed: false,
        }
    }

    pub(crate) fn unregister_caller_exact(
        &self,
        name: &str,
        version: &str,
        tag: &str,
        origin: &str,
    ) -> Option<AuthenticatedCaller> {
        self.callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove_exact(name, version, tag, origin)
    }

    pub(crate) fn unregister_caller_matching_origin_or_storage(
        &self,
        name: &str,
        version: &str,
        origin: &str,
        storage_origin: &str,
    ) -> Vec<AuthenticatedCaller> {
        self.callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove_matching_origin_or_storage(name, version, origin, storage_origin)
    }

    pub(crate) fn unregister_caller_by_name(&self, name: &str) -> Vec<AuthenticatedCaller> {
        self.callers
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove_by_name(name)
    }

    pub(crate) fn lookup_caller(
        &self,
        key: &CallerKey,
    ) -> std::result::Result<AuthenticatedCaller, String> {
        self.callers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .lookup(key)
    }

    /// 只读反查指定插件名下所有已登记活跃调用方的 `storage_origin`（去重排序，不暴露内部可变锁）。
    pub(crate) fn lookup_storage_origins_by_name(&self, name: &str) -> Vec<String> {
        self.callers
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .lookup_storage_origins_by_name(name)
    }
}

/// `BOOT_LOCK` 保护的启动期临时传递槽位（`HostApiPlugin::init` 立即 `take()`，运行时无全局状态）。
pub(crate) static PENDING_HOST_API_STATE: Mutex<Option<Arc<HostApiSharedState>>> = Mutex::new(None);

/// `zf.host.api` 执行所需的宿主依赖上下文。
pub struct HostApiContext {
    pub store: Arc<Store>,
    pub secrets: SecretVault,
    pub bridge: Arc<dyn HostCapabilityBridge>,
    /// 串行化 `secret_set` 的“计数校验 + 写入”，防止多线程并发突破 `MAX_SECRETS_PER_NAMESPACE`。
    secret_write_lock: Mutex<()>,
    /// 按插件命名空间记录滑动窗口内已放行的通知时间。
    notify_rate_limiter: Mutex<BTreeMap<String, VecDeque<Instant>>>,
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
            secret_write_lock: Mutex::new(()),
            notify_rate_limiter: Mutex::new(BTreeMap::new()),
        }
    }
}

/// 对错误文案中的原始 `caller` 做安全脱敏：剔除控制字符并截断至最多 64 字符。
fn sanitize_caller_for_error(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if count >= 64 {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push('…');
    }
    out
}

/// 从内核强认证的 `call.meta.caller`（格式 `{name}@{version}#{tag}`）解析 `(name, version, tag)`。
///
/// - 因 scoped 插件（如 `@scope/pkg@1.2.3#local`）含有前导 `@`，必须先 `rsplit_once('#')` 再 `rsplit_once('@')`；
/// - `name` 中 `@` 仅允许出现在下标 0；
/// - `version` 必须通过 `semver::Version::parse` 严格校验。
pub fn parse_caller_identity(raw_caller: &str) -> std::result::Result<CallerKey, String> {
    if raw_caller.is_empty()
        || raw_caller.trim() != raw_caller
        || raw_caller.chars().any(char::is_control)
    {
        return Err("调用方身份为空、包含首尾空白或控制字符".into());
    }
    let (name_and_ver, tag) = raw_caller
        .rsplit_once('#')
        .ok_or_else(|| "调用方身份缺少 `#tag` 分隔符".to_string())?;
    if tag.is_empty()
        || tag.contains('#')
        || tag.chars().any(char::is_whitespace)
        || name_and_ver.contains('#')
    {
        return Err("调用方身份中的 `#tag` 格式非法".into());
    }
    let (name, version) = name_and_ver
        .rsplit_once('@')
        .ok_or_else(|| "调用方身份缺少 `@version` 分隔符".to_string())?;
    if name.is_empty() || name == "@" || name.chars().any(char::is_whitespace) {
        return Err("调用方身份中的插件名格式非法".into());
    }
    if !name
        .bytes()
        .enumerate()
        .all(|(idx, b)| b != b'@' || idx == 0)
    {
        return Err("调用方身份中的插件名仅允许下标 0 出现前导 `@`".into());
    }
    if version.is_empty() || version.chars().any(char::is_whitespace) {
        return Err("调用方身份中的版本号为空或包含空白".into());
    }
    semver::Version::parse(version).map_err(|_| "调用方身份中的版本号不是合法 semver".to_string())?;
    Ok((name.to_string(), version.to_string(), tag.to_string()))
}

/// 兼容辅助：仅返回强校验通过的直接调用方插件名切片。
pub fn parse_caller_plugin_name(raw_caller: &str) -> Option<&str> {
    let (name, _, _) = parse_caller_identity(raw_caller).ok()?;
    Some(&raw_caller[..name.len()])
}

/// 从字符串数组中提取去重后的字符串列表（保持输入顺序，忽略非字符串项）。
fn dedup_strings(arr: &[toml::Value]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            if seen.insert(s.to_string()) {
                out.push(s.to_string());
            }
        }
    }
    out
}

/// 计算 `declared ∩ granted` 的最小权限交集（fail-closed）：
/// - `bool` 项仅双方均为 `true` 时保留 `true`；
/// - 字符串数组项取交集（`secrets` 若 `declared` 含 `"*"` 则保留 `granted` 收缩子集）；
/// - `secrets` 若一侧为 `true` 另一侧为字符串数组，则保留该字符串数组；
/// - 嵌套表递归求交；
/// - 未声明项、未知或类型不匹配项一律丢弃。
pub fn intersect_permissions(declared: &toml::Table, granted: &toml::Table) -> toml::Table {
    let mut out = toml::Table::new();
    for (key, granted_val) in granted {
        let Some(decl_val) = declared.get(key) else {
            continue;
        };
        match (decl_val, granted_val) {
            (toml::Value::Boolean(true), toml::Value::Boolean(true)) => {
                out.insert(key.clone(), toml::Value::Boolean(true));
            }
            (toml::Value::Array(d_arr), toml::Value::Array(g_arr)) => {
                let d_list = dedup_strings(d_arr);
                let g_list = dedup_strings(g_arr);
                let kept: Vec<toml::Value> = if key == "secrets" && d_list.iter().any(|s| s == "*")
                {
                    g_list.into_iter().map(toml::Value::String).collect()
                } else {
                    let d_set: BTreeSet<&str> = d_list.iter().map(String::as_str).collect();
                    g_list
                        .into_iter()
                        .filter(|s| d_set.contains(s.as_str()))
                        .map(toml::Value::String)
                        .collect()
                };
                if !kept.is_empty() {
                    out.insert(key.clone(), toml::Value::Array(kept));
                }
            }
            (toml::Value::Boolean(true), toml::Value::Array(g_arr)) if key == "secrets" => {
                let kept: Vec<toml::Value> = dedup_strings(g_arr)
                    .into_iter()
                    .map(toml::Value::String)
                    .collect();
                if !kept.is_empty() {
                    out.insert(key.clone(), toml::Value::Array(kept));
                }
            }
            (toml::Value::Array(d_arr), toml::Value::Boolean(true)) if key == "secrets" => {
                let kept: Vec<toml::Value> = dedup_strings(d_arr)
                    .into_iter()
                    .map(toml::Value::String)
                    .collect();
                if !kept.is_empty() {
                    out.insert(key.clone(), toml::Value::Array(kept));
                }
            }
            (toml::Value::Table(d_sub), toml::Value::Table(g_sub)) => {
                let sub = intersect_permissions(d_sub, g_sub);
                if !sub.is_empty() {
                    out.insert(key.clone(), toml::Value::Table(sub));
                }
            }
            _ => {}
        }
    }
    out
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

fn has_workspace_wide_read_grant(val: Option<&toml::Value>) -> bool {
    val.and_then(toml::Value::as_array).is_some_and(|arr| {
        arr.iter()
            .filter_map(toml::Value::as_str)
            .any(|item| matches!(item.trim(), "$WORKSPACE" | "$WORKSPACE/**" | "*"))
    })
}

/// 严格收紧工作区只读门禁：仅允许显式授权全工作区读取或 `host:workspace:read`，
/// 绝不将 `fs.read = ["$PLUGIN_DATA"]` 或窄子目录误放行为全工作区只读。
fn check_workspace_read_permission(perms: &toml::Table) -> bool {
    if has_workspace_wide_read_grant(perms.get("fs.read")) {
        return true;
    }
    if let Some(fs_tbl) = perms.get("fs").and_then(toml::Value::as_table) {
        if has_workspace_wide_read_grant(fs_tbl.get("read")) {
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
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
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
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
        match self.api_ctx.store.plugin_kv_set_with_limit(
            &ns,
            &key,
            &value_json,
            MAX_KV_KEYS_PER_NAMESPACE,
        ) {
            Ok(true) => Ok(WitResult::Ok(())),
            Ok(false) => Ok(WitResult::Err(format!(
                "插件 KV 键数量超过上限（最多 {MAX_KV_KEYS_PER_NAMESPACE} 个键）"
            ))),
            Err(e) => Ok(WitResult::Err(format!("写入插件 KV 失败: {e}"))),
        }
    }

    async fn storage_delete(&self, key: String) -> zpf_sdk::Result<WitResult<(), String>> {
        let caller = current_caller()?;
        if let Err(msg) = validate_kv_key(&key) {
            return Ok(WitResult::Err(msg));
        }
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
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
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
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
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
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
        if value.len() > MAX_SECRET_VALUE_BYTES {
            return Ok(WitResult::Err(format!(
                "密钥值大小超过上限（最大 {MAX_SECRET_VALUE_BYTES} 字节）"
            )));
        }
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
        let prefix = secret_vault_prefix(&ns);
        let vault_key = secret_vault_key(&ns, &name);

        let _write_guard = self
            .api_ctx
            .secret_write_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let existing_keys = match self.api_ctx.secrets.list_keys_with_prefix(&prefix) {
            Ok(keys) => keys,
            Err(_) => return Ok(WitResult::Err("统计插件密钥数量失败".into())),
        };
        if !existing_keys.contains(&vault_key) && existing_keys.len() >= MAX_SECRETS_PER_NAMESPACE {
            return Ok(WitResult::Err(format!(
                "插件密钥数量超过上限（最多 {MAX_SECRETS_PER_NAMESPACE} 个密钥）"
            )));
        }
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
                "权限拒绝：插件 `{}` 缺少工作区只读权限（fs.read 需包含 $WORKSPACE 或授 host:workspace:read）",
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
                "权限拒绝：插件 `{}` 缺少工作区只读权限（fs.read 需包含 $WORKSPACE 或授 host:workspace:read）",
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
        if req.title.trim().is_empty() {
            return Ok(WitResult::Err("通知标题不能为空".into()));
        }
        if req.title.len() > MAX_NOTIFY_TITLE_BYTES {
            return Ok(WitResult::Err(format!(
                "通知标题超过上限（最大 {MAX_NOTIFY_TITLE_BYTES} 字节）"
            )));
        }
        if req.summary.len() > MAX_NOTIFY_SUMMARY_BYTES {
            return Ok(WitResult::Err(format!(
                "通知摘要超过上限（最大 {MAX_NOTIFY_SUMMARY_BYTES} 字节）"
            )));
        }

        let ns = plugin_namespace(&caller.storage_origin, &caller.name);
        {
            let mut limiter = self
                .api_ctx
                .notify_rate_limiter
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let timestamps = limiter.entry(ns).or_default();
            // 持锁后取时，保证并发请求按时间顺序入队。调用异步桥接前释放锁。
            let now = Instant::now();
            let window = Duration::from_secs(NOTIFY_RATE_WINDOW_SECS);
            while timestamps
                .front()
                .is_some_and(|&t| now.duration_since(t) >= window)
            {
                timestamps.pop_front();
            }
            if timestamps.len() >= MAX_NOTIFY_PER_WINDOW {
                return Ok(WitResult::Err(format!(
                    "插件通知已限流（{NOTIFY_RATE_WINDOW_SECS} 秒内最多 {MAX_NOTIFY_PER_WINDOW} 条）"
                )));
            }
            timestamps.push_back(now);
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
        let key = parse_caller_identity(raw_caller).map_err(|reason| {
            let safe_preview = sanitize_caller_for_error(raw_caller);
            Error::new(
                ErrorCode::PermissionDenied,
                format!("拒绝调用：{reason}（`{safe_preview}`）"),
            )
        })?;
        let caller = self
            .state
            .lookup_caller(&key)
            .map_err(|msg| Error::new(ErrorCode::PermissionDenied, msg))?;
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
    use std::sync::Barrier;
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
            worktree_config: Default::default(),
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
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                permission_mode: None,
                interaction_mode: "default".into(),
                reasoning_effort: None,
                extra_options: Default::default(),
                created_at: "2026-12-31T00:00:00Z".into(),
                updated_at: "2026-12-31T00:00:00Z".into(),
            })
            .unwrap();
        let bridge = Arc::new(DefaultStoreCapabilityBridge::new(store.clone(), tx.clone()));
        (store, secrets, tx, rx, bridge, tmp)
    }

    fn test_caller(origin: &str, name: &str, version: &str, tag: &str, perms: &str) -> AuthenticatedCaller {
        AuthenticatedCaller {
            origin: origin.into(),
            storage_origin: origin.into(),
            name: name.into(),
            version: version.into(),
            tag: tag.into(),
            permissions: toml::from_str(perms).unwrap(),
        }
    }

    #[test]
    fn parse_caller_identity_validates_semver_at_position_and_sanitizes_errors() {
        assert_eq!(
            parse_caller_identity("@scope/pkg@1.2.3#local").unwrap(),
            ("@scope/pkg".into(), "1.2.3".into(), "local".into())
        );
        assert_eq!(
            parse_caller_identity("@scope/pkg@1.2.3-beta.1#npm").unwrap(),
            ("@scope/pkg".into(), "1.2.3-beta.1".into(), "npm".into())
        );
        assert_eq!(
            parse_caller_identity("zf.demo@0.1.0#7q3kx2ab").unwrap(),
            ("zf.demo".into(), "0.1.0".into(), "7q3kx2ab".into())
        );
        assert_eq!(parse_caller_plugin_name("@scope/pkg@1.2.3#local"), Some("@scope/pkg"));

        for bad in [
            "",
            "zf.demo",
            "zf.demo@0.1.0",
            "zf.demo@0.1.0#",
            "@scope/pkg#local",
            "@0.1.0#local",
            "a@b@1.0.0#local",
            "@scope@extra@1.0.0#local",
            "zf.demo@#local",
            "zf.demo@1.2#local",
            "zf.demo@abc#local",
            "zf.demo@1.0.0#a#b",
            " zf.demo@0.1.0#local",
            "zf.demo@0.1.0#local\n",
            "zf.demo@0.1.0#tag with space",
        ] {
            assert!(
                parse_caller_identity(bad).is_err(),
                "应当拒绝非法 caller: {bad:?}"
            );
            assert_eq!(parse_caller_plugin_name(bad), None);
        }

        // 控制字符剔除 + 超长截断
        let raw_bad = format!("\x1b[31m{}\n\r\0", "x".repeat(120));
        let sanitized = sanitize_caller_for_error(&raw_bad);
        assert!(!sanitized.chars().any(char::is_control));
        assert!(sanitized.ends_with('…'));
        assert!(sanitized.chars().count() <= 65);
    }

    #[test]
    fn caller_registry_marks_same_key_different_origin_ambiguous_and_unregisters_precisely() {
        let state = HostApiSharedState::new();
        let a = test_caller("local:dir-a-11111111", "zf.dup", "1.0.0", "local", "secrets = true\n");
        let b = test_caller("local:dir-b-22222222", "zf.dup", "1.0.0", "local", "");
        let c_other_tag = test_caller("npm:zf-dup", "zf.dup", "1.0.0", "npm", "");
        let key_local = ("zf.dup".into(), "1.0.0".into(), "local".into());
        let key_npm = ("zf.dup".into(), "1.0.0".into(), "npm".into());

        // 同名不同 origin 不同 tag 完全隔离
        state.register_caller(a.clone());
        state.register_caller(c_other_tag.clone());
        assert_eq!(state.lookup_caller(&key_local).unwrap().origin, a.origin);
        assert_eq!(state.lookup_caller(&key_npm).unwrap().origin, c_other_tag.origin);

        // 同一 (name, version, tag) 出现不同 origin：绝不覆盖，进入 ambiguous（fail-closed）
        state.register_caller(b.clone());
        assert!(state.lookup_caller(&key_local).is_err());
        // 不影响其他 tag
        assert_eq!(state.lookup_caller(&key_npm).unwrap().origin, c_other_tag.origin);

        // 装入失败守卫：新来源装入失败回滚不得误删既有条目
        let c_fail = test_caller("local:dir-c-33333333", "zf.dup", "1.0.0", "local", "");
        {
            let _guard = state.register_caller_guarded(c_fail);
            assert!(state.lookup_caller(&key_local).is_err());
        }
        // 精确注销 A，只剩 B（恢复唯一确定性身份，且 B 绝未被误删）
        assert_eq!(
            state
                .unregister_caller_exact("zf.dup", "1.0.0", "local", &a.origin)
                .unwrap()
                .origin,
            a.origin
        );
        let remaining = state.lookup_caller(&key_local).unwrap();
        assert_eq!(remaining.origin, b.origin);
        assert!(remaining.permissions.is_empty());

        // 再次验证单实例守卫回滚能恢复旧条目
        let b_new_perms = test_caller("local:dir-b-22222222", "zf.dup", "1.0.0", "local", "secrets = true\n");
        {
            let _guard = state.register_caller_guarded(b_new_perms);
            assert!(state
                .lookup_caller(&key_local)
                .unwrap()
                .permissions
                .contains_key("secrets"));
        }
        assert!(state.lookup_caller(&key_local).unwrap().permissions.is_empty());
    }

    #[test]
    fn intersect_permissions_blocks_lockfile_tampering_and_handles_secrets_and_nested_tables() {
        let declared: toml::Table = toml::from_str(
            r#"
secrets = ["api_key"]
host = ["host:notify"]
[fs]
read = ["$PLUGIN_DATA"]
"#,
        )
        .unwrap();
        let tampered_granted: toml::Table = toml::from_str(
            r#"
secrets = true
host = ["host:notify", "host:llm"]
unknown = true
[fs]
read = ["$PLUGIN_DATA", "$WORKSPACE"]
write = ["$WORKSPACE"]
"#,
        )
        .unwrap();

        let eff = intersect_permissions(&declared, &tampered_granted);
        // secrets 一侧 true 另一侧列表 -> 仅保留列表 ["api_key"]
        assert_eq!(
            eff.get("secrets"),
            Some(&toml::Value::Array(vec![toml::Value::String("api_key".into())]))
        );
        // host 仅保留交集 ["host:notify"]，丢弃篡改追加的 "host:llm"
        assert_eq!(
            eff.get("host"),
            Some(&toml::Value::Array(vec![toml::Value::String("host:notify".into())]))
        );
        assert!(eff.get("unknown").is_none());
        let fs_tbl = eff.get("fs").and_then(toml::Value::as_table).unwrap();
        assert_eq!(
            fs_tbl.get("read"),
            Some(&toml::Value::Array(vec![toml::Value::String("$PLUGIN_DATA".into())]))
        );
        assert!(fs_tbl.get("write").is_none());

        // declared 为 secrets = ["*"] 时允许 granted 收缩到具体子集
        let decl_star: toml::Table = toml::from_str(r#"secrets = ["*"]"#).unwrap();
        let grant_sub: toml::Table = toml::from_str(r#"secrets = ["tok_a"]"#).unwrap();
        assert_eq!(
            intersect_permissions(&decl_star, &grant_sub).get("secrets"),
            Some(&toml::Value::Array(vec![toml::Value::String("tok_a".into())]))
        );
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

        let big = vec![b'a'; (MAX_WORKSPACE_READ_BYTES + 1) as usize];
        fs::write(ws_dir.path().join("big.txt"), big).unwrap();
        assert!(bridge.workspace_read_file("ws-1", "big.txt").await.is_err());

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

    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_read_rejects_special_files_before_open() {
        let ws_dir = tempfile::tempdir().unwrap();
        // 套接字与 FIFO 同属非普通文件，误调用 open 时会立即报错，不会挂住测试。
        let _socket = std::os::unix::net::UnixListener::bind(ws_dir.path().join("sock")).unwrap();
        let (_, _, _, _, bridge, _tmp) = make_bridge(ws_dir.path());
        let err = bridge
            .workspace_read_file("ws-1", "sock")
            .await
            .unwrap_err();
        assert!(err.contains("不是普通文件"), "{err}");
    }

    fn test_notify_caller() -> AuthenticatedCaller {
        test_caller(
            "local:a",
            "demo",
            "1.0.0",
            "local",
            r#"host = ["host:notify"]"#,
        )
    }

    fn test_notification(title: String, summary: String) -> NotifyRequest {
        NotifyRequest {
            level: "info".into(),
            title,
            summary,
            flow_id: None,
        }
    }

    #[tokio::test]
    async fn notify_validates_title_and_summary_in_bytes_before_broadcast() {
        let ws_dir = tempfile::tempdir().unwrap();
        let (store, secrets, _tx, mut rx, bridge, _tmp) = make_bridge(ws_dir.path());
        let imp = HostApiImpl {
            api_ctx: Arc::new(HostApiContext::new(store, secrets, bridge)),
        };
        let caller = test_notify_caller();
        CURRENT_CALLER
            .scope(caller, async {
                for req in [
                    test_notification(" \t".into(), String::new()),
                    test_notification("字".repeat(86), String::new()),
                    test_notification("通知".into(), "字".repeat(1366)),
                ] {
                    assert!(matches!(imp.notify(req).await.unwrap(), WitResult::Err(_)));
                }
                assert!(rx.is_empty());
                let max = test_notification("a".repeat(256), "b".repeat(4096));
                assert!(matches!(imp.notify(max).await.unwrap(), WitResult::Ok(())));
                assert_eq!(rx.try_recv().unwrap().summary.len(), 4096);
            })
            .await;
    }

    #[tokio::test]
    async fn notify_rate_limit_is_per_storage_origin_and_name() {
        let ws_dir = tempfile::tempdir().unwrap();
        let (store, secrets, _tx, _rx, bridge, _tmp) = make_bridge(ws_dir.path());
        let imp = HostApiImpl {
            api_ctx: Arc::new(HostApiContext::new(store, secrets, bridge)),
        };
        let caller = test_notify_caller();
        let send = |caller| {
            CURRENT_CALLER.scope(
                caller,
                imp.notify(test_notification("通知".into(), String::new())),
            )
        };
        for _ in 0..30 {
            assert!(matches!(
                send(caller.clone()).await.unwrap(),
                WitResult::Ok(())
            ));
        }
        assert!(matches!(
            send(caller.clone()).await.unwrap(),
            WitResult::Err(msg) if msg.contains("限流")
        ));
        let mut other = caller.clone();
        other.storage_origin = "local:b".into();
        assert!(matches!(send(other).await.unwrap(), WitResult::Ok(())));
        let mut renamed = caller;
        renamed.name = "other".into();
        assert!(matches!(send(renamed).await.unwrap(), WitResult::Ok(())));
    }

    #[tokio::test]
    async fn host_api_enforces_workspace_scope_kv_and_secret_limits() {
        let ws_dir = tempfile::tempdir().unwrap();
        fs::write(ws_dir.path().join("doc.txt"), "doc-content").unwrap();
        let (store, secrets, _tx, mut rx, bridge, _tmp) = make_bridge(ws_dir.path());
        let api_ctx = Arc::new(HostApiContext::new(store, secrets, bridge));
        let imp = HostApiImpl { api_ctx };

        // 1. 仅授权 fs.read = ["$PLUGIN_DATA"] 或子目录不得读取工作区文件或 diff
        let caller_plugin_data_only = test_caller(
            "npm:@acme/narrow",
            "@acme/narrow",
            "1.0.0",
            "npm",
            r#""fs.read" = ["$PLUGIN_DATA", "$WORKSPACE/sub"]"#,
        );
        CURRENT_CALLER
            .scope(caller_plugin_data_only, async {
                assert!(matches!(
                    imp.workspace_read_file("ws-1".into(), "doc.txt".into())
                        .await
                        .unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.workspace_diff("ws-1".into(), None).await.unwrap(),
                    WitResult::Err(_)
                ));
            })
            .await;

        // 2. 无高危权限插件仅能操作自身 KV，其他敏感能力全部被拒
        let caller_a = test_caller("npm:@acme/alpha", "@acme/alpha", "1.0.0", "npm", "");
        let caller_b = test_caller(
            "npm:@acme/beta",
            "@acme/beta",
            "1.0.0",
            "npm",
            r#"
secrets = ["api_key"]
"fs.read" = ["$WORKSPACE"]
host = ["host:flow:read", "host:notify", "host:llm"]
"#,
        );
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
                assert!(matches!(imp.secret_set("api_key".into(), "sec".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(imp.secret_get("api_key".into()).await.unwrap(), WitResult::Err(_)));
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

        CURRENT_CALLER
            .scope(caller_b, async {
                assert!(matches!(imp.storage_get("k1".into()).await.unwrap(), WitResult::Ok(None)));
                assert!(matches!(
                    imp.secret_set("api_key".into(), "beta-secret-val".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
                assert!(matches!(
                    imp.secret_get("api_key".into()).await.unwrap(),
                    WitResult::Ok(Some(ref s)) if s == "beta-secret-val"
                ));
                assert!(matches!(imp.secret_get("other_key".into()).await.unwrap(), WitResult::Err(_)));
                assert!(matches!(imp.secret_set("a:b".into(), "v".into()).await.unwrap(), WitResult::Err(_)));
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
        assert!(matches!(rx.recv().await.unwrap().kind, NotifyKind::FlowCompleted));

        // 3. secret_set 值大小上限（> 64 KiB）与键数上限（> 64 个密钥）
        let caller_sec_cap = test_caller("npm:@acme/seccap", "@acme/seccap", "1.0.0", "npm", "secrets = true\n");
        CURRENT_CALLER
            .scope(caller_sec_cap, async {
                assert!(matches!(
                    imp.secret_set("too_big".into(), "s".repeat(MAX_SECRET_VALUE_BYTES + 1))
                        .await
                        .unwrap(),
                    WitResult::Err(_)
                ));
                for i in 0..MAX_SECRETS_PER_NAMESPACE {
                    assert!(matches!(
                        imp.secret_set(format!("s{i}"), "val".into()).await.unwrap(),
                        WitResult::Ok(())
                    ));
                }
                // 第 65 个新密钥被拒，覆盖已有密钥仍允许
                assert!(matches!(
                    imp.secret_set("overflow".into(), "val".into()).await.unwrap(),
                    WitResult::Err(_)
                ));
                assert!(matches!(
                    imp.secret_set("s0".into(), "updated".into()).await.unwrap(),
                    WitResult::Ok(())
                ));
            })
            .await;
    }

    #[test]
    fn host_api_concurrent_storage_set_never_exceeds_512_keys() {
        let ws_dir = tempfile::tempdir().unwrap();
        let (store, secrets, _tx, _rx, bridge, _tmp) = make_bridge(ws_dir.path());
        let api_ctx = Arc::new(HostApiContext::new(store.clone(), secrets, bridge));
        let caller = test_caller("npm:@acme/race", "@acme/race", "1.0.0", "npm", "");
        let ns = plugin_namespace(&caller.storage_origin, &caller.name);

        let thread_count = 8usize;
        let per_thread = 100usize; // 总计 800 次新增写入，远超 512
        let barrier = Arc::new(Barrier::new(thread_count));

        let handles: Vec<_> = (0..thread_count)
            .map(|t| {
                let ctx = api_ctx.clone();
                let b = barrier.clone();
                let c = caller.clone();
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    let imp = HostApiImpl { api_ctx: ctx };
                    b.wait();
                    rt.block_on(CURRENT_CALLER.scope(c, async {
                        let mut ok = 0usize;
                        for i in 0..per_thread {
                            if matches!(
                                imp.storage_set(format!("t{t}-k{i}"), "1".into()).await.unwrap(),
                                WitResult::Ok(())
                            ) {
                                ok += 1;
                            }
                        }
                        ok
                    }))
                })
            })
            .collect();

        let total_ok: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total_ok, MAX_KV_KEYS_PER_NAMESPACE);
        assert_eq!(
            store.plugin_kv_list_prefix(&ns, "").unwrap().len(),
            MAX_KV_KEYS_PER_NAMESPACE
        );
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

    const TEST_CALLER_C_MANIFEST: &str = r#"
schema = 1
[plugin]
name = "zf.test.hostcaller.c"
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
    static TEST_CALLER_C_CTX: Mutex<Option<HostContext>> = Mutex::new(None);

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

    struct TestCallerCPlugin;
    #[zpf_sdk::async_trait]
    impl Plugin for TestCallerCPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            *TEST_CALLER_C_CTX.lock().unwrap() = Some(ctx.clone());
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
    static TEST_CALLER_C_STATIC: StaticPlugin =
        static_plugin::<TestCallerCPlugin>(TEST_CALLER_C_MANIFEST);

    #[tokio::test]
    async fn zf_host_api_isolates_plugins_and_concurrent_host_instances() {
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let store1 = Arc::new(Store::open_in_memory().unwrap());
        let store2 = Arc::new(Store::open_in_memory().unwrap());
        let secrets1 = SecretVault::new(dir1.path().join("secrets"));
        let secrets2 = SecretVault::new(dir2.path().join("secrets"));

        // 通过 tokio::join! 真实并发启动两个独立宿主实例（分别使用互不冲突的静态调用方插件）
        let market1 = dir1.path().join("market");
        let market2 = dir2.path().join("market");
        let extra1: [(&str, &'static StaticPlugin); 2] = [
            ("zf.test.hostcaller.a", &TEST_CALLER_A_STATIC),
            ("zf.test.hostcaller.b", &TEST_CALLER_B_STATIC),
        ];
        let extra2: [(&str, &'static StaticPlugin); 1] =
            [("zf.test.hostcaller.c", &TEST_CALLER_C_STATIC)];
        let (res1, res2) = tokio::join!(
            ZeroFlowZpfHost::boot_with_extra_plugins(dir1.path(), dir1.path(), &market1, &extra1),
            ZeroFlowZpfHost::boot_with_extra_plugins(dir2.path(), dir2.path(), &market2, &extra2),
        );
        let host1 = res1.unwrap();
        let host2 = res2.unwrap();
        let h1_a_ctx = TEST_CALLER_A_CTX.lock().unwrap().take().unwrap();
        let h1_b_ctx = TEST_CALLER_B_CTX.lock().unwrap().take().unwrap();
        let h2_c_ctx = TEST_CALLER_C_CTX.lock().unwrap().take().unwrap();

        // zf.host.api 必须隐藏且禁止卸载/移除
        assert!(!host1.list_plugins().iter().any(|p| p.name == HOST_API_PLUGIN_NAME));
        assert!(host1.unload_plugin(HOST_API_PLUGIN_NAME).await.is_err());
        assert!(host1.uninstall_plugin(HOST_API_PLUGIN_NAME).await.is_err());

        host1.attach_host_services(store1, secrets1, None);
        host2.attach_host_services(store2, secrets2, None);

        let h1_a_client = HostApiClient::lookup(&h1_a_ctx, None).unwrap();
        let h1_b_client = HostApiClient::lookup(&h1_b_ctx, None).unwrap();
        let h2_c_client = HostApiClient::lookup(&h2_c_ctx, None).unwrap();

        // 未登记调用方身份时被 PermissionDenied 拒绝
        let err = h1_a_client
            .storage_get("shared".into(), InvokeOpts::default())
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PermissionDenied);

        let tag = compute_caller_tag(ZF_PUBLISHER);
        host1.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            storage_origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.a".into(),
            version: "0.1.0".into(),
            tag: tag.clone(),
            permissions: toml::from_str("secrets = true\n").unwrap(),
        });
        host1.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            storage_origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.b".into(),
            version: "0.1.0".into(),
            tag: tag.clone(),
            permissions: toml::Table::new(),
        });
        host2.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            storage_origin: ZF_PUBLISHER.into(),
            name: "zf.test.hostcaller.c".into(),
            version: "0.1.0".into(),
            tag,
            permissions: toml::from_str("secrets = true\n").unwrap(),
        });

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
            h2_c_client
                .storage_set("shared".into(), r#"{"host":2}"#.into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));
        assert!(matches!(
            h2_c_client
                .secret_set("tok".into(), "host2-secret".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(())
        ));

        // 插件 B 无法读到 A 的 KV，也无权读取 secret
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

        // 两个并发宿主实例互不覆盖
        assert!(matches!(
            h1_a_client
                .storage_get("shared".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == r#"{"host":1}"#
        ));
        assert!(matches!(
            h2_c_client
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
            h2_c_client
                .secret_get("tok".into(), InvokeOpts::default())
                .await
                .unwrap(),
            WitResult::Ok(Some(ref s)) if s == "host2-secret"
        ));

        host1.shutdown().await;
        host2.shutdown().await;
    }
}
