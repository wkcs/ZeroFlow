//! ZeroFlow 工作流市场打包（`.zfw` = `tar + zstd + CHECKSUMS.blake3`）、防篡改校验与本地目录索引。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tar::{Archive, Builder, Header};
use thiserror::Error;
use zf_contracts::agent::parse_agent_markdown;
use zf_contracts::dsl::parse_workflow_yaml;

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
    #[error("工作流包 `{0}` 未在市场中找到")]
    NotFound(String),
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
}

fn default_entry() -> String {
    "workflow.zf.yaml".to_string()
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
}

/// 将源工作流目录打包为确定性 `.zfw` 归档（`tar + zstd` + `CHECKSUMS.blake3`）。
pub fn pack_workflow_dir(
    src_dir: &Path,
    out_zfw_path: &Path,
) -> Result<WorkflowPackageManifest, MarketError> {
    let manifest_raw = fs::read_to_string(src_dir.join("zfw.toml"))?;
    let manifest: WorkflowPackageManifest =
        toml::from_str(&manifest_raw).map_err(|e| MarketError::Toml(e.to_string()))?;
    if manifest.schema != 1 {
        return Err(MarketError::Validation(format!(
            "zfw.toml schema 必须为 1，实际为 {}",
            manifest.schema
        )));
    }

    // 校验入口工作流 YAML
    let entry_path = src_dir.join(&manifest.entry);
    let wf_raw = fs::read_to_string(&entry_path).map_err(|e| {
        MarketError::Validation(format!("读取入口工作流 `{}` 失败: {e}", manifest.entry))
    })?;
    parse_workflow_yaml(&wf_raw)
        .map_err(|e| MarketError::Validation(format!("工作流 DSL 校验失败: {e}")))?;

    // 若存在配套 agents/*.md，逐一校验
    let agents_dir = src_dir.join("agents");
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

    // 收集排序后的相对路径与 BLAKE3 校验和
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    collect_files_sorted(src_dir, src_dir, &mut files)?;
    files.remove("CHECKSUMS.blake3");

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

    let encoder = tar_builder.into_inner()?;
    encoder.finish()?;
    Ok(manifest)
}

/// 防御性解包 `.zfw` 并严格验证 `CHECKSUMS.blake3` 完整性。
pub fn verify_and_extract_zfw(
    zfw_path: &Path,
    dest_dir: &Path,
) -> Result<WorkflowPackageManifest, MarketError> {
    let file = File::open(zfw_path)?;
    let decoder = zstd::stream::Decoder::new(file)?;
    let mut archive = Archive::new(decoder);

    let mut extracted: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let raw_path = entry.path()?.into_owned();
        let rel = normalize_safe_rel(&raw_path)?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        extracted.insert(rel, buf);
    }

    let checksums_bytes = extracted
        .remove("CHECKSUMS.blake3")
        .ok_or_else(|| MarketError::Validation("归档缺少 CHECKSUMS.blake3".into()))?;
    let checksums_str = String::from_utf8(checksums_bytes)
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

    fs::create_dir_all(dest_dir)?;
    for (rel, bytes) in &extracted {
        let target = dest_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = File::create(&target)?;
        f.write_all(bytes)?;
    }

    let manifest_raw = fs::read_to_string(dest_dir.join("zfw.toml"))?;
    let manifest: WorkflowPackageManifest =
        toml::from_str(&manifest_raw).map_err(|e| MarketError::Toml(e.to_string()))?;
    Ok(manifest)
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
        let tmp = tempfile_dir("zfw-pub");
        let manifest = verify_and_extract_zfw(zfw_path, &tmp)?;
        let _ = fs::remove_dir_all(&tmp);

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
        verify_and_extract_zfw(&zfw_path, dest_dir)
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

    #[test]
    fn pack_verify_tamper_reject_and_catalog_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_src = tmp.path().join("src_pkg");
        fs::create_dir_all(pkg_src.join("templates")).unwrap();
        fs::write(
            pkg_src.join("zfw.toml"),
            r#"
schema = 1
id = "demo-flow"
name = "示例市场工作流"
version = "1.0.0"
publisher = "ed25519:7q3kx2ab"
description = "测试打包发布与安装"
tags = ["rust", "delivery"]
"#,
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

        let zfw_out = tmp.path().join("demo-flow-1.0.0.zfw");
        let man = pack_workflow_dir(&pkg_src, &zfw_out).unwrap();
        assert_eq!(man.id, "demo-flow");

        // 解包验签成功
        let market = LocalMarketCatalog::open(tmp.path().join("market")).unwrap();
        let published = market.publish_archive(&zfw_out).unwrap();
        assert_eq!(published.id, "demo-flow");

        let hits = market.search("delivery").unwrap();
        assert_eq!(hits.len(), 1);

        let install_dest = tmp.path().join("installed");
        let installed = market.install("demo-flow", "1.0.0", &install_dest).unwrap();
        assert_eq!(installed.version, "1.0.0");
        assert!(install_dest.join("workflow.zf.yaml").exists());

        // 篡改市场归档字节后必须被拒绝
        let archive_file = tmp.path().join("market").join(&published.archive_rel_path);
        let mut raw = fs::read(&archive_file).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        fs::write(&archive_file, raw).unwrap();
        assert!(market.install("demo-flow", "1.0.0", &tmp.path().join("bad")).is_err());
    }
}
