//! ZeroFlow 资产集市与自包含资产插件打包（`.zfw` = `tar + zstd + CHECKSUMS.blake3 + SIGNATURE.toml`）、
//! Ed25519 签名/信任策略校验、跨资产（Workflow / Agent / Skill / MCP / Hook / Template）交叉校验与本地目录索引。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use tar::{Archive, Builder, EntryType, Header};
use thiserror::Error;
use zf_contracts::agent::{
    normalize_agent_id, parse_agent_markdown, AgentDefinition, AgentHookConfig, AgentHookKind,
};
use zf_contracts::dsl::{parse_workflow_yaml, NodeSpec, WorkflowSpec};
use zf_contracts::namespace::{
    is_core_agent_ref, is_core_mcp_id, is_core_skill_id, qualify_id, split_namespaced_id,
};
use zf_contracts::plan::is_valid_slug;

#[derive(Debug, Error)]
pub enum MarketError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML 解析或序列化失败: {0}")]
    Toml(String),
    #[error("资产插件包校验失败: {0}")]
    Validation(String),
    #[error("安全告警: `.zfw` 归档包含非法路径 `{0}`")]
    UnsafePath(String),
    #[error("校验和失败: 文件 `{path}` 预期 {expected}，实际 {actual}")]
    ChecksumMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("密码学错误: {0}")]
    Crypto(String),
    #[error("Ed25519 签名校验失败: {0}")]
    SignatureInvalid(String),
    #[error("发布者 `{0}` 不在信任策略允许名单中")]
    UntrustedPublisher(String),
    #[error("资产插件归档未包含 SIGNATURE.toml 签名，严格模式拒绝加载")]
    UnsignedArchive,
    #[error("资产插件包 `{0}` 未在市场中找到")]
    NotFound(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowPackageAssets {
    #[serde(default)]
    pub workflows_dir: Option<String>,
    #[serde(default)]
    pub agents_dir: Option<String>,
    #[serde(default)]
    pub skills_dir: Option<String>,
    #[serde(default)]
    pub templates_dir: Option<String>,
    #[serde(default)]
    pub mcp_file: Option<String>,
    #[serde(default)]
    pub hooks_file: Option<String>,
}

/// 资产插件清单中显式声明的工作流条目（支持多工作流插件）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowEntryDecl {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub layout: Option<String>,
}

/// 资产插件包清单（`zfw.toml`，同时兼容单工作流包、多工作流包与纯智能体包）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowPackageManifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_plugin_kind")]
    pub kind: String,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub workflows: Vec<WorkflowEntryDecl>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub assets: WorkflowPackageAssets,
}

/// 资产插件清单语义别名。
pub type AssetPluginManifest = WorkflowPackageManifest;

fn default_entry() -> String {
    String::new()
}

fn default_plugin_kind() -> String {
    "asset_plugin".to_string()
}

/// 插件内解析出的单个工作流内容。
#[derive(Debug, Clone)]
pub struct PluginWorkflowContent {
    pub local_id: String,
    pub rel_path: String,
    pub layout_rel_path: Option<String>,
    pub raw_yaml: String,
    pub spec: WorkflowSpec,
}

/// 插件内解析出的单个智能体定义。
#[derive(Debug, Clone)]
pub struct PluginAgentContent {
    pub local_id: String,
    pub rel_path: String,
    pub raw_md: String,
    pub definition: AgentDefinition,
}

/// 插件内解析出的单个 Skill 定义。
#[derive(Debug, Clone)]
pub struct PluginSkillContent {
    pub local_id: String,
    pub rel_dir: String,
    pub skill_md_path: PathBuf,
    pub content_md: String,
}

/// 插件内解析出的单个 MCP Server 定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMcpContent {
    pub local_id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
    pub tags: Vec<String>,
}

/// 插件内解析出的 Hooks 定义（同时支持插件全局钩子与按 Agent 绑定的钩子）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginHooksContent {
    #[serde(default)]
    pub plugin_hooks: Vec<AgentHookConfig>,
    #[serde(default)]
    pub agent_hooks: BTreeMap<String, Vec<AgentHookConfig>>,
}

impl PluginHooksContent {
    pub fn total_count(&self) -> usize {
        self.plugin_hooks.len() + self.agent_hooks.values().map(Vec::len).sum::<usize>()
    }
}

/// 自包含资产插件的完整静态解析结果。
#[derive(Debug, Clone)]
pub struct LoadedAssetPlugin {
    pub manifest: AssetPluginManifest,
    pub workflows: Vec<PluginWorkflowContent>,
    pub agents: Vec<PluginAgentContent>,
    pub skills: Vec<PluginSkillContent>,
    pub mcps: Vec<PluginMcpContent>,
    pub hooks: PluginHooksContent,
    pub templates: Vec<String>,
}

/// 轻量读取插件目录下的 `zfw.toml` 并返回清单 `id`（无需调用方额外依赖 `toml`）。
pub fn read_manifest_id(pkg_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(pkg_dir.join("zfw.toml")).ok()?;
    let val: toml::Value = toml::from_str(&raw).ok()?;
    val.get("id").and_then(|v| v.as_str()).map(ToString::to_string)
}

/// 将字符串中的 `${ZF_PLUGIN_ROOT}` 占位符替换为插件安装根目录的规范路径。
pub fn expand_plugin_root_placeholder(raw: &str, pkg_dir: &Path) -> String {
    if !raw.contains("${ZF_PLUGIN_ROOT}") {
        return raw.to_string();
    }
    let root = pkg_dir.display().to_string().replace('\\', "/");
    let root = root.trim_end_matches('/');
    raw.replace("${ZF_PLUGIN_ROOT}", root)
}

/// 从资产插件目录读取并解析 `mcp/servers.json`（或清单显式指定的 `mcp_file`）。
pub fn load_plugin_mcps_from_dir(
    pkg_dir: &Path,
    plugin_id: &str,
    explicit_file: Option<&str>,
) -> Result<Vec<PluginMcpContent>, MarketError> {
    let rel = explicit_file
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("mcp/servers.json");
    let path = pkg_dir.join(rel);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path)?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| MarketError::Validation(format!("解析 `{rel}` 失败: {e}")))?;
    let map = val
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .ok_or_else(|| {
            MarketError::Validation(format!("插件 MCP 配置 `{rel}` 必须包含 `mcpServers` 对象"))
        })?;

    let mut out = Vec::new();
    for (id, spec) in map {
        if !is_valid_slug(id) {
            return Err(MarketError::Validation(format!(
                "插件 `{plugin_id}` 的 MCP ID `{id}` 格式非法（须为小写 slug）"
            )));
        }
        let obj = spec.as_object().ok_or_else(|| {
            MarketError::Validation(format!("MCP `{id}` 配置项必须为 JSON 对象"))
        })?;
        let command = obj
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| expand_plugin_root_placeholder(s, pkg_dir))
            .filter(|s| !s.trim().is_empty());
        let url = obj
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| expand_plugin_root_placeholder(s, pkg_dir))
            .filter(|s| !s.trim().is_empty());
        if command.is_none() && url.is_none() {
            return Err(MarketError::Validation(format!(
                "插件 `{plugin_id}` 的 MCP `{id}` 缺少 `command` 或 `url`"
            )));
        }
        let transport = obj
            .get("type")
            .and_then(|v| v.as_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if url.is_some() {
                    "http".into()
                } else {
                    "stdio".into()
                }
            });
        let args = obj
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| expand_plugin_root_placeholder(s, pkg_dir)))
                    .collect()
            })
            .unwrap_or_default();
        let env = obj
            .get("env")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| {
                        v.as_str()
                            .map(|s| (k.clone(), expand_plugin_root_placeholder(s, pkg_dir)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let headers = obj
            .get("headers")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| {
                        v.as_str()
                            .map(|s| (k.clone(), expand_plugin_root_placeholder(s, pkg_dir)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let enabled = obj.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string();
        let description = obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tags = obj
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.push(PluginMcpContent {
            local_id: id.clone(),
            name,
            description,
            transport,
            command,
            args,
            url,
            headers,
            env,
            enabled,
            tags,
        });
    }
    out.sort_by(|a, b| a.local_id.cmp(&b.local_id));
    Ok(out)
}

/// 从资产插件目录读取并解析 `hooks/hooks.json`（或清单显式指定的 `hooks_file`）。
/// 兼容 `plugin_hooks`（或顶层 `hooks` 数组）与 `agent_hooks: { "<agent_id>": [...] }`。
pub fn load_plugin_hooks_from_dir(
    pkg_dir: &Path,
    explicit_file: Option<&str>,
) -> Result<PluginHooksContent, MarketError> {
    let rel = explicit_file
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("hooks/hooks.json");
    let path = pkg_dir.join(rel);
    if !path.is_file() {
        return Ok(PluginHooksContent::default());
    }
    let raw = fs::read_to_string(&path)?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| MarketError::Validation(format!("解析 `{rel}` 失败: {e}")))?;

    let expand_hook = |mut h: AgentHookConfig| -> Result<AgentHookConfig, MarketError> {
        if h.id.trim().is_empty() {
            return Err(MarketError::Validation(format!(
                "插件 Hook 配置 `{rel}` 中存在空 id"
            )));
        }
        h.command = expand_plugin_root_placeholder(&h.command, pkg_dir);
        if h.kind == AgentHookKind::Command && h.command.trim().is_empty() {
            return Err(MarketError::Validation(format!(
                "插件命令型 Hook `{}` 缺少 command",
                h.id
            )));
        }
        Ok(h)
    };

    let mut plugin_hooks = Vec::new();
    if let Some(arr) = val.get("plugin_hooks").or_else(|| val.get("hooks")) {
        let parsed: Vec<AgentHookConfig> = serde_json::from_value(arr.clone())
            .map_err(|e| MarketError::Validation(format!("解析 `{rel}` 的 plugin_hooks 失败: {e}")))?;
        for h in parsed {
            plugin_hooks.push(expand_hook(h)?);
        }
    }

    let mut agent_hooks: BTreeMap<String, Vec<AgentHookConfig>> = BTreeMap::new();
    if let Some(map_val) = val.get("agent_hooks") {
        let parsed: BTreeMap<String, Vec<AgentHookConfig>> =
            serde_json::from_value(map_val.clone()).map_err(|e| {
                MarketError::Validation(format!("解析 `{rel}` 的 agent_hooks 失败: {e}"))
            })?;
        for (aid, hooks) in parsed {
            let mut expanded = Vec::with_capacity(hooks.len());
            for h in hooks {
                expanded.push(expand_hook(h)?);
            }
            agent_hooks.insert(aid, expanded);
        }
    }

    Ok(PluginHooksContent {
        plugin_hooks,
        agent_hooks,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureFile {
    pub schema: u32,
    pub publisher: String,
    pub checksums_blake3: String,
    pub signature_hex: String,
}

#[derive(Debug, Clone)]
pub struct TrustPolicy {
    pub allow_unsigned: bool,
    pub trusted_publishers: BTreeSet<String>,
}

impl TrustPolicy {
    /// 宽松策略：允许未签名本地归档，但若存在 `SIGNATURE.toml` 仍强制密码学验签。
    pub fn permissive() -> Self {
        Self {
            allow_unsigned: true,
            trusted_publishers: BTreeSet::new(),
        }
    }

    /// 严格策略：必须包含有效 Ed25519 签名，且发布者在受信公钥白名单内（非空时校验）。
    pub fn strict(trusted: impl IntoIterator<Item = String>) -> Self {
        Self {
            allow_unsigned: false,
            trusted_publishers: trusted.into_iter().collect(),
        }
    }
}

pub struct SigningKeyPair {
    inner: Ed25519KeyPair,
}

impl SigningKeyPair {
    pub fn generate() -> Result<(Self, Vec<u8>), MarketError> {
        let rng = SystemRandom::new();
        let doc = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| MarketError::Crypto("生成 Ed25519 PKCS#8 密钥对失败".into()))?;
        let pkcs8 = doc.as_ref().to_vec();
        let inner = Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|e| MarketError::Crypto(format!("加载 Ed25519 密钥对失败: {e}")))?;
        Ok((Self { inner }, pkcs8))
    }

    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self, MarketError> {
        let inner = Ed25519KeyPair::from_pkcs8(bytes)
            .map_err(|e| MarketError::Crypto(format!("解析 PKCS#8 私钥失败: {e}")))?;
        Ok(Self { inner })
    }

    pub fn public_key_bytes(&self) -> &[u8] {
        self.inner.public_key().as_ref()
    }

    pub fn publisher_id(&self) -> String {
        format!("ed25519:{}", hex::encode(self.public_key_bytes()))
    }

    pub fn sign_checksums_hash(&self, checksums_blake3: &str) -> String {
        let msg = signing_message(checksums_blake3);
        let sig = self.inner.sign(msg.as_bytes());
        hex::encode(sig.as_ref())
    }
}

fn signing_message(checksums_blake3: &str) -> String {
    format!("zeroflow-zfw-v1\n{checksums_blake3}")
}

/// 校验证书格式 `ed25519:<64-hex>` 与 `checksums_blake3` 签名匹配。
pub fn verify_ed25519_signature(
    publisher_id: &str,
    checksums_blake3: &str,
    sig_hex: &str,
) -> Result<(), MarketError> {
    let hex_pk = publisher_id.strip_prefix("ed25519:").ok_or_else(|| {
        MarketError::SignatureInvalid(format!(
            "publisher 标识 `{publisher_id}` 必须以 `ed25519:` 开头"
        ))
    })?;
    let pk_bytes = hex::decode(hex_pk).map_err(|e| {
        MarketError::SignatureInvalid(format!("解码 publisher hex 公钥失败: {e}"))
    })?;
    if pk_bytes.len() != 32 {
        return Err(MarketError::SignatureInvalid(format!(
            "Ed25519 公钥长度必须为 32 字节，实际 {} 字节",
            pk_bytes.len()
        )));
    }
    let sig_bytes = hex::decode(sig_hex.trim())
        .map_err(|e| MarketError::SignatureInvalid(format!("解码签名 hex 失败: {e}")))?;

    let msg = signing_message(checksums_blake3);
    UnparsedPublicKey::new(&ED25519, &pk_bytes)
        .verify(msg.as_bytes(), &sig_bytes)
        .map_err(|_| MarketError::SignatureInvalid("Ed25519 签名验证未通过".into()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MarketCatalogFile {
    pub schema: u32,
    #[serde(default)]
    pub packages: Vec<CatalogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub archive_rel_path: String,
    pub blake3: String,
    #[serde(default)]
    pub signed: bool,
    #[serde(default = "default_plugin_kind")]
    pub kind: String,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub workflow_ids: Vec<String>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default)]
    pub skill_ids: Vec<String>,
    #[serde(default)]
    pub mcp_ids: Vec<String>,
    #[serde(default)]
    pub hook_count: usize,
}

/// 将源资产插件或工作流目录打包为确定性 `.zfw` 归档（`tar + zstd` + `CHECKSUMS.blake3`，未签名）。
pub fn pack_workflow_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
) -> Result<WorkflowPackageManifest, MarketError> {
    pack_signed_workflow_dir(src_dir, out_zfw_path, None)
}

/// 语义别名：打包自包含资产插件目录为 `.zfw`。
pub fn pack_asset_plugin_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
) -> Result<AssetPluginManifest, MarketError> {
    pack_signed_workflow_dir(src_dir, out_zfw_path, None)
}

/// 完整解析并静态校验一个自包含资产插件包目录：
/// - `zfw.toml` 清单合法（支持单工作流、多工作流与纯智能体插件）；
/// - 至少包含 1 个工作流或 1 个智能体；
/// - 校验所有工作流 DSL/DAG、所有 `agents/*.md`、所有 `skills/*/SKILL.md`、`mcp/servers.json`、`hooks/hooks.json`；
/// - 交叉校验自包含性：工作流引用的非 Core Agent / Template / Skill / MCP 以及 Agent 引用的 Skill / MCP 均在包内存在（或显式跨插件命名空间引用）。
pub fn inspect_asset_plugin_dir(src_dir: &Path) -> Result<LoadedAssetPlugin, MarketError> {
    let manifest_raw = fs::read_to_string(src_dir.join("zfw.toml"))?;
    let manifest: AssetPluginManifest =
        toml::from_str(&manifest_raw).map_err(|e| MarketError::Toml(e.to_string()))?;
    if manifest.schema != 1 {
        return Err(MarketError::Validation(format!(
            "zfw.toml schema 必须为 1，实际为 {}",
            manifest.schema
        )));
    }
    if !is_valid_slug(&manifest.id) {
        return Err(MarketError::Validation(format!(
            "zfw.toml id `{}` 格式非法（须为小写字母开头的 slug）",
            manifest.id
        )));
    }
    if manifest.name.trim().is_empty() {
        return Err(MarketError::Validation("zfw.toml name 不能为空".into()));
    }
    if manifest.version.trim().is_empty() {
        return Err(MarketError::Validation("zfw.toml version 不能为空".into()));
    }

    // 1. 收集并校验包内全部工作流
    let mut workflows: Vec<PluginWorkflowContent> = Vec::new();
    let mut seen_wf_paths: BTreeSet<String> = BTreeSet::new();
    let mut seen_wf_ids: BTreeSet<String> = BTreeSet::new();

    let mut candidate_wfs: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let entry_trimmed = manifest.entry.trim();
    if !entry_trimmed.is_empty() {
        let entry_path = src_dir.join(entry_trimmed);
        if entry_path.is_file() {
            candidate_wfs.push((entry_trimmed.replace('\\', "/"), None, None));
        } else {
            return Err(MarketError::Validation(format!(
                "入口工作流 `{entry_trimmed}` 不存在"
            )));
        }
    } else if src_dir.join("workflow.zf.yaml").is_file() {
        candidate_wfs.push(("workflow.zf.yaml".to_string(), None, None));
    }

    for decl in &manifest.workflows {
        let norm_path = decl.path.trim().replace('\\', "/");
        if norm_path.is_empty() {
            return Err(MarketError::Validation(
                "zfw.toml [[workflows]] 条目 path 不能为空".into(),
            ));
        }
        if !src_dir.join(&norm_path).is_file() {
            return Err(MarketError::Validation(format!(
                "zfw.toml 声明的工作流 `{norm_path}` 不存在"
            )));
        }
        candidate_wfs.push((
            norm_path,
            Some(decl.id.trim().to_string()).filter(|s| !s.is_empty()),
            decl.layout.clone().filter(|s| !s.trim().is_empty()),
        ));
    }

    let workflows_rel = manifest.assets.workflows_dir.as_deref().unwrap_or("workflows");
    let workflows_dir = src_dir.join(workflows_rel);
    if workflows_dir.is_dir() {
        let mut wf_files: Vec<PathBuf> = fs::read_dir(&workflows_dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(".zf.yaml") || n.ends_with(".zf.yml"))
            })
            .collect();
        wf_files.sort();
        for p in wf_files {
            let rel = p
                .strip_prefix(src_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            candidate_wfs.push((rel, None, None));
        }
    }

    for (rel_path, decl_id, decl_layout) in candidate_wfs {
        let safe_rel = normalize_safe_rel(Path::new(&rel_path))?;
        if !seen_wf_paths.insert(safe_rel.clone()) {
            continue;
        }
        let wf_raw = fs::read_to_string(src_dir.join(&safe_rel)).map_err(|e| {
            MarketError::Validation(format!("读取工作流 `{safe_rel}` 失败: {e}"))
        })?;
        let spec = parse_workflow_yaml(&wf_raw)
            .map_err(|e| MarketError::Validation(format!("工作流 `{safe_rel}` DSL 校验失败: {e}")))?;
        let (_, bare_wf_id) = split_namespaced_id(&spec.id);
        let local_id = decl_id.unwrap_or_else(|| bare_wf_id.to_string());
        if !is_valid_slug(&local_id) {
            return Err(MarketError::Validation(format!(
                "工作流 `{safe_rel}` 本地 ID `{local_id}` 格式非法（须为小写 slug）"
            )));
        }
        if !seen_wf_ids.insert(local_id.clone()) {
            return Err(MarketError::Validation(format!(
                "插件 `{}` 内存在重复工作流 ID `{local_id}`",
                manifest.id
            )));
        }
        let layout_rel_path = resolve_layout_rel_for_workflow(src_dir, &safe_rel, decl_layout.as_deref());
        workflows.push(PluginWorkflowContent {
            local_id,
            rel_path: safe_rel,
            layout_rel_path,
            raw_yaml: wf_raw,
            spec,
        });
    }

    // 2. 收集并校验包内全部 Agent
    let agents_rel = manifest.assets.agents_dir.as_deref().unwrap_or("agents");
    let agents_dir = src_dir.join(agents_rel);
    let mut agents: Vec<PluginAgentContent> = Vec::new();
    let mut seen_agent_ids: BTreeSet<String> = BTreeSet::new();
    if agents_dir.is_dir() {
        let mut md_paths: Vec<PathBuf> = fs::read_dir(&agents_dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        md_paths.sort();
        for p in md_paths {
            let rel_path = p
                .strip_prefix(src_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let raw_md = fs::read_to_string(&p)?;
            let definition = parse_agent_markdown(&raw_md).map_err(|e| {
                MarketError::Validation(format!("配套 `{rel_path}` 校验失败: {e}"))
            })?;
            let (_, bare_id) = split_namespaced_id(&definition.manifest.id);
            let local_id = bare_id.to_string();
            if !is_valid_slug(&local_id) {
                return Err(MarketError::Validation(format!(
                    "配套 Agent `{rel_path}` ID `{local_id}` 格式非法（须为小写 slug）"
                )));
            }
            if !seen_agent_ids.insert(local_id.clone()) {
                return Err(MarketError::Validation(format!(
                    "插件 `{}` 内存在重复 Agent ID `{local_id}`",
                    manifest.id
                )));
            }
            agents.push(PluginAgentContent {
                local_id,
                rel_path,
                raw_md,
                definition,
            });
        }
    }

    // 至少包含一个工作流或一个智能体
    if workflows.is_empty() && agents.is_empty() {
        return Err(MarketError::Validation(
            "资产插件至少需要包含 1 个工作流或 1 个智能体".into(),
        ));
    }

    // 3. 收集并校验包内全部 Skills
    let skills_rel = manifest.assets.skills_dir.as_deref().unwrap_or("skills");
    let skills_dir = src_dir.join(skills_rel);
    let mut skills: Vec<PluginSkillContent> = Vec::new();
    let mut seen_skill_ids: BTreeSet<String> = BTreeSet::new();
    if skills_dir.is_dir() {
        let mut dir_paths: Vec<PathBuf> = fs::read_dir(&skills_dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        dir_paths.sort();
        for dir in dir_paths {
            let local_id = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if local_id.starts_with('.') {
                continue;
            }
            let skill_md_path = dir.join("SKILL.md");
            if !skill_md_path.is_file() {
                return Err(MarketError::Validation(format!(
                    "配套 Skill 目录 `{local_id}` 缺少 SKILL.md"
                )));
            }
            let content_md = fs::read_to_string(&skill_md_path)?;
            let rel_dir = dir
                .strip_prefix(src_dir)
                .unwrap_or(&dir)
                .to_string_lossy()
                .replace('\\', "/");
            seen_skill_ids.insert(local_id.clone());
            skills.push(PluginSkillContent {
                local_id,
                rel_dir,
                skill_md_path,
                content_md,
            });
        }
    }

    // 4. 校验并解析包内 MCP 与 Hooks
    let mcps = load_plugin_mcps_from_dir(
        src_dir,
        &manifest.id,
        manifest.assets.mcp_file.as_deref(),
    )?;
    let seen_mcp_ids: BTreeSet<String> = mcps.iter().map(|m| m.local_id.clone()).collect();
    let hooks = load_plugin_hooks_from_dir(src_dir, manifest.assets.hooks_file.as_deref())?;

    // 5. 收集包内 Templates 相对路径
    let templates_rel = manifest.assets.templates_dir.as_deref().unwrap_or("templates");
    let templates_dir = src_dir.join(templates_rel);
    let mut templates = Vec::new();
    if templates_dir.is_dir() {
        let mut tpl_map = BTreeMap::new();
        collect_files_sorted(src_dir, &templates_dir, &mut tpl_map)?;
        templates = tpl_map.into_keys().collect();
    }

    // 6. 自包含交叉引用校验
    let check_skill_ref = |skill_ref: &str, owner: &str| -> Result<(), MarketError> {
        let clean = skill_ref.trim();
        if clean.is_empty() || is_core_skill_id(clean) {
            return Ok(());
        }
        let (ns, local) = split_namespaced_id(clean);
        match ns {
            Some(ns_id) if ns_id != manifest.id => Ok(()),
            _ => {
                if !seen_skill_ids.contains(local) {
                    return Err(MarketError::Validation(format!(
                        "{owner} 引用的 Skill `{clean}` 在插件包 `{}` 中不存在",
                        manifest.id
                    )));
                }
                Ok(())
            }
        }
    };

    let check_mcp_ref = |mcp_ref: &str, owner: &str| -> Result<(), MarketError> {
        let clean = mcp_ref.trim();
        if clean.is_empty() || is_core_mcp_id(clean) {
            return Ok(());
        }
        let (ns, local) = split_namespaced_id(clean);
        match ns {
            Some(ns_id) if ns_id != manifest.id => Ok(()),
            _ => {
                if !seen_mcp_ids.contains(local) {
                    return Err(MarketError::Validation(format!(
                        "{owner} 引用的 MCP `{clean}` 在插件包 `{}` 的 mcp/servers.json 中不存在",
                        manifest.id
                    )));
                }
                Ok(())
            }
        }
    };

    for ag in &agents {
        let owner = format!("Agent `{}`", ag.local_id);
        for sk in &ag.definition.manifest.skills {
            check_skill_ref(sk, &owner)?;
        }
        for m in &ag.definition.manifest.mcp {
            check_mcp_ref(m, &owner)?;
        }
    }

    for wf in &workflows {
        let owner = format!("工作流 `{}`", wf.local_id);
        let mut ref_agents = vec![wf.spec.orchestrator.agent.clone()];
        let mut ref_templates = Vec::new();
        let mut ref_skills = wf.spec.shared.skills.clone();
        let mut ref_mcps = wf.spec.shared.mcp.clone();
        collect_wf_asset_refs(
            &wf.spec.nodes,
            &mut ref_agents,
            &mut ref_templates,
            &mut ref_skills,
            &mut ref_mcps,
        );

        for a in ref_agents {
            if is_core_agent_ref(&a) || src_dir.join(&a).is_file() {
                continue;
            }
            let (ns, local) = split_namespaced_id(&a);
            if let Some(ns_id) = ns {
                if ns_id != manifest.id {
                    continue;
                }
                if seen_agent_ids.contains(local) {
                    continue;
                }
            }
            let by_id = agents_dir.join(format!("{}.md", normalize_agent_id(&a)));
            if !by_id.is_file() && !seen_agent_ids.contains(&normalize_agent_id(&a)) {
                return Err(MarketError::Validation(format!(
                    "{owner} 引用的 Agent `{a}` 在插件包 `{}` 中不存在",
                    manifest.id
                )));
            }
        }
        for tpl in ref_templates {
            if !src_dir.join(&tpl).is_file() {
                return Err(MarketError::Validation(format!(
                    "{owner} 引用的模板 `{tpl}` 在插件包 `{}` 中不存在",
                    manifest.id
                )));
            }
        }
        for sk in ref_skills {
            check_skill_ref(&sk, &owner)?;
        }
        for m in ref_mcps {
            check_mcp_ref(&m, &owner)?;
        }
    }

    for aid in hooks.agent_hooks.keys() {
        let (_, bare) = split_namespaced_id(aid);
        if !is_valid_slug(bare) {
            return Err(MarketError::Validation(format!(
                "hooks.json 中 agent_hooks 键名 `{aid}` 格式非法"
            )));
        }
    }

    Ok(LoadedAssetPlugin {
        manifest,
        workflows,
        agents,
        skills,
        mcps,
        hooks,
        templates,
    })
}

/// 静态校验一个工作流插件包目录的完整性（兼容旧 API；要求至少包含 1 个工作流）。
pub fn validate_workflow_package_dir(
    src_dir: &Path,
) -> Result<(WorkflowPackageManifest, WorkflowSpec), MarketError> {
    let loaded = inspect_asset_plugin_dir(src_dir)?;
    let first_wf = loaded.workflows.into_iter().next().ok_or_else(|| {
        MarketError::Validation(format!(
            "插件包 `{}` 为纯智能体资产包，不包含工作流定义",
            loaded.manifest.id
        ))
    })?;
    Ok((loaded.manifest, first_wf.spec))
}

fn resolve_layout_rel_for_workflow(
    src_dir: &Path,
    wf_rel: &str,
    explicit_layout: Option<&str>,
) -> Option<String> {
    if let Some(exp) = explicit_layout.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = exp.replace('\\', "/");
        if src_dir.join(&norm).is_file() {
            return Some(norm);
        }
    }
    let wf_path = Path::new(wf_rel);
    let parent = wf_path.parent().unwrap_or_else(|| Path::new(""));
    let stem = wf_path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".zf.yaml").or_else(|| n.strip_suffix(".zf.yml")));
    let mut candidates = Vec::new();
    if let Some(st) = stem {
        candidates.push(parent.join(format!("{st}.zf.layout.json")));
    }
    if wf_rel == "workflow.zf.yaml" || wf_rel == "workflow.zf.yml" {
        candidates.push(PathBuf::from(".zf.layout.json"));
        candidates.push(PathBuf::from("layout.zf.layout.json"));
        candidates.push(PathBuf::from("workflow.zf.layout.json"));
    }
    for cand in candidates {
        if src_dir.join(&cand).is_file() {
            return Some(cand.to_string_lossy().replace('\\', "/"));
        }
    }
    None
}

fn collect_wf_asset_refs(
    nodes: &[NodeSpec],
    agents: &mut Vec<String>,
    templates: &mut Vec<String>,
    skills: &mut Vec<String>,
    mcps: &mut Vec<String>,
) {
    for n in nodes {
        if let Some(a) = &n.agent {
            agents.push(a.clone());
        }
        skills.extend(n.skills.iter().cloned());
        mcps.extend(n.mcp.iter().cloned());
        for art in &n.artifacts {
            if let Some(t) = &art.template {
                templates.push(t.clone());
            }
        }
        if let Some(sub) = &n.workflow {
            if let Some(o) = &sub.orchestrator {
                agents.push(o.agent.clone());
            }
            collect_wf_asset_refs(&sub.nodes, agents, templates, skills, mcps);
        }
    }
}

/// 将源资产插件目录打包为确定性 `.zfw` 归档；若传入 `signer`，校验 publisher 一致并写入 `SIGNATURE.toml`。
pub fn pack_signed_workflow_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
    signer: Option<&SigningKeyPair>,
) -> Result<WorkflowPackageManifest, MarketError> {
    let loaded = inspect_asset_plugin_dir(src_dir)?;
    let manifest = loaded.manifest;
    if let Some(kp) = signer {
        let expected_pub = kp.publisher_id();
        if manifest.publisher != expected_pub {
            return Err(MarketError::Validation(format!(
                "zfw.toml publisher `{}` 与签名私钥公钥 `{}` 不一致",
                manifest.publisher, expected_pub
            )));
        }
    }

    // 收集排序后的相对路径与 BLAKE3 校验和
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    collect_files_sorted(src_dir, src_dir, &mut files)?;
    files.remove("CHECKSUMS.blake3");
    files.remove("SIGNATURE.toml");

    let mut checksums_txt = String::new();
    for (rel, bytes) in &files {
        let hash = blake3::hash(bytes).to_hex().to_string();
        checksums_txt.push_str(&format!("{hash}  {rel}\n"));
    }

    if let Some(parent) = out_zfw_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let out_file = File::create(out_zfw_path)?;
    let encoder = zstd::stream::Encoder::new(out_file, 3)?;
    let mut tar_builder = Builder::new(encoder);

    for (rel, bytes) in &files {
        append_bytes_deterministic(&mut tar_builder, rel, bytes)?;
    }
    append_bytes_deterministic(
        &mut tar_builder,
        "CHECKSUMS.blake3",
        checksums_txt.as_bytes(),
    )?;

    if let Some(kp) = signer {
        let checksums_blake3 = blake3::hash(checksums_txt.as_bytes()).to_hex().to_string();
        let sig_file = SignatureFile {
            schema: 1,
            publisher: kp.publisher_id(),
            checksums_blake3: checksums_blake3.clone(),
            signature_hex: kp.sign_checksums_hash(&checksums_blake3),
        };
        let sig_toml =
            toml::to_string_pretty(&sig_file).map_err(|e| MarketError::Toml(e.to_string()))?;
        append_bytes_deterministic(&mut tar_builder, "SIGNATURE.toml", sig_toml.as_bytes())?;
    }

    let encoder = tar_builder.into_inner()?;
    encoder.finish()?;
    Ok(manifest)
}

/// 防御性解包 `.zfw` 并严格验证 `CHECKSUMS.blake3` 与可选签名（宽松模式）。
pub fn verify_and_extract_zfw(
    zfw_path: &Path,
    dest_dir: &Path,
) -> Result<WorkflowPackageManifest, MarketError> {
    let (manifest, _) =
        verify_and_extract_zfw_with_trust(zfw_path, dest_dir, &TrustPolicy::permissive())?;
    Ok(manifest)
}

/// 防御性解包 `.zfw` 并按 `TrustPolicy` 验证 `CHECKSUMS.blake3` + `SIGNATURE.toml`。
pub fn verify_and_extract_zfw_with_trust(
    zfw_path: &Path,
    dest_dir: &Path,
    policy: &TrustPolicy,
) -> Result<(WorkflowPackageManifest, bool), MarketError> {
    let file = File::open(zfw_path)?;
    let decoder = zstd::stream::Decoder::new(file)?;
    let mut archive = Archive::new(decoder);

    let mut extracted: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path()?.into_owned();
        let entry_type = entry.header().entry_type();
        // 拒绝任何符号链接 / 硬链接，避免跨目录写穿
        if entry_type == EntryType::Symlink || entry_type == EntryType::Link {
            return Err(MarketError::UnsafePath(raw_path.display().to_string()));
        }
        let rel = normalize_safe_rel(&raw_path)?;
        if !entry_type.is_file() {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        extracted.insert(rel, buf);
    }

    let sig_bytes_opt = extracted.remove("SIGNATURE.toml");
    let checksums_bytes = extracted
        .remove("CHECKSUMS.blake3")
        .ok_or_else(|| MarketError::Validation("归档缺少 CHECKSUMS.blake3".into()))?;
    let checksums_str = String::from_utf8(checksums_bytes.clone())
        .map_err(|_| MarketError::Validation("CHECKSUMS.blake3 非 UTF-8".into()))?;

    let mut expected_map: BTreeMap<String, String> = BTreeMap::new();
    for line in checksums_str.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (hash, rel) = trimmed
            .split_once("  ")
            .ok_or_else(|| MarketError::Validation("CHECKSUMS.blake3 行格式非法".into()))?;
        expected_map.insert(rel.to_string(), hash.to_string());
    }

    if expected_map.len() != extracted.len() {
        return Err(MarketError::Validation(
            "归档文件数量与 CHECKSUMS.blake3 不一致".into(),
        ));
    }

    for (rel, bytes) in &extracted {
        let expected = expected_map
            .get(rel)
            .ok_or_else(|| MarketError::Validation(format!("未登记文件 `{rel}`")))?;
        let actual = blake3::hash(bytes).to_hex().to_string();
        if &actual != expected {
            return Err(MarketError::ChecksumMismatch {
                path: rel.clone(),
                expected: expected.clone(),
                actual,
            });
        }
    }

    let manifest_bytes = extracted
        .get("zfw.toml")
        .ok_or_else(|| MarketError::Validation("归档缺少 zfw.toml".into()))?;
    let manifest_raw = String::from_utf8(manifest_bytes.clone())
        .map_err(|_| MarketError::Validation("zfw.toml 非 UTF-8".into()))?;
    let mut manifest: WorkflowPackageManifest =
        toml::from_str(&manifest_raw).map_err(|e| MarketError::Toml(e.to_string()))?;

    let is_signed = if let Some(sig_bytes) = sig_bytes_opt {
        let sig_str = String::from_utf8(sig_bytes)
            .map_err(|_| MarketError::Validation("SIGNATURE.toml 非 UTF-8".into()))?;
        let sig_file: SignatureFile =
            toml::from_str(&sig_str).map_err(|e| MarketError::Toml(e.to_string()))?;
        if sig_file.schema != 1 {
            return Err(MarketError::SignatureInvalid(format!(
                "SIGNATURE.toml schema 必须为 1，实际 {}",
                sig_file.schema
            )));
        }
        if sig_file.publisher != manifest.publisher {
            return Err(MarketError::SignatureInvalid(format!(
                "SIGNATURE.toml publisher `{}` 与 zfw.toml `{}` 不一致",
                sig_file.publisher, manifest.publisher
            )));
        }
        let actual_checksums_hash = blake3::hash(&checksums_bytes).to_hex().to_string();
        if sig_file.checksums_blake3 != actual_checksums_hash {
            return Err(MarketError::SignatureInvalid(
                "SIGNATURE.toml 中 checksums_blake3 与归档内容不匹配".into(),
            ));
        }
        verify_ed25519_signature(
            &sig_file.publisher,
            &sig_file.checksums_blake3,
            &sig_file.signature_hex,
        )?;
        if !policy.trusted_publishers.is_empty()
            && !policy.trusted_publishers.contains(&sig_file.publisher)
        {
            return Err(MarketError::UntrustedPublisher(sig_file.publisher));
        }
        true
    } else {
        if !policy.allow_unsigned {
            return Err(MarketError::UnsignedArchive);
        }
        if !policy.trusted_publishers.is_empty()
            && !policy.trusted_publishers.contains(&manifest.publisher)
        {
            return Err(MarketError::UntrustedPublisher(manifest.publisher.clone()));
        }
        false
    };

    fs::create_dir_all(dest_dir)?;
    for (rel, bytes) in &extracted {
        let target = dest_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = File::create(&target)?;
        f.write_all(bytes)?;
        #[cfg(unix)]
        if is_executable_package_file(rel, bytes) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
        }
    }

    // 兼容旧版省略 entry 字段的单工作流包：存在默认入口文件时自动回填
    if manifest.entry.trim().is_empty() && dest_dir.join("workflow.zf.yaml").is_file() {
        manifest.entry = "workflow.zf.yaml".to_string();
    }

    Ok((manifest, is_signed))
}

pub struct LocalMarketCatalog {
    root: PathBuf,
}

impl LocalMarketCatalog {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, MarketError> {
        let root = root.into();
        fs::create_dir_all(root.join("packages"))?;
        let cat_path = root.join("catalog.toml");
        if !cat_path.exists() {
            let init = MarketCatalogFile {
                schema: 1,
                packages: Vec::new(),
            };
            let s = toml::to_string_pretty(&init).map_err(|e| MarketError::Toml(e.to_string()))?;
            fs::write(&cat_path, s)?;
        }
        Ok(Self { root })
    }

    pub fn load_catalog(&self) -> Result<MarketCatalogFile, MarketError> {
        let raw = fs::read_to_string(self.root.join("catalog.toml"))?;
        toml::from_str(&raw).map_err(|e| MarketError::Toml(e.to_string()))
    }

    pub fn publish_archive(&self, zfw_path: &Path) -> Result<CatalogEntry, MarketError> {
        self.publish_archive_with_policy(zfw_path, &TrustPolicy::permissive())
    }

    pub fn publish_archive_with_policy(
        &self,
        zfw_path: &Path,
        policy: &TrustPolicy,
    ) -> Result<CatalogEntry, MarketError> {
        let tmp = tempfile_dir("zfw-pub");
        let res = verify_and_extract_zfw_with_trust(zfw_path, &tmp, policy);
        let (manifest, signed) = match res {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        let inspected = inspect_asset_plugin_dir(&tmp).ok();
        let _ = fs::remove_dir_all(&tmp);

        let bytes = fs::read(zfw_path)?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        let file_name = format!("{}-{}.zfw", manifest.id, manifest.version);
        let rel = format!("packages/{file_name}");
        fs::write(self.root.join(&rel), &bytes)?;

        let (workflow_ids, agent_ids, skill_ids, mcp_ids, hook_count) = match inspected {
            Some(loaded) => (
                loaded
                    .workflows
                    .iter()
                    .map(|w| qualify_id(&manifest.id, &w.local_id))
                    .collect(),
                loaded
                    .agents
                    .iter()
                    .map(|a| qualify_id(&manifest.id, &a.local_id))
                    .collect(),
                loaded
                    .skills
                    .iter()
                    .map(|s| qualify_id(&manifest.id, &s.local_id))
                    .collect(),
                loaded
                    .mcps
                    .iter()
                    .map(|m| qualify_id(&manifest.id, &m.local_id))
                    .collect(),
                loaded.hooks.total_count(),
            ),
            None => (Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0),
        };

        let entry = CatalogEntry {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            publisher: manifest.publisher.clone(),
            description: manifest.description.clone(),
            tags: manifest.tags.clone(),
            archive_rel_path: rel,
            blake3: digest,
            signed,
            kind: manifest.kind.clone(),
            source_kind: if manifest.tags.iter().any(|t| t == "official" || t == "builtin") {
                "official".into()
            } else {
                "custom".into()
            },
            workflow_ids,
            agent_ids,
            skill_ids,
            mcp_ids,
            hook_count,
        };

        let mut cat = self.load_catalog()?;
        cat.packages
            .retain(|p| !(p.id == entry.id && p.version == entry.version));
        cat.packages.push(entry.clone());
        cat.packages
            .sort_by(|a, b| a.id.cmp(&b.id).then(a.version.cmp(&b.version)));
        let s = toml::to_string_pretty(&cat).map_err(|e| MarketError::Toml(e.to_string()))?;
        fs::write(self.root.join("catalog.toml"), s)?;
        Ok(entry)
    }

    pub fn search(&self, query: &str) -> Result<Vec<CatalogEntry>, MarketError> {
        let cat = self.load_catalog()?;
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Ok(cat.packages);
        }
        Ok(cat
            .packages
            .into_iter()
            .filter(|p| {
                p.id.to_ascii_lowercase().contains(&q)
                    || p.name.to_ascii_lowercase().contains(&q)
                    || p.description.to_ascii_lowercase().contains(&q)
                    || p.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .collect())
    }

    pub fn install(
        &self,
        id: &str,
        version: &str,
        dest_dir: &Path,
    ) -> Result<WorkflowPackageManifest, MarketError> {
        self.install_with_policy(id, version, dest_dir, &TrustPolicy::permissive())
    }

    pub fn install_with_policy(
        &self,
        id: &str,
        version: &str,
        dest_dir: &Path,
        policy: &TrustPolicy,
    ) -> Result<WorkflowPackageManifest, MarketError> {
        let cat = self.load_catalog()?;
        let found = cat
            .packages
            .into_iter()
            .find(|p| p.id == id && (version.is_empty() || version == "latest" || p.version == version))
            .ok_or_else(|| MarketError::NotFound(format!("{id}@{version}")))?;
        let zfw_path = self.root.join(&found.archive_rel_path);
        let bytes = fs::read(&zfw_path)?;
        let actual = blake3::hash(&bytes).to_hex().to_string();
        if actual != found.blake3 {
            return Err(MarketError::ChecksumMismatch {
                path: found.archive_rel_path,
                expected: found.blake3,
                actual,
            });
        }
        let (manifest, _) = verify_and_extract_zfw_with_trust(&zfw_path, dest_dir, policy)?;
        Ok(manifest)
    }

    /// 将工作流插件包持久化安装至 `<workflows_root>/<id>/<version>/`，保留全部配套 agents/skills/templates 资产。
    pub fn install_persistent(
        &self,
        id: &str,
        version: &str,
        workflows_root: &Path,
    ) -> Result<(WorkflowPackageManifest, PathBuf), MarketError> {
        let cat = self.load_catalog()?;
        let found = cat
            .packages
            .into_iter()
            .filter(|p| p.id == id && (version.is_empty() || version == "latest" || p.version == version))
            .max_by(|a, b| a.version.cmp(&b.version))
            .ok_or_else(|| MarketError::NotFound(format!("{id}@{version}")))?;
        let dest_dir = workflows_root.join(&found.id).join(&found.version);
        if dest_dir.exists() {
            let _ = fs::remove_dir_all(&dest_dir);
        }
        let manifest = self.install(&found.id, &found.version, &dest_dir)?;
        Ok((manifest, dest_dir))
    }

    /// 查找已持久化安装的工作流插件目录（若未安装则自动从本地市场安装落地）。
    pub fn ensure_installed_persistent(
        &self,
        id: &str,
        version: Option<&str>,
        workflows_root: &Path,
    ) -> Result<(WorkflowPackageManifest, PathBuf), MarketError> {
        let ver_req = version.unwrap_or("latest");
        if ver_req != "latest" && !ver_req.is_empty() {
            let existing = workflows_root.join(id).join(ver_req);
            let zfw_toml = existing.join("zfw.toml");
            if zfw_toml.is_file() {
                if let Ok(raw) = fs::read_to_string(&zfw_toml) {
                    if let Ok(man) = toml::from_str::<WorkflowPackageManifest>(&raw) {
                        return Ok((man, existing));
                    }
                }
            }
        }
        self.install_persistent(id, ver_req, workflows_root)
    }

    /// 读取已发布包中的画布布局文件（若归档中包含 `.zf.layout.json` 或 `layout.zf.layout.json`）。
    pub fn read_layout_json(
        &self,
        id: &str,
        version: &str,
    ) -> Result<Option<String>, MarketError> {
        let tmp = tempfile_dir("zfw-layout");
        let res = self.install(id, version, &tmp);
        if let Err(e) = res {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
        let mut found_layout = None;
        for candidate in [".zf.layout.json", "layout.zf.layout.json", "workflow.zf.layout.json"] {
            let p = tmp.join(candidate);
            if p.is_file() {
                found_layout = Some(fs::read_to_string(p)?);
                break;
            }
        }
        let _ = fs::remove_dir_all(&tmp);
        Ok(found_layout)
    }

    /// 清理指定插件 ID 下除 `keep_version` 之外的旧版本市场条目与归档文件。
    pub fn prune_other_versions(
        &self,
        id: &str,
        keep_version: &str,
    ) -> Result<usize, MarketError> {
        let mut cat = self.load_catalog()?;
        let mut removed = 0usize;
        let mut stale_archives = Vec::new();
        cat.packages.retain(|p| {
            if p.id == id && p.version != keep_version {
                removed += 1;
                stale_archives.push(p.archive_rel_path.clone());
                false
            } else {
                true
            }
        });
        if removed > 0 {
            for rel in stale_archives {
                let archive_path = self.root.join(rel);
                if archive_path.is_file() {
                    let _ = fs::remove_file(archive_path);
                }
            }
            let s = toml::to_string_pretty(&cat).map_err(|e| MarketError::Toml(e.to_string()))?;
            fs::write(self.root.join("catalog.toml"), s)?;
        }
        Ok(removed)
    }

    pub fn delete_package(&self, id: &str, version: &str) -> Result<(), MarketError> {
        let mut cat = self.load_catalog()?;
        let pos = cat
            .packages
            .iter()
            .position(|p| p.id == id && (version.is_empty() || version == "latest" || p.version == version))
            .ok_or_else(|| MarketError::NotFound(format!("{id}@{version}")))?;
        let removed = cat.packages.remove(pos);
        let zfw_path = self.root.join(&removed.archive_rel_path);
        if zfw_path.is_file() {
            let _ = fs::remove_file(&zfw_path);
        }
        let s = toml::to_string_pretty(&cat).map_err(|e| MarketError::Toml(e.to_string()))?;
        fs::write(self.root.join("catalog.toml"), s)?;
        Ok(())
    }
}

fn collect_files_sorted(
    root: &Path,
    cur: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), MarketError> {
    let mut entries: Vec<_> = fs::read_dir(cur)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            collect_files_sorted(root, &p, out)?;
        } else if p.is_file() {
            let rel = p
                .strip_prefix(root)
                .map_err(|_| MarketError::Validation("路径剥离失败".into()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, fs::read(&p)?);
        }
    }
    Ok(())
}

fn is_executable_package_file(rel_path: &str, bytes: &[u8]) -> bool {
    let norm = rel_path.replace('\\', "/");
    norm.contains("/scripts/")
        || norm.starts_with("scripts/")
        || norm.ends_with(".sh")
        || bytes.starts_with(b"#!")
}

fn append_bytes_deterministic<W: Write>(
    builder: &mut Builder<W>,
    rel_path: &str,
    bytes: &[u8],
) -> Result<(), MarketError> {
    let mut header = Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(if is_executable_package_file(rel_path, bytes) {
        0o755
    } else {
        0o644
    });
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header.set_cksum();
    builder.append_data(&mut header, rel_path, bytes)?;
    Ok(())
}

fn normalize_safe_rel(p: &Path) -> Result<String, MarketError> {
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return Err(MarketError::UnsafePath(p.display().to_string())),
        }
    }
    if parts.is_empty() {
        return Err(MarketError::UnsafePath(p.display().to_string()));
    }
    Ok(parts.join("/"))
}

fn tempfile_dir(prefix: &str) -> PathBuf {
    // 叠加进程内原子自增序号，避免多线程在同一微秒内复用同一临时目录产生竞态
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}-{seq}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = fs::create_dir_all(&p);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_sample_pkg(pkg_src: &Path, publisher: &str) {
        fs::create_dir_all(pkg_src.join("templates")).unwrap();
        fs::write(
            pkg_src.join("zfw.toml"),
            format!(
                r#"
schema = 1
id = "demo-flow"
name = "示例市场工作流"
version = "1.0.0"
publisher = "{publisher}"
description = "测试打包发布与安装"
tags = ["rust", "delivery"]
"#
            ),
        )
        .unwrap();
        fs::write(
            pkg_src.join("workflow.zf.yaml"),
            r#"
schema: zeroflow/v1
id: demo-flow
name: 示例市场工作流
version: 1.0.0
orchestrator:
  agent: zf.builtin/orchestrator
nodes:
  - id: step1
    order: 1
    name: 第一步
"#,
        )
        .unwrap();
        fs::write(
            pkg_src.join(".zf.layout.json"),
            r#"{"schema":"zeroflow-layout/v1","nodes":{"step1":{"x":120,"y":80,"collapsed":false}}}"#,
        )
        .unwrap();
    }

    #[test]
    fn pack_verify_tamper_reject_and_catalog_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_src = tmp.path().join("src_pkg");
        write_sample_pkg(&pkg_src, "ed25519:7q3kx2ab");

        let zfw_out = tmp.path().join("demo-flow-1.0.0.zfw");
        let man = pack_workflow_dir(&pkg_src, &zfw_out).unwrap();
        assert_eq!(man.id, "demo-flow");

        let market = LocalMarketCatalog::open(tmp.path().join("market")).unwrap();
        let published = market.publish_archive(&zfw_out).unwrap();
        assert_eq!(published.id, "demo-flow");
        assert!(!published.signed);

        // 严格策略拒绝未签名包
        assert!(matches!(
            verify_and_extract_zfw_with_trust(
                &zfw_out,
                &tmp.path().join("strict_fail"),
                &TrustPolicy::strict([])
            ),
            Err(MarketError::UnsignedArchive)
        ));

        let hits = market.search("delivery").unwrap();
        assert_eq!(hits.len(), 1);

        let install_dest = tmp.path().join("installed");
        let installed = market.install("demo-flow", "1.0.0", &install_dest).unwrap();
        assert_eq!(installed.version, "1.0.0");
        assert!(install_dest.join("workflow.zf.yaml").exists());
        assert!(market
            .read_layout_json("demo-flow", "1.0.0")
            .unwrap()
            .unwrap()
            .contains("step1"));

        // 篡改市场归档字节后必须被拒绝
        let archive_file = tmp.path().join("market").join(&published.archive_rel_path);
        let mut raw = fs::read(&archive_file).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        fs::write(&archive_file, raw).unwrap();
        assert!(market.install("demo-flow", "1.0.0", &tmp.path().join("bad")).is_err());
    }

    #[test]
    fn ed25519_signed_pack_and_forged_signature_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let (kp, pkcs8) = SigningKeyPair::generate().unwrap();
        let reloaded = SigningKeyPair::from_pkcs8(&pkcs8).unwrap();
        assert_eq!(kp.publisher_id(), reloaded.publisher_id());

        let pkg_src = tmp.path().join("signed_pkg");
        write_sample_pkg(&pkg_src, &kp.publisher_id());

        let signed_zfw = tmp.path().join("signed.zfw");
        pack_signed_workflow_dir(&pkg_src, &signed_zfw, Some(&kp)).unwrap();

        // 信任该公钥时校验通过
        let (man, is_signed) = verify_and_extract_zfw_with_trust(
            &signed_zfw,
            &tmp.path().join("ok_out"),
            &TrustPolicy::strict([kp.publisher_id()]),
        )
        .unwrap();
        assert_eq!(man.id, "demo-flow");
        assert!(is_signed);

        // 非信任名单公钥拒绝
        let (other_kp, _) = SigningKeyPair::generate().unwrap();
        assert!(matches!(
            verify_and_extract_zfw_with_trust(
                &signed_zfw,
                &tmp.path().join("untrusted_out"),
                &TrustPolicy::strict([other_kp.publisher_id()])
            ),
            Err(MarketError::UntrustedPublisher(_))
        ));

        // 伪造签名错误
        let bad_sig = format!("{:0128x}", 0);
        assert!(matches!(
            verify_ed25519_signature(&kp.publisher_id(), "abc", &bad_sig),
            Err(MarketError::SignatureInvalid(_))
        ));

        // 验证构造路径穿越归档会被拒绝
        let bad_tar = tmp.path().join("traversal.zfw");
        let f = File::create(&bad_tar).unwrap();
        let enc = zstd::stream::Encoder::new(f, 1).unwrap();
        let mut tb = Builder::new(enc);
        let mut h = Header::new_gnu();
        let payload = b"evil";
        h.set_size(payload.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(EntryType::Symlink);
        h.set_cksum();
        tb.append_link(&mut h, "link", "../etc/passwd").unwrap();
        tb.into_inner().unwrap().finish().unwrap();

        assert!(matches!(
            verify_and_extract_zfw(&bad_tar, &tmp.path().join("trav_out")),
            Err(MarketError::UnsafePath(_))
        ));
    }

    #[test]
    fn official_plugins_validate_pack_and_install_persistently() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("ZeroFlow root")
            .to_path_buf();
        let tmp = tempfile::tempdir().unwrap();
        let market = LocalMarketCatalog::open(tmp.path().join("market")).unwrap();
        let workflows_dir = tmp.path().join("workflows");

        // 动态扫描 official-plugins/ 下全部含 zfw.toml 的目录并按目录名排序验证
        let plugins_root = root.join("official-plugins");
        let mut plugin_dirs: Vec<PathBuf> = fs::read_dir(&plugins_root)
            .unwrap()
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.is_dir() && p.join("zfw.toml").is_file())
            .collect();
        plugin_dirs.sort();
        assert!(
            !plugin_dirs.is_empty(),
            "official-plugins 目录下至少应包含一个官方插件"
        );

        for pkg_src in plugin_dirs {
            let dir_name = pkg_src
                .file_name()
                .and_then(|n| n.to_str())
                .expect("官方插件目录名应为合法 UTF-8");
            let loaded = inspect_asset_plugin_dir(&pkg_src).unwrap();
            let man = &loaded.manifest;
            assert_eq!(man.id, dir_name);
            if !loaded.workflows.is_empty() {
                let (wf_man, wf) = validate_workflow_package_dir(&pkg_src).unwrap();
                assert_eq!(wf_man.id, man.id);
                assert!(!wf.id.is_empty());
            }

            let out_zfw = tmp.path().join(format!("{}.zfw", man.id));
            pack_workflow_dir(&pkg_src, &out_zfw).unwrap();
            market.publish_archive(&out_zfw).unwrap();

            let (inst_man, inst_dir) = market
                .ensure_installed_persistent(&man.id, Some(&man.version), &workflows_dir)
                .unwrap();
            assert_eq!(inst_man.id, man.id);
            assert!(inst_dir.join("zfw.toml").is_file());
            for wf in &loaded.workflows {
                assert!(inst_dir.join(&wf.rel_path).is_file());
            }
            if pkg_src.join("agents").is_dir() {
                assert!(inst_dir.join("agents").is_dir());
            }
            if pkg_src.join("skills").is_dir() {
                assert!(inst_dir.join("skills").is_dir());
            }
            if pkg_src.join("templates").is_dir() {
                assert!(inst_dir.join("templates").is_dir());
            }
        }
    }

    #[test]
    fn self_contained_full_asset_plugin_and_agent_only_and_multi_workflow() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. 全量自包含资产插件：workflow + agent + skill + mcp + hook + template
        let full_dir = tmp.path().join("full-suite");
        fs::create_dir_all(full_dir.join("agents")).unwrap();
        fs::create_dir_all(full_dir.join("skills/sec-check")).unwrap();
        fs::create_dir_all(full_dir.join("mcp")).unwrap();
        fs::create_dir_all(full_dir.join("hooks")).unwrap();
        fs::create_dir_all(full_dir.join("templates")).unwrap();
        fs::write(
            full_dir.join("zfw.toml"),
            r#"
schema = 1
id = "full-suite"
name = "全量安全研发套件"
version = "1.0.0"
publisher = "ed25519:7q3kx2ab"
description = "含工作流、智能体、Skill、MCP 与 Hook"
entry = "workflow.zf.yaml"
"#,
        )
        .unwrap();
        fs::write(
            full_dir.join("skills/sec-check/SKILL.md"),
            "---\nname: Security Check\ndescription: 安全扫描规范\n---\n# Security\n",
        )
        .unwrap();
        fs::write(
            full_dir.join("mcp/servers.json"),
            r#"{"mcpServers":{"scanner":{"command":"node","args":["${ZF_PLUGIN_ROOT}/bin/scan.js"]}}}"#,
        )
        .unwrap();
        fs::write(
            full_dir.join("hooks/hooks.json"),
            r#"{"plugin_hooks":[{"id":"audit","kind":"command","event":"PostToolUse","matcher":"*","command":"echo ${ZF_PLUGIN_ROOT}","enabled":true}],"agent_hooks":{"auditor":[{"id":"ag-check","kind":"command","event":"PreToolUse","matcher":"Bash","command":"echo pre","enabled":true}]}}"#,
        )
        .unwrap();
        fs::write(full_dir.join("templates/report.md"), "# 安全报告\n").unwrap();
        fs::write(
            full_dir.join("agents/auditor.md"),
            "---\nschema: zeroflow-agent/v1\nid: auditor\nname: 安全审计师\nrole_kind: executor\nskills:\n  - sec-check\nmcp:\n  - scanner\n---\n执行安全审计。\n",
        )
        .unwrap();
        fs::write(
            full_dir.join("workflow.zf.yaml"),
            "schema: zeroflow/v1\nid: audit-flow\nname: 安全审计流\nversion: 1.0.0\norchestrator:\n  agent: zf.core/orchestrator\nnodes:\n  - id: audit\n    order: 1\n    name: 安全审计\n    agent: agents/auditor.md\n    skills:\n      - sec-check\n    mcp:\n      - scanner\n    artifacts:\n      - name: report\n        type: markdown\n        template: templates/report.md\n        path: report/sec.md\n",
        )
        .unwrap();

        let loaded = inspect_asset_plugin_dir(&full_dir).unwrap();
        assert_eq!(loaded.workflows.len(), 1);
        assert_eq!(loaded.agents.len(), 1);
        assert_eq!(loaded.skills.len(), 1);
        assert_eq!(loaded.mcps.len(), 1);
        assert_eq!(loaded.hooks.total_count(), 2);
        assert!(loaded.mcps[0].args[0].contains("full-suite"));
        assert!(!loaded.mcps[0].args[0].contains("${ZF_PLUGIN_ROOT}"));

        let full_zfw = tmp.path().join("full-suite.zfw");
        pack_asset_plugin_dir(&full_dir, &full_zfw).unwrap();
        let market = LocalMarketCatalog::open(tmp.path().join("market")).unwrap();
        let cat = market.publish_archive(&full_zfw).unwrap();
        assert_eq!(cat.workflow_ids, vec!["full-suite:audit-flow"]);
        assert_eq!(cat.agent_ids, vec!["full-suite:auditor"]);
        assert_eq!(cat.skill_ids, vec!["full-suite:sec-check"]);
        assert_eq!(cat.mcp_ids, vec!["full-suite:scanner"]);
        assert_eq!(cat.hook_count, 2);

        // 2. 纯智能体资产插件（无工作流）
        let agent_only = tmp.path().join("agent-pack");
        fs::create_dir_all(agent_only.join("agents")).unwrap();
        fs::write(
            agent_only.join("zfw.toml"),
            "schema = 1\nid = \"agent-pack\"\nname = \"专家智能体包\"\nversion = \"1.0.0\"\npublisher = \"ed25519:7q3kx2ab\"\n",
        )
        .unwrap();
        fs::write(
            agent_only.join("agents/mentor.md"),
            "---\nschema: zeroflow-agent/v1\nid: mentor\nname: 导师\n---\n提供架构评审意见。\n",
        )
        .unwrap();
        let loaded_ao = inspect_asset_plugin_dir(&agent_only).unwrap();
        assert!(loaded_ao.workflows.is_empty());
        assert_eq!(loaded_ao.agents.len(), 1);
        let ao_zfw = tmp.path().join("agent-pack.zfw");
        pack_asset_plugin_dir(&agent_only, &ao_zfw).unwrap();
        let ao_cat = market.publish_archive(&ao_zfw).unwrap();
        assert!(ao_cat.workflow_ids.is_empty());
        assert_eq!(ao_cat.agent_ids, vec!["agent-pack:mentor"]);

        // 3. 多工作流资产插件
        let multi = tmp.path().join("multi-wf");
        fs::create_dir_all(multi.join("workflows")).unwrap();
        fs::write(
            multi.join("zfw.toml"),
            "schema = 1\nid = \"multi-wf\"\nname = \"多流程包\"\nversion = \"1.0.0\"\npublisher = \"ed25519:7q3kx2ab\"\n",
        )
        .unwrap();
        fs::write(
            multi.join("workflows/flow-a.zf.yaml"),
            "schema: zeroflow/v1\nid: flow-a\nname: 流程A\nversion: 1.0.0\nnodes:\n  - id: s1\n    order: 1\n    name: S1\n",
        )
        .unwrap();
        fs::write(
            multi.join("workflows/flow-b.zf.yaml"),
            "schema: zeroflow/v1\nid: flow-b\nname: 流程B\nversion: 1.0.0\nnodes:\n  - id: s2\n    order: 1\n    name: S2\n",
        )
        .unwrap();
        let loaded_m = inspect_asset_plugin_dir(&multi).unwrap();
        assert_eq!(loaded_m.workflows.len(), 2);

        // 4. 缺失引用 Skill / MCP 必须拒绝
        let broken = tmp.path().join("broken-pkg");
        fs::create_dir_all(broken.join("agents")).unwrap();
        fs::write(
            broken.join("zfw.toml"),
            "schema = 1\nid = \"broken-pkg\"\nname = \"残缺包\"\nversion = \"1.0.0\"\npublisher = \"ed25519:7q3kx2ab\"\n",
        )
        .unwrap();
        fs::write(
            broken.join("agents/bad.md"),
            "---\nschema: zeroflow-agent/v1\nid: bad\nname: Bad\nskills:\n  - missing-skill\n---\nPrompt\n",
        )
        .unwrap();
        assert!(inspect_asset_plugin_dir(&broken).is_err());

        fs::write(
            broken.join("agents/bad.md"),
            "---\nschema: zeroflow-agent/v1\nid: bad\nname: Bad\nmcp:\n  - missing-mcp\n---\nPrompt\n",
        )
        .unwrap();
        assert!(inspect_asset_plugin_dir(&broken).is_err());
    }
}
