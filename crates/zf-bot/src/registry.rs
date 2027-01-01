//! `BotManager`：Bot 磁盘真相（`$ZF_HOME/bots/<bot_id>/bot.toml`）与 SQLite 投影同步管理器。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zf_contracts::bot::{
    parse_bot_toml, serialize_bot_toml, validate_bot_config, validate_bot_id, ActionItemRecord,
    ActionItemStatus, ActionPriority, BotAuditLogRecord, BotChannelBindingConfig, BotConfig,
    BotRemoteConfig, BotWorkflowBindingConfig, DmPolicy, GroupAccessPolicy,
};
use zf_store::{ActionItemFilter, BotSummaryRecord, Store};

use crate::memory::{init_bot_home_files, list_memory_files, read_memory_file, write_memory_file};

/// 创建 Bot 的请求载荷（同时支持从完整 `bot_toml_override` 或精简字段创建）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateBotInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub remote: Option<BotRemoteConfig>,
    #[serde(default)]
    pub bot_toml_override: Option<String>,
}

/// 工作模式快捷更新参数（全部可选，只修改传入的字段）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateBotModeInput {
    #[serde(default)]
    pub reactive: Option<bool>,
    #[serde(default)]
    pub heartbeat_enabled: Option<bool>,
    #[serde(default)]
    pub heartbeat_interval_secs: Option<u64>,
    #[serde(default)]
    pub quiet_hours: Option<Vec<String>>,
    #[serde(default)]
    pub response_style: Option<String>,
}

/// 创建一等行动项的输入载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateActionItemInput {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: ActionPriority,
    #[serde(default = "default_owner_kind")]
    pub owner_kind: String,
    #[serde(default = "default_owner_ref")]
    pub owner_ref: String,
    #[serde(default)]
    pub creator_bot_id: Option<String>,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub linked_workspace_id: Option<String>,
    #[serde(default)]
    pub linked_flow_id: Option<String>,
    #[serde(default)]
    pub linked_room_id: Option<String>,
    #[serde(default)]
    pub linked_external_chat_id: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub next_followup_at: Option<String>,
}

fn default_owner_kind() -> String {
    "human".to_string()
}

fn default_owner_ref() -> String {
    "owner".to_string()
}

fn default_source() -> String {
    "manual".to_string()
}

/// Bot 详情视图（供 RPC / CLI / UI 一次拉齐配置、记忆文件列表与审计摘要）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotDetailView {
    pub config: BotConfig,
    pub bot_dir: String,
    pub config_path: String,
    pub memory_files: Vec<String>,
}

/// ZeroFlow Bot 管理器（无任何写死角色枚举，完全由用户创建与维护）。
pub struct BotManager {
    bots_root: PathBuf,
    store: Store,
    usage_cb: RwLock<Option<crate::executor::BotUsageCallback>>,
}

impl BotManager {
    pub fn new(bots_root: PathBuf, store: Store) -> Result<Self, String> {
        fs::create_dir_all(&bots_root).map_err(|e| format!("创建 bots 根目录失败: {e}"))?;
        Ok(Self {
            bots_root,
            store,
            usage_cb: RwLock::new(None),
        })
    }

    /// 注册 Bot 单轮推理用量上报回调（供上层工作台统一接入独立用量引擎）。
    pub fn set_usage_callback(&self, cb: crate::executor::BotUsageCallback) {
        if let Ok(mut guard) = self.usage_cb.write() {
            *guard = Some(cb);
        }
    }

    /// 若已注册用量回调则派发本轮助手用量事件。
    pub(crate) fn emit_usage(&self, event: crate::executor::BotUsageEvent) {
        let cb_opt = self.usage_cb.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb_opt {
            cb(event);
        }
    }

    pub fn bots_root(&self) -> &Path {
        &self.bots_root
    }

    pub fn bot_dir(&self, bot_id: &str) -> PathBuf {
        self.bots_root.join(bot_id)
    }

    pub fn bot_toml_path(&self, bot_id: &str) -> PathBuf {
        self.bot_dir(bot_id).join("bot.toml")
    }

    /// 扫描 `$ZF_HOME/bots/*` 目录，将磁盘真相同步回 SQLite 投影（跳过 `.` 开头的隐藏/归档目录）。
    pub fn sync_from_disk(&self) -> Result<usize, String> {
        let mut count = 0usize;
        let entries =
            fs::read_dir(&self.bots_root).map_err(|e| format!("读取 bots 目录失败: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if dir_name.starts_with('.') {
                continue;
            }
            let toml_path = path.join("bot.toml");
            if !toml_path.is_file() {
                continue;
            }
            let raw = match fs::read_to_string(&toml_path) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let cfg = match parse_bot_toml(&raw) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("[zf-bot] 跳过无效 Bot 配置 `{}`: {e}", toml_path.display());
                    continue;
                }
            };
            self.sync_record_to_store(&cfg, &toml_path, &raw)?;
            count += 1;
        }
        Ok(count)
    }

    fn sync_record_to_store(
        &self,
        cfg: &BotConfig,
        toml_path: &Path,
        raw_toml: &str,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let created_at = self
            .store
            .get_bot(&cfg.id)
            .ok()
            .flatten()
            .map(|r| r.created_at)
            .unwrap_or_else(|| now.clone());
        let hash = blake3::hash(raw_toml.as_bytes()).to_hex().to_string();
        let rec = BotSummaryRecord {
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            description: cfg.description.clone(),
            avatar: cfg.avatar.clone(),
            enabled: cfg.enabled,
            tags: cfg.tags.clone(),
            runtime_id: cfg.execution.runtime_id.clone(),
            model: cfg.execution.model.clone(),
            config_path: toml_path.display().to_string(),
            config_hash: hash[..16].to_string(),
            created_at,
            updated_at: now,
        };
        self.store
            .upsert_bot(&rec)
            .map_err(|e| format!("同步 Bot `{}` 索引失败: {e}", cfg.id))?;
        self.store
            .replace_bot_workflow_bindings(&cfg.id, &cfg.workflow_bindings)
            .map_err(|e| format!("同步 Bot `{}` 工作流绑定失败: {e}", cfg.id))?;
        self.store
            .replace_bot_channel_bindings(&cfg.id, &cfg.channel_bindings)
            .map_err(|e| format!("同步 Bot `{}` 通道绑定失败: {e}", cfg.id))?;
        Ok(())
    }

    /// 校验单 Bot 最多绑定一个全局 IM 账号，且同一全局 IM 账号不能被多个 Bot 同时绑定。
    fn validate_channel_bindings_policy(&self, cfg: &BotConfig) -> Result<(), String> {
        if cfg.channel_bindings.len() > 1 {
            return Err("每个助手仅允许绑定一个外部 IM 通道".into());
        }
        for cb in &cfg.channel_bindings {
            if let Some((other_id, other_name)) = self
                .store
                .find_bot_bound_to_channel_account(&cb.account_id, Some(&cfg.id))
                .map_err(|e| format!("检查 IM 账号绑定状态失败: {e}"))?
            {
                return Err(format!(
                    "IM 账号 `{}` 已被助手「{}」（{}）绑定，同一个全局 IM 账号不能同时绑定给多个助手，请先在对应助手解绑",
                    cb.account_id, other_name, other_id
                ));
            }
        }
        Ok(())
    }

    fn persist_config(&self, cfg: &BotConfig) -> Result<PathBuf, String> {
        validate_bot_config(cfg)?;
        self.validate_channel_bindings_policy(cfg)?;
        let dir = self.bot_dir(&cfg.id);
        fs::create_dir_all(&dir).map_err(|e| format!("创建 Bot 目录失败: {e}"))?;
        let raw = serialize_bot_toml(cfg)?;
        let toml_path = dir.join("bot.toml");
        fs::write(&toml_path, &raw).map_err(|e| format!("写入 bot.toml 失败: {e}"))?;
        self.sync_record_to_store(cfg, &toml_path, &raw)?;
        Ok(toml_path)
    }

    /// 创建新 Bot（无任何预设角色限制，可随意创建任意数量）。
    pub fn create_bot(&self, input: CreateBotInput) -> Result<BotDetailView, String> {
        validate_bot_id(&input.id)?;
        let dir = self.bot_dir(&input.id);
        if dir.join("bot.toml").exists() {
            return Err(format!("Bot `{}` 已存在", input.id));
        }

        let mut cfg = if let Some(override_toml) = input
            .bot_toml_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut parsed = parse_bot_toml(override_toml)?;
            parsed.id = input.id.clone();
            if !input.name.trim().is_empty() {
                parsed.name = input.name.trim().to_string();
            }
            parsed
        } else {
            BotConfig::new_blank(input.id.clone(), input.name.trim())
        };

        if !input.description.trim().is_empty() {
            cfg.description = input.description.trim().to_string();
        }
        if let Some(av) = input.avatar.filter(|s| !s.trim().is_empty()) {
            cfg.avatar = Some(av.trim().to_string());
        }
        if !input.tags.is_empty() {
            cfg.tags = input.tags;
        }
        if let Some(rt) = input.runtime_id.filter(|s| !s.trim().is_empty()) {
            cfg.execution.runtime_id = Some(rt.trim().to_string());
        }
        if let Some(m) = input.model.filter(|s| !s.trim().is_empty()) {
            cfg.execution.model = Some(m.trim().to_string());
        }
        if let Some(remote) = input.remote {
            let default_target_host = {
                let d = remote.default_target_host.trim();
                if d.is_empty() {
                    "local".to_string()
                } else {
                    d.to_string()
                }
            };
            let allowed_hosts = remote
                .allowed_hosts
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            cfg.remote = BotRemoteConfig {
                default_target_host,
                allowed_hosts,
            };
        }

        self.persist_config(&cfg)?;
        init_bot_home_files(&dir, &cfg)?;
        self.get_bot_detail(&cfg.id)
    }

    /// 列出 Bot 摘要列表。
    pub fn list_bots(
        &self,
        tag: Option<&str>,
        enabled_only: bool,
    ) -> Result<Vec<BotSummaryRecord>, String> {
        self.store
            .list_bots(tag, enabled_only)
            .map_err(|e| format!("查询 Bot 列表失败: {e}"))
    }

    /// 读取指定 Bot 的完整 `BotConfig`。
    pub fn get_bot_config(&self, bot_id: &str) -> Result<BotConfig, String> {
        validate_bot_id(bot_id)?;
        let path = self.bot_toml_path(bot_id);
        if !path.is_file() {
            return Err(format!("Bot `{bot_id}` 不存在"));
        }
        let raw = fs::read_to_string(&path).map_err(|e| format!("读取 bot.toml 失败: {e}"))?;
        parse_bot_toml(&raw)
    }

    /// 读取完整 Bot 详情视图。
    pub fn get_bot_detail(&self, bot_id: &str) -> Result<BotDetailView, String> {
        let config = self.get_bot_config(bot_id)?;
        let dir = self.bot_dir(bot_id);
        let memory_files = list_memory_files(&dir).unwrap_or_default();
        Ok(BotDetailView {
            config,
            bot_dir: dir.display().to_string(),
            config_path: dir.join("bot.toml").display().to_string(),
            memory_files,
        })
    }

    /// 整体更新 Bot 配置。
    pub fn update_bot_config(&self, cfg: BotConfig) -> Result<BotDetailView, String> {
        if !self.bot_toml_path(&cfg.id).is_file() {
            return Err(format!("Bot `{}` 不存在", cfg.id));
        }
        if cfg.channel_bindings.len() > 1 {
            return Err("每个助手仅允许绑定一个外部 IM 通道".into());
        }
        self.persist_config(&cfg)?;
        self.get_bot_detail(&cfg.id)
    }

    /// 通过常用点分路径 patch `bot.toml`（供 `zf bot edit --set key=val` 与轻量 API 调用）。
    pub fn patch_bot_config(&self, bot_id: &str, key: &str, value: &str) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        let k = key.trim();
        let v = value.trim();
        match k {
            "name" => cfg.name = v.to_string(),
            "description" => cfg.description = v.to_string(),
            "avatar" => {
                cfg.avatar = if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                };
            }
            "enabled" => cfg.enabled = parse_bool(k, v)?,
            "tags" => {
                cfg.tags = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
            "execution.runtime_id" => {
                cfg.execution.runtime_id = if v.is_empty() { None } else { Some(v.to_string()) };
            }
            "execution.model" => {
                cfg.execution.model = if v.is_empty() { None } else { Some(v.to_string()) };
            }
            "execution.reasoning_effort" => {
                cfg.execution.reasoning_effort =
                    if v.is_empty() { None } else { Some(v.to_string()) };
            }
            "execution.working_dir_mode" => cfg.execution.working_dir_mode = v.to_string(),
            "execution.max_concurrent_runs" => {
                cfg.execution.max_concurrent_runs = v
                    .parse::<u32>()
                    .map_err(|_| format!("`{k}` 必须为正整数，收到 `{v}`"))?;
            }
            "work_mode.reactive" => cfg.work_mode.reactive = parse_bool(k, v)?,
            "work_mode.response_style" => {
                cfg.work_mode.response_style =
                    if v.is_empty() { None } else { Some(v.to_string()) };
            }
            "work_mode.heartbeat.enabled" => cfg.work_mode.heartbeat.enabled = parse_bool(k, v)?,
            "work_mode.heartbeat.interval_secs" => {
                cfg.work_mode.heartbeat.interval_secs = v
                    .parse::<u64>()
                    .map_err(|_| format!("`{k}` 必须为非负整数秒，收到 `{v}`"))?;
            }
            "scopes.allow_shell_in_bot_home" => {
                cfg.scopes.allow_shell_in_bot_home = parse_bool(k, v)?;
            }
            "group_policy.respond_when" => cfg.group_policy.respond_when = v.to_string(),
            "group_policy.max_bot_hops" => {
                cfg.group_policy.max_bot_hops = v
                    .parse::<u32>()
                    .map_err(|_| format!("`{k}` 必须为正整数，收到 `{v}`"))?;
            }
            "remote.default_target_host" => {
                cfg.remote.default_target_host = if v.is_empty() {
                    "local".to_string()
                } else {
                    v.to_string()
                };
            }
            "remote.allowed_hosts" => {
                cfg.remote.allowed_hosts = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
            _ => {
                // 通用兜底：交由 TOML Value 路径解析（仅支持二级内常规键提示清晰错误）
                return Err(format!(
                    "暂不支持点分路径 `{k}`，请直接编辑 bot.toml 或使用完整配置更新接口"
                ));
            }
        }
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    /// 快捷更新 Bot 工作模式（无需重写整份配置）。
    pub fn update_bot_mode(
        &self,
        bot_id: &str,
        input: UpdateBotModeInput,
    ) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        if let Some(r) = input.reactive {
            cfg.work_mode.reactive = r;
        }
        if let Some(hb_en) = input.heartbeat_enabled {
            cfg.work_mode.heartbeat.enabled = hb_en;
        }
        if let Some(hb_sec) = input.heartbeat_interval_secs {
            cfg.work_mode.heartbeat.interval_secs = hb_sec;
        }
        if let Some(qh) = input.quiet_hours {
            cfg.work_mode.quiet_hours = qh;
        }
        if let Some(rs) = input.response_style {
            cfg.work_mode.response_style =
                if rs.trim().is_empty() { None } else { Some(rs) };
        }
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    /// 克隆现有 Bot（复制 `bot.toml` 与全部记忆文件，不复制 `runtime/` 运行态）。
    pub fn clone_bot(
        &self,
        src_bot_id: &str,
        new_bot_id: &str,
        new_name: Option<&str>,
    ) -> Result<BotDetailView, String> {
        validate_bot_id(new_bot_id)?;
        if self.bot_toml_path(new_bot_id).is_file() {
            return Err(format!("目标 Bot `{new_bot_id}` 已存在"));
        }
        let mut cfg = self.get_bot_config(src_bot_id)?;
        cfg.id = new_bot_id.to_string();
        if let Some(n) = new_name.map(str::trim).filter(|s| !s.is_empty()) {
            cfg.name = n.to_string();
        } else {
            cfg.name = format!("{} (副本)", cfg.name);
        }
        // 避免两个克隆 Bot 误共用同一个外部通道账号绑定，并为工作流绑定重新分配唯一 ID
        cfg.channel_bindings.clear();
        for wb in &mut cfg.workflow_bindings {
            wb.id = format!("wb-{}", &Uuid::new_v4().simple().to_string()[..8]);
        }

        let src_dir = self.bot_dir(src_bot_id);
        let dst_dir = self.bot_dir(new_bot_id);
        copy_dir_skip_runtime(&src_dir, &dst_dir)?;
        self.persist_config(&cfg)?;
        init_bot_home_files(&dst_dir, &cfg)?;
        self.get_bot_detail(new_bot_id)
    }

    /// 启用或禁用 Bot。
    pub fn set_enabled(&self, bot_id: &str, enabled: bool) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        cfg.enabled = enabled;
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    /// 删除 Bot：`purge_memory = false` 时原子归档到 `.archived/<id>-<ts>`。
    pub fn delete_bot(&self, bot_id: &str, purge_memory: bool) -> Result<(), String> {
        validate_bot_id(bot_id)?;
        let dir = self.bot_dir(bot_id);
        if dir.exists() {
            if purge_memory {
                fs::remove_dir_all(&dir).map_err(|e| format!("清理 Bot 目录失败: {e}"))?;
            } else {
                let arch_root = self.bots_root.join(".archived");
                fs::create_dir_all(&arch_root).map_err(|e| format!("创建归档目录失败: {e}"))?;
                let ts = Utc::now().format("%Y%m%d%H%M%S").to_string();
                let dst = arch_root.join(format!("{bot_id}-{ts}"));
                fs::rename(&dir, &dst).map_err(|e| format!("归档 Bot 目录失败: {e}"))?;
            }
        }
        self.store
            .delete_bot(bot_id)
            .map_err(|e| format!("删除 Bot 索引失败: {e}"))?;
        Ok(())
    }

    // ------------------------------------------------------------
    // 工作流与通道绑定管理
    // ------------------------------------------------------------

    pub fn bind_workflow(
        &self,
        bot_id: &str,
        mut binding: BotWorkflowBindingConfig,
    ) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        if binding.id.trim().is_empty() {
            binding.id = format!("wb-{}", &Uuid::new_v4().simple().to_string()[..8]);
        }
        cfg.workflow_bindings.retain(|b| b.id != binding.id);
        cfg.workflow_bindings.push(binding);
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    pub fn unbind_workflow(&self, bot_id: &str, binding_id: &str) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        let before = cfg.workflow_bindings.len();
        cfg.workflow_bindings.retain(|b| b.id != binding_id);
        if cfg.workflow_bindings.len() == before {
            return Err(format!("Bot `{bot_id}` 上未找到工作流绑定 `{binding_id}`"));
        }
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    pub fn bind_channel(
        &self,
        bot_id: &str,
        account_id: &str,
        dm_policy: DmPolicy,
        group_policy: GroupAccessPolicy,
        _is_primary: bool,
    ) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        let trimmed_acc_id = account_id.trim();
        if trimmed_acc_id.is_empty() {
            return Err("全局 IM 账号 ID 不能为空".into());
        }
        if self
            .store
            .get_channel_account(trimmed_acc_id)
            .map_err(|e| format!("查询全局 IM 账号失败: {e}"))?
            .is_none()
        {
            return Err(format!(
                "未找到全局 IM 账号 `{trimmed_acc_id}`，请先在「设置 → IM 通道」中创建全局账号"
            ));
        }
        // 每个助手仅允许绑定一个外部 IM 通道：绑定新账号时直接替换原有绑定并设为主通道；
        // persist_config 会统一校验该账号未被其他助手独占绑定。
        cfg.channel_bindings = vec![BotChannelBindingConfig {
            account_id: trimmed_acc_id.to_string(),
            dm_policy,
            group_policy,
            require_mention_in_group: true,
            ignore_mention_all: true,
            allowed_chats: Vec::new(),
            allowed_users: Vec::new(),
            is_primary: true,
        }];
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    pub fn unbind_channel(&self, bot_id: &str, account_id: &str) -> Result<BotDetailView, String> {
        let mut cfg = self.get_bot_config(bot_id)?;
        let before = cfg.channel_bindings.len();
        cfg.channel_bindings.retain(|c| c.account_id != account_id);
        if cfg.channel_bindings.len() == before {
            return Err(format!("Bot `{bot_id}` 上未找到通道绑定 `{account_id}`"));
        }
        self.persist_config(&cfg)?;
        self.get_bot_detail(bot_id)
    }

    // ------------------------------------------------------------
    // 记忆与审计代理
    // ------------------------------------------------------------

    pub fn list_memory_files(&self, bot_id: &str) -> Result<Vec<String>, String> {
        let _ = self.get_bot_config(bot_id)?;
        list_memory_files(&self.bot_dir(bot_id))
    }

    pub fn read_memory_file(&self, bot_id: &str, rel_path: &str) -> Result<String, String> {
        let _ = self.get_bot_config(bot_id)?;
        read_memory_file(&self.bot_dir(bot_id), rel_path)
    }

    pub fn write_memory_file(
        &self,
        bot_id: &str,
        rel_path: &str,
        content: &str,
    ) -> Result<(), String> {
        let _ = self.get_bot_config(bot_id)?;
        write_memory_file(&self.bot_dir(bot_id), rel_path, content)
    }

    pub fn list_audit_logs(
        &self,
        bot_id: &str,
        limit: usize,
    ) -> Result<Vec<BotAuditLogRecord>, String> {
        self.store
            .list_bot_audit_logs(bot_id, limit.max(1).min(500))
            .map_err(|e| format!("查询审计日志失败: {e}"))
    }

    // ------------------------------------------------------------
    // ActionItem 一等行动项管理
    // ------------------------------------------------------------

    pub fn create_action_item(
        &self,
        input: CreateActionItemInput,
    ) -> Result<ActionItemRecord, String> {
        if input.title.trim().is_empty() {
            return Err("行动项标题不能为空".into());
        }
        let now = Utc::now().to_rfc3339();
        let rec = ActionItemRecord {
            id: format!("act-{}", &Uuid::new_v4().simple().to_string()[..10]),
            title: input.title.trim().to_string(),
            description: input.description,
            priority: input.priority,
            status: ActionItemStatus::Open,
            owner_kind: input.owner_kind,
            owner_ref: input.owner_ref,
            creator_bot_id: input.creator_bot_id,
            source: input.source,
            linked_workspace_id: input.linked_workspace_id,
            linked_flow_id: input.linked_flow_id,
            linked_room_id: input.linked_room_id,
            linked_external_chat_id: input.linked_external_chat_id,
            due_at: input.due_at,
            next_followup_at: input.next_followup_at,
            last_nudged_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store
            .upsert_action_item(&rec)
            .map_err(|e| format!("创建行动项失败: {e}"))?;
        Ok(rec)
    }

    pub fn list_action_items(
        &self,
        filter: &ActionItemFilter,
    ) -> Result<Vec<ActionItemRecord>, String> {
        self.store
            .list_action_items(filter)
            .map_err(|e| format!("查询行动项失败: {e}"))
    }

    pub fn update_action_item_status(
        &self,
        action_id: &str,
        status: ActionItemStatus,
        note: Option<&str>,
    ) -> Result<ActionItemRecord, String> {
        self.store
            .update_action_item_status(action_id, status, note)
            .map_err(|e| format!("更新行动项失败: {e}"))
    }
}

fn parse_bool(key: &str, val: &str) -> Result<bool, String> {
    match val.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("`{key}` 必须为布尔值（true/false），收到 `{val}`")),
    }
}

fn copy_dir_skip_runtime(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目标目录失败: {e}"))?;
    let entries = fs::read_dir(src).map_err(|e| format!("读取源目录失败: {e}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "runtime" {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(&name);
        if sp.is_dir() {
            copy_dir_skip_runtime(&sp, &dp)?;
        } else if sp.is_file() {
            fs::copy(&sp, &dp).map_err(|e| format!("复制文件 `{}` 失败: {e}", sp.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::bot::BotWorkflowBindingMode;

    #[test]
    fn bot_manager_lifecycle_clone_archive_and_disk_sync() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let mgr = BotManager::new(dir.path().join("bots"), store.clone()).unwrap();

        let created = mgr
            .create_bot(CreateBotInput {
                id: "my-helper".into(),
                name: "我的助手".into(),
                description: "自由定义".into(),
                avatar: None,
                tags: vec!["personal".into()],
                runtime_id: Some("codex".into()),
                model: Some("default".into()),
                remote: None,
                bot_toml_override: None,
            })
            .unwrap();
        assert_eq!(created.config.id, "my-helper");
        assert!(created.memory_files.contains(&"SOUL.md".to_string()));

        // 工作模式快捷切换
        let updated = mgr
            .update_bot_mode(
                "my-helper",
                UpdateBotModeInput {
                    heartbeat_enabled: Some(true),
                    heartbeat_interval_secs: Some(300),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(updated.config.work_mode.heartbeat.enabled);
        assert_eq!(updated.config.work_mode.heartbeat.interval_secs, 300);

        // 绑定工作流与通道
        let bound = mgr
            .bind_workflow(
                "my-helper",
                BotWorkflowBindingConfig {
                    id: "wb-a".into(),
                    workflow_id: "wf-1".into(),
                    mode: BotWorkflowBindingMode::Trigger,
                    workspace_id: None,
                    description: "触发测试".into(),
                    events: vec![],
                    schedule: None,
                    notify_target: None,
                    auto_create_room: false,
                    enabled: true,
                },
            )
            .unwrap();
        assert_eq!(bound.config.workflow_bindings.len(), 1);

        // 绑定全局 IM 账号前必须先在全局通道表存在
        assert!(mgr
            .bind_channel(
                "my-helper",
                "missing-account",
                DmPolicy::Pairing,
                GroupAccessPolicy::Allowlist,
                true,
            )
            .is_err());

        let now = chrono::Utc::now().to_rfc3339();
        for acc_id in ["feishu-main", "im-second"] {
            store
                .upsert_channel_account(&zf_store::ChannelAccountRecord {
                    id: acc_id.into(),
                    kind: "feishu".into(),
                    display_name: acc_id.into(),
                    region: "feishu".into(),
                    transport: "websocket".into(),
                    app_id: format!("cli_{acc_id}"),
                    secret_ref: format!("vault:channel:{acc_id}:app_secret"),
                    bot_external_id: None,
                    enabled: true,
                    status: "connected".into(),
                    last_error: None,
                    updated_at: now.clone(),
                    bound_bot_id: None,
                    bound_bot_name: None,
                })
                .unwrap();
        }

        let bound_ch = mgr
            .bind_channel(
                "my-helper",
                "feishu-main",
                DmPolicy::Pairing,
                GroupAccessPolicy::Allowlist,
                true,
            )
            .unwrap();
        assert_eq!(bound_ch.config.channel_bindings.len(), 1);
        assert!(bound_ch.config.channel_bindings[0].is_primary);

        // 绑定新通道时自动替换原有绑定（单 Bot 仅允许一个 IM 通道）
        let rebound = mgr
            .bind_channel(
                "my-helper",
                "im-second",
                DmPolicy::Open,
                GroupAccessPolicy::Allowlist,
                false,
            )
            .unwrap();
        assert_eq!(rebound.config.channel_bindings.len(), 1);
        assert_eq!(rebound.config.channel_bindings[0].account_id, "im-second");
        assert!(rebound.config.channel_bindings[0].is_primary);

        // update_bot_config 显式传入超过 1 个绑定应被拒绝
        let mut invalid_cfg = rebound.config.clone();
        invalid_cfg.channel_bindings.push(BotChannelBindingConfig {
            account_id: "im-extra".into(),
            dm_policy: DmPolicy::Pairing,
            group_policy: GroupAccessPolicy::Allowlist,
            require_mention_in_group: true,
            ignore_mention_all: true,
            allowed_chats: Vec::new(),
            allowed_users: Vec::new(),
            is_primary: false,
        });
        assert!(mgr.update_bot_config(invalid_cfg).is_err());

        // 写入记忆并克隆
        mgr.write_memory_file("my-helper", "MEMORY.md", "偏好简洁总结")
            .unwrap();
        let cloned = mgr
            .clone_bot("my-helper", "my-helper-2", Some("助手二号"))
            .unwrap();
        assert_eq!(cloned.config.name, "助手二号");
        // 克隆体不会误共用通道绑定
        assert!(cloned.config.channel_bindings.is_empty());

        // 单账号独占绑定：my-helper-2 不能绑定已被 my-helper 占用的 im-second
        let conflict_err = mgr
            .bind_channel(
                "my-helper-2",
                "im-second",
                DmPolicy::Pairing,
                GroupAccessPolicy::Allowlist,
                true,
            )
            .unwrap_err();
        assert!(conflict_err.contains("已被助手"));

        // 通过 update_bot_config 直接写入已占用账号也必须被拒绝
        let mut conflict_cfg = cloned.config.clone();
        conflict_cfg.channel_bindings = vec![BotChannelBindingConfig {
            account_id: "im-second".into(),
            dm_policy: DmPolicy::Pairing,
            group_policy: GroupAccessPolicy::Allowlist,
            require_mention_in_group: true,
            ignore_mention_all: true,
            allowed_chats: Vec::new(),
            allowed_users: Vec::new(),
            is_primary: true,
        }];
        assert!(mgr.update_bot_config(conflict_cfg).is_err());

        // 解绑后，其他助手可以重新绑定该全局账号
        mgr.unbind_channel("my-helper", "im-second").unwrap();
        let rebound_other = mgr
            .bind_channel(
                "my-helper-2",
                "im-second",
                DmPolicy::Pairing,
                GroupAccessPolicy::Allowlist,
                true,
            )
            .unwrap();
        assert_eq!(rebound_other.config.channel_bindings[0].account_id, "im-second");
        assert_eq!(
            mgr.read_memory_file("my-helper-2", "MEMORY.md").unwrap(),
            "偏好简洁总结"
        );

        // 全新 Store 从磁盘同步
        let store2 = Store::open(&dir.path().join("db2.sqlite")).unwrap();
        let mgr2 = BotManager::new(dir.path().join("bots"), store2).unwrap();
        assert_eq!(mgr2.sync_from_disk().unwrap(), 2);
        assert_eq!(mgr2.list_bots(None, false).unwrap().len(), 2);

        // 归档删除（默认保留记忆）
        mgr.delete_bot("my-helper-2", false).unwrap();
        assert!(mgr.get_bot_config("my-helper-2").is_err());
        assert!(dir.path().join("bots/.archived").is_dir());

        // ActionItem
        let act = mgr
            .create_action_item(CreateActionItemInput {
                title: "验收 M1".into(),
                description: "测试全部通过".into(),
                priority: ActionPriority::P1,
                owner_kind: "human".into(),
                owner_ref: "me".into(),
                creator_bot_id: Some("my-helper".into()),
                source: "manual".into(),
                linked_workspace_id: None,
                linked_flow_id: None,
                linked_room_id: None,
                linked_external_chat_id: None,
                due_at: None,
                next_followup_at: None,
            })
            .unwrap();
        let done = mgr
            .update_action_item_status(&act.id, ActionItemStatus::Done, Some("OK"))
            .unwrap();
        assert_eq!(done.status, ActionItemStatus::Done);
    }
}
