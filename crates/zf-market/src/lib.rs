//! ZeroFlow 工作流市场打包（`.zfw` = `tar + zstd + CHECKSUMS.blake3 + SIGNATURE.toml`）、
//! Ed25519 签名/信任策略校验与本地目录索引。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use tar::{Archive, Builder, EntryType, Header};
use thiserror::Error;
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown};
use zf_contracts::dsl::{parse_workflow_yaml, NodeSpec, WorkflowSpec};

#[derive(Debug, Error)]
pub enum MarketError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML 解析或序列化失败: {0}")]
    Toml(String),
    #[error("工作流包校验失败: {0}")]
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
    #[error("工作流归档未包含 SIGNATURE.toml 签名，严格模式拒绝加载")]
    UnsignedArchive,
    #[error("工作流包 `{0}` 未在市场中找到")]
    NotFound(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowPackageAssets {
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
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub assets: WorkflowPackageAssets,
}

fn default_entry() -> String {
    "workflow.zf.yaml".to_string()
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
}

/// 将源工作流目录打包为确定性 `.zfw` 归档（`tar + zstd` + `CHECKSUMS.blake3`，未签名）。
pub fn pack_workflow_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
) -> Result<WorkflowPackageManifest, MarketError> {
    pack_signed_workflow_dir(src_dir, out_zfw_path, None)
}

/// 静态校验一个工作流插件包目录的完整性：
/// - `zfw.toml` 清单与入口 `workflow.zf.yaml` DSL/DAG 合法；
/// - 包内 `agents/` 与 `skills/` 格式合法；
/// - 工作流引用的所有 `agent`（除 Core 内置）、`template` 均在包内真实存在。
pub fn validate_workflow_package_dir(
    src_dir: &Path,
) -> Result<(WorkflowPackageManifest, WorkflowSpec), MarketError> {
    let manifest_raw = fs::read_to_string(src_dir.join("zfw.toml"))?;
    let manifest: WorkflowPackageManifest =
        toml::from_str(&manifest_raw).map_err(|e| MarketError::Toml(e.to_string()))?;
    if manifest.schema != 1 {
        return Err(MarketError::Validation(format!(
            "zfw.toml schema 必须为 1，实际为 {}",
            manifest.schema
        )));
    }

    let entry_path = src_dir.join(&manifest.entry);
    let wf_raw = fs::read_to_string(&entry_path).map_err(|e| {
        MarketError::Validation(format!("读取入口工作流 `{}` 失败: {e}", manifest.entry))
    })?;
    let wf = parse_workflow_yaml(&wf_raw)
        .map_err(|e| MarketError::Validation(format!("工作流 DSL 校验失败: {e}")))?;

    let agents_rel = manifest.assets.agents_dir.as_deref().unwrap_or("agents");
    let agents_dir = src_dir.join(agents_rel);
    if agents_dir.is_dir() {
        for entry in fs::read_dir(&agents_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("md") {
                let raw = fs::read_to_string(entry.path())?;
                parse_agent_markdown(&raw).map_err(|e| {
                    MarketError::Validation(format!("配套 {:?} 校验失败: {e}", entry.file_name()))
                })?;
            }
        }
    }

    let skills_rel = manifest.assets.skills_dir.as_deref().unwrap_or("skills");
    let skills_dir = src_dir.join(skills_rel);
    if skills_dir.is_dir() {
        for entry in fs::read_dir(&skills_dir)? {
            let entry = entry?;
            if entry.path().is_dir() && !entry.path().join("SKILL.md").is_file() {
                return Err(MarketError::Validation(format!(
                    "配套 Skill 目录 `{}` 缺少 SKILL.md",
                    entry.file_name().to_string_lossy()
                )));
            }
        }
    }

    let mut ref_agents = vec![wf.orchestrator.agent.clone()];
    let mut ref_templates = Vec::new();
    collect_wf_asset_refs(&wf.nodes, &mut ref_agents, &mut ref_templates);
    for a in ref_agents {
        if is_core_builtin_agent_ref(&a) || src_dir.join(&a).is_file() {
            continue;
        }
        let by_id = agents_dir.join(format!("{}.md", normalize_agent_id(&a)));
        if !by_id.is_file() {
            return Err(MarketError::Validation(format!(
                "工作流引用的 Agent `{a}` 在插件包中不存在"
            )));
        }
    }
    for tpl in ref_templates {
        if !src_dir.join(&tpl).is_file() {
            return Err(MarketError::Validation(format!(
                "工作流引用的模板 `{tpl}` 在插件包中不存在"
            )));
        }
    }

    Ok((manifest, wf))
}

fn collect_wf_asset_refs(
    nodes: &[NodeSpec],
    agents: &mut Vec<String>,
    templates: &mut Vec<String>,
) {
    for n in nodes {
        if let Some(a) = &n.agent {
            agents.push(a.clone());
        }
        for art in &n.artifacts {
            if let Some(t) = &art.template {
                templates.push(t.clone());
            }
        }
        if let Some(sub) = &n.workflow {
            if let Some(o) = &sub.orchestrator {
                agents.push(o.agent.clone());
            }
            collect_wf_asset_refs(&sub.nodes, agents, templates);
        }
    }
}

fn is_core_builtin_agent_ref(raw: &str) -> bool {
    let norm = normalize_agent_id(raw);
    matches!(norm.as_str(), "orchestrator" | "sub-orchestrator" | "worker")
}

/// 将源工作流目录打包为确定性 `.zfw` 归档；若传入 `signer`，校验 publisher 一致并写入 `SIGNATURE.toml`。
pub fn pack_signed_workflow_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
    signer: Option<&SigningKeyPair>,
) -> Result<WorkflowPackageManifest, MarketError> {
    let (manifest, _wf) = validate_workflow_package_dir(src_dir)?;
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
    let manifest: WorkflowPackageManifest =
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
        let _ = fs::remove_dir_all(&tmp);
        let (manifest, signed) = res?;

        let bytes = fs::read(zfw_path)?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        let file_name = format!("{}-{}.zfw", manifest.id, manifest.version);
        let rel = format!("packages/{file_name}");
        fs::write(self.root.join(&rel), &bytes)?;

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

fn append_bytes_deterministic<W: Write>(
    builder: &mut Builder<W>,
    rel_path: &str,
    bytes: &[u8],
) -> Result<(), MarketError> {
    let mut header = Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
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
    let p = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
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

        for id in ["feature-delivery", "hotfix-triage"] {
            let pkg_src = root.join("official-plugins").join(id);
            let (man, wf) = validate_workflow_package_dir(&pkg_src).unwrap();
            assert_eq!(man.id, id);
            assert_eq!(wf.id, id);

            let out_zfw = tmp.path().join(format!("{id}.zfw"));
            pack_workflow_dir(&pkg_src, &out_zfw).unwrap();
            market.publish_archive(&out_zfw).unwrap();

            let (inst_man, inst_dir) = market
                .ensure_installed_persistent(id, Some(&man.version), &workflows_dir)
                .unwrap();
            assert_eq!(inst_man.id, id);
            assert!(inst_dir.join("workflow.zf.yaml").is_file());
            assert!(inst_dir.join("agents").is_dir());
            assert!(inst_dir.join("skills").is_dir());
            assert!(inst_dir.join("templates").is_dir());
        }
    }
}
