//! 飞书 / Lark Open API HTTP 客户端（独立账号隔离、Token 自动续期与最小权限封装）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use zf_contracts::zeroflow_channel::types::UserSummary;

/// 单个飞书机器人账号配置（支持从 `env:VAR_NAME` 或直接值读取 `app_secret`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeishuAccountConfig {
    pub app_id: String,
    #[serde(default)]
    pub app_secret: Option<String>,
    #[serde(default)]
    pub secret_ref: Option<String>,
    /// `feishu`（中国大陆）| `lark`（国际版）
    #[serde(default = "default_region")]
    pub region: String,
    /// 可选自定义 API 根地址（仅用于本地端到端测试或私有化代理，未设置时按 region 选择官方域名）。
    #[serde(default)]
    pub base_url: Option<String>,
}

fn default_region() -> String {
    "feishu".to_string()
}

impl FeishuAccountConfig {
    pub fn base_url(&self) -> &str {
        if let Some(custom) = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return custom.trim_end_matches('/');
        }
        if self.region.eq_ignore_ascii_case("lark") {
            "https://open.larksuite.com"
        } else {
            "https://open.feishu.cn"
        }
    }

    pub fn resolve_secret(&self) -> Result<String, String> {
        if let Some(direct) = self
            .app_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(direct.to_string());
        }
        if let Some(r) = self
            .secret_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(env_name) = r.strip_prefix("env:") {
                return std::env::var(env_name.trim())
                    .map_err(|_| format!("未找到飞书密钥环境变量 `{}`", env_name.trim()));
            }
            return Ok(r.to_string());
        }
        Err("飞书账号缺少 app_secret 或 secret_ref（推荐格式 `env:FEISHU_SECRET_XXX`）".into())
    }
}

#[derive(Debug, Clone)]
pub struct FeishuBotInfo {
    pub open_id: String,
    pub app_name: String,
}

#[derive(Debug, Clone)]
pub struct WsEndpointInfo {
    pub url: String,
    pub ping_interval_secs: u64,
    pub reconnect_interval_secs: u64,
}

struct CachedToken {
    token: String,
    expires_at: Instant,
}

/// 每个飞书账号独立的 Open API 客户端实例。
#[derive(Clone)]
pub struct FeishuApiClient {
    http: reqwest::Client,
    config: FeishuAccountConfig,
    token_cache: Arc<Mutex<Option<CachedToken>>>,
    /// 按 `open_id` 缓存真实用户名（含 `None` 负缓存，避免权限不足时反复调用）。
    user_name_cache: Arc<Mutex<HashMap<String, Option<String>>>>,
    /// 按 `chat_id` 缓存真实群名称（含 `None` 负缓存，避免权限不足时反复调用）。
    chat_name_cache: Arc<Mutex<HashMap<String, Option<String>>>>,
}

impl FeishuApiClient {
    pub fn new(config: FeishuAccountConfig) -> Result<Self, String> {
        if config.app_id.trim().is_empty() {
            return Err("飞书 app_id 不能为空".into());
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("初始化飞书 HTTP 客户端失败: {e}"))?;
        Ok(Self {
            http,
            config,
            token_cache: Arc::new(Mutex::new(None)),
            user_name_cache: Arc::new(Mutex::new(HashMap::new())),
            chat_name_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn config(&self) -> &FeishuAccountConfig {
        &self.config
    }

    /// 获取并自动缓存 `tenant_access_token`（提前 5 分钟续期）。
    pub async fn tenant_access_token(&self) -> Result<String, String> {
        {
            let guard = self.token_cache.lock().await;
            if let Some(cached) = guard.as_ref() {
                if cached.expires_at > Instant::now() {
                    return Ok(cached.token.clone());
                }
            }
        }
        let secret = self.config.resolve_secret()?;
        let url = format!(
            "{}/open-apis/auth/v3/tenant_access_token/internal",
            self.config.base_url()
        );
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "app_id": self.config.app_id,
                "app_secret": secret,
            }))
            .send()
            .await
            .map_err(|e| format!("请求飞书 tenant_access_token 失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书 token 响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "获取飞书 tenant_access_token 失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        let token = val["tenant_access_token"]
            .as_str()
            .ok_or_else(|| "飞书响应缺少 tenant_access_token".to_string())?
            .to_string();
        let expire_secs = val["expire"].as_u64().unwrap_or(7200);
        let ttl = expire_secs.saturating_sub(300).max(60);
        let mut guard = self.token_cache.lock().await;
        *guard = Some(CachedToken {
            token: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(ttl),
        });
        Ok(token)
    }

    /// 探测机器人基本信息（校验凭据有效性并获取 `open_id`）。
    pub async fn probe_bot_info(&self) -> Result<FeishuBotInfo, String> {
        let token = self.tenant_access_token().await?;
        let url = format!("{}/open-apis/bot/v3/info", self.config.base_url());
        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| format!("探测飞书机器人信息失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书机器人信息失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "飞书机器人探测失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(FeishuBotInfo {
            open_id: val["bot"]["open_id"].as_str().unwrap_or("").to_string(),
            app_name: val["bot"]["app_name"].as_str().unwrap_or("").to_string(),
        })
    }

    /// 获取飞书官方 WebSocket 长连接地址。
    pub async fn fetch_ws_endpoint(&self) -> Result<WsEndpointInfo, String> {
        let secret = self.config.resolve_secret()?;
        let url = format!("{}/callback/ws/endpoint", self.config.base_url());
        let resp = self
            .http
            .post(&url)
            .header("locale", "zh")
            .json(&serde_json::json!({
                "AppID": self.config.app_id,
                "AppSecret": secret,
            }))
            .send()
            .await
            .map_err(|e| format!("请求飞书长连接端点失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书长连接端点响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "获取飞书长连接端点失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        let ws_url = val["data"]["URL"]
            .as_str()
            .ok_or_else(|| "飞书长连接端点缺少 data.URL".to_string())?
            .to_string();
        let ping_interval_secs = val["data"]["ClientConfig"]["PingInterval"]
            .as_u64()
            .unwrap_or(120)
            .max(15);
        let reconnect_interval_secs = val["data"]["ClientConfig"]["ReconnectInterval"]
            .as_u64()
            .unwrap_or(10)
            .max(2);
        Ok(WsEndpointInfo {
            url: ws_url,
            ping_interval_secs,
            reconnect_interval_secs,
        })
    }

    /// 发送消息（支持 `text` / `interactive` 卡片或自定义 `{msg_type, content}` JSON）。
    pub async fn send_message(&self, chat_id: &str, content_json: &str) -> Result<String, String> {
        let token = self.tenant_access_token().await?;
        let receive_id_type = if chat_id.starts_with("ou_") {
            "open_id"
        } else if chat_id.starts_with("on_") {
            "union_id"
        } else {
            "chat_id"
        };
        let (msg_type, content_str) = normalize_outbound_content(content_json);
        let url = format!(
            "{}/open-apis/im/v1/messages?receive_id_type={receive_id_type}",
            self.config.base_url()
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "receive_id": chat_id,
                "msg_type": msg_type,
                "content": content_str,
            }))
            .send()
            .await
            .map_err(|e| format!("发送飞书消息失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书发消息响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "发送飞书消息失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(val["data"]["message_id"].as_str().unwrap_or("").to_string())
    }

    /// 原地更新交互卡片消息（审批双端同步用）。
    pub async fn update_message(&self, message_id: &str, content_json: &str) -> Result<(), String> {
        let token = self.tenant_access_token().await?;
        let (_, content_str) = normalize_outbound_content(content_json);
        let url = format!(
            "{}/open-apis/im/v1/messages/{message_id}",
            self.config.base_url()
        );
        let resp = self
            .http
            .patch(&url)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "content": content_str,
            }))
            .send()
            .await
            .map_err(|e| format!("更新飞书卡片失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书更新卡片响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "更新飞书卡片失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(())
    }

    /// 回复指定消息。
    pub async fn reply_message(
        &self,
        reply_to_message_id: &str,
        content_json: &str,
    ) -> Result<String, String> {
        let token = self.tenant_access_token().await?;
        let (msg_type, content_str) = normalize_outbound_content(content_json);
        let url = format!(
            "{}/open-apis/im/v1/messages/{reply_to_message_id}/reply",
            self.config.base_url()
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "msg_type": msg_type,
                "content": content_str,
            }))
            .send()
            .await
            .map_err(|e| format!("回复飞书消息失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书回复响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "回复飞书消息失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(val["data"]["message_id"].as_str().unwrap_or("").to_string())
    }

    /// 主动建群并拉入真实同事与多个飞书机器人应用。
    pub async fn create_group(
        &self,
        name: &str,
        member_ids: &[String],
        bot_app_ids: &[String],
        description: Option<&str>,
    ) -> Result<String, String> {
        let token = self.tenant_access_token().await?;
        let url = format!(
            "{}/open-apis/im/v1/chats?user_id_type=open_id",
            self.config.base_url()
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "name": name,
                "description": description.unwrap_or(""),
                "user_id_list": member_ids,
                "bot_id_list": bot_app_ids,
                "chat_mode": "group",
                "chat_type": "private",
            }))
            .send()
            .await
            .map_err(|e| format!("创建飞书群聊失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书建群响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "创建飞书群聊失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(val["data"]["chat_id"].as_str().unwrap_or("").to_string())
    }

    /// 管理群成员（拉人/拉机器人/移除成员）。
    pub async fn manage_group_members(
        &self,
        chat_id: &str,
        add_user_ids: &[String],
        add_bot_app_ids: &[String],
        remove_ids: &[String],
    ) -> Result<(), String> {
        let token = self.tenant_access_token().await?;
        if !add_user_ids.is_empty() || !add_bot_app_ids.is_empty() {
            let mut id_list = Vec::new();
            id_list.extend(add_user_ids.iter().cloned());
            id_list.extend(add_bot_app_ids.iter().cloned());
            let member_id_type = if !add_user_ids.is_empty() {
                "open_id"
            } else {
                "app_id"
            };
            let url = format!(
                "{}/open-apis/im/v1/chats/{chat_id}/members?member_id_type={member_id_type}",
                self.config.base_url()
            );
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&token)
                .json(&serde_json::json!({ "id_list": id_list }))
                .send()
                .await
                .map_err(|e| format!("添加飞书群成员失败: {e}"))?;
            let val: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| format!("解析添加飞书群成员响应失败: {e}"))?;
            if val["code"].as_i64() != Some(0) {
                return Err(format!(
                    "添加飞书群成员失败（code={}）: {}",
                    val["code"].as_i64().unwrap_or(-1),
                    val["msg"].as_str().unwrap_or("unknown")
                ));
            }
        }
        if !remove_ids.is_empty() {
            let url = format!(
                "{}/open-apis/im/v1/chats/{chat_id}/members?member_id_type=open_id",
                self.config.base_url()
            );
            let resp = self
                .http
                .delete(&url)
                .bearer_auth(&token)
                .json(&serde_json::json!({ "id_list": remove_ids }))
                .send()
                .await
                .map_err(|e| format!("移除飞书群成员失败: {e}"))?;
            let val: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| format!("解析移除飞书群成员响应失败: {e}"))?;
            if val["code"].as_i64() != Some(0) {
                return Err(format!(
                    "移除飞书群成员失败（code={}）: {}",
                    val["code"].as_i64().unwrap_or(-1),
                    val["msg"].as_str().unwrap_or("unknown")
                ));
            }
        }
        Ok(())
    }

    /// 归档/解散飞书群聊。
    pub async fn archive_group(&self, chat_id: &str) -> Result<(), String> {
        let token = self.tenant_access_token().await?;
        let url = format!(
            "{}/open-apis/im/v1/chats/{chat_id}",
            self.config.base_url()
        );
        let resp = self
            .http
            .delete(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| format!("解散飞书群聊失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析解散飞书群聊响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "解散飞书群聊失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        Ok(())
    }

    /// 按邮箱或查询关键词检索用户（需 `contact:user.base:readonly` 等权限）。
    pub async fn lookup_users(&self, query: &str) -> Result<Vec<UserSummary>, String> {
        let token = self.tenant_access_token().await?;
        let url = format!(
            "{}/open-apis/contact/v3/users/batch_get_id?user_id_type=open_id",
            self.config.base_url()
        );
        let body = if query.contains('@') {
            serde_json::json!({ "emails": [query.trim()] })
        } else {
            serde_json::json!({ "mobiles": [query.trim()] })
        };
        let resp = self
            .http
            .post(&url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("检索飞书用户失败: {e}"))?;
        let val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("解析飞书用户检索响应失败: {e}"))?;
        if val["code"].as_i64() != Some(0) {
            return Err(format!(
                "检索飞书用户失败（code={}）: {}",
                val["code"].as_i64().unwrap_or(-1),
                val["msg"].as_str().unwrap_or("unknown")
            ));
        }
        let list = val["data"]["user_list"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        Ok(list
            .into_iter()
            .filter_map(|item| {
                let id = item["user_id"].as_str()?.to_string();
                Some(UserSummary {
                    external_id: id,
                    display_name: query.trim().to_string(),
                    email: item["email"].as_str().map(ToString::to_string),
                    department: None,
                })
            })
            .collect())
    }

    /// 按 `open_id` 查询并缓存飞书真实用户名（权限不足或网络异常时缓存 `None` 静默降级）。
    pub async fn resolve_user_name(&self, open_id: &str) -> Option<String> {
        let id = open_id.trim();
        if id.is_empty() {
            return None;
        }
        {
            let guard = self.user_name_cache.lock().await;
            if let Some(cached) = guard.get(id) {
                return cached.clone();
            }
        }
        let resolved = match self.tenant_access_token().await {
            Ok(token) => {
                let url = format!(
                    "{}/open-apis/contact/v3/users/{id}?user_id_type=open_id",
                    self.config.base_url()
                );
                match self.http.get(&url).bearer_auth(token).send().await {
                    Ok(resp) => resp.json::<serde_json::Value>().await.ok().and_then(|val| {
                        if val["code"].as_i64() != Some(0) {
                            return None;
                        }
                        val["data"]["user"]["name"]
                            .as_str()
                            .or_else(|| val["data"]["user"]["en_name"].as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    }),
                    Err(_) => None,
                }
            }
            Err(_) => None,
        };
        self.user_name_cache
            .lock()
            .await
            .insert(id.to_string(), resolved.clone());
        resolved
    }

    /// 按 `chat_id` 查询并缓存飞书真实群名称（权限不足或网络异常时缓存 `None` 静默降级）。
    pub async fn resolve_chat_name(&self, chat_id: &str) -> Option<String> {
        let id = chat_id.trim();
        if id.is_empty() {
            return None;
        }
        {
            let guard = self.chat_name_cache.lock().await;
            if let Some(cached) = guard.get(id) {
                return cached.clone();
            }
        }
        let resolved = match self.tenant_access_token().await {
            Ok(token) => {
                let url = format!("{}/open-apis/im/v1/chats/{id}", self.config.base_url());
                match self.http.get(&url).bearer_auth(token).send().await {
                    Ok(resp) => resp.json::<serde_json::Value>().await.ok().and_then(|val| {
                        if val["code"].as_i64() != Some(0) {
                            return None;
                        }
                        val["data"]["name"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    }),
                    Err(_) => None,
                }
            }
            Err(_) => None,
        };
        self.chat_name_cache
            .lock()
            .await
            .insert(id.to_string(), resolved.clone());
        resolved
    }
}

/// 标准化出站消息体：支持直接传入纯文本、`{"msg_type","content"}` 或飞书交互卡片 JSON。
pub fn normalize_outbound_content(raw: &str) -> (&'static str, String) {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(msg_type) = val["msg_type"].as_str() {
            let content = if let Some(s) = val["content"].as_str() {
                s.to_string()
            } else {
                serde_json::to_string(&val["content"]).unwrap_or_default()
            };
            let normalized_type = if msg_type == "interactive" {
                "interactive"
            } else if msg_type == "post" {
                "post"
            } else {
                "text"
            };
            return (normalized_type, content);
        }
        // 直接传入飞书卡片对象（含 `elements` / `card_link` / `header`）
        if val.get("elements").is_some() || val.get("schema").is_some() {
            return ("interactive", serde_json::to_string(&val).unwrap_or_default());
        }
        if let Some(t) = val["text"].as_str() {
            return (
                "text",
                serde_json::json!({ "text": t }).to_string(),
            );
        }
    }
    ("text", serde_json::json!({ "text": raw }).to_string())
}
