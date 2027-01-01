//! 二进制指纹磁盘探测缓存（原子写、TTL 失效、损坏自愈）。
//!
//! 默认缓存目录位于 `std::env::temp_dir().join("zeroflow-probe-cache-v2")`，绝不写入用户生产 `$ZF_HOME`。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor;

/// 默认探测缓存 TTL（60 秒）。
pub const DEFAULT_PROBE_CACHE_TTL: Duration = Duration::from_secs(60);

/// 二进制可执行文件轻量指纹（规范路径 + 字节大小 + mtime 纳秒）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BinaryFingerprint {
    pub path: PathBuf,
    pub file_size: u64,
    pub mtime_nanos: u128,
}

/// 基于二进制指纹、schema 版本与作用域键的原子磁盘缓存存储。
#[derive(Debug, Clone)]
pub struct ProbeCacheStore {
    dir: PathBuf,
    ttl: Duration,
}

/// 计算目标二进制文件的轻量指纹；文件不存在或元数据不可读时返回 `None`。
pub fn fingerprint_binary(bin: &Path) -> Option<BinaryFingerprint> {
    let meta = std::fs::metadata(bin).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    Some(BinaryFingerprint {
        path,
        file_size: meta.len(),
        mtime_nanos,
    })
}

/// 双种子 64 位 FNV-1a 长度前缀哈希（生成 32 位 hex 128-bit 键，避免新增外部依赖）。
fn hash_128_hex(parts: &[&[u8]]) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    const P1: u64 = 0x0000_0100_0000_01b3;
    const P2: u64 = 0x0000_0100_0000_0239;
    for part in parts {
        let len_bytes = (part.len() as u64).to_le_bytes();
        for b in len_bytes.iter().chain(part.iter()) {
            h1 ^= u64::from(*b);
            h1 = h1.wrapping_mul(P1);
            h2 ^= u64::from(*b).rotate_left(3);
            h2 = h2.wrapping_mul(P2);
        }
    }
    format!("{h1:016x}{h2:016x}")
}

/// 对环境变量列表计算顺序无关的摘要哈希，避免将凭据明文写入系统临时目录缓存。
pub(crate) fn hash_env_scope(env: &[(String, String)]) -> String {
    let mut pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    pairs.sort_unstable();
    let mut buf = Vec::new();
    for (k, v) in pairs {
        buf.extend_from_slice(&(k.len() as u32).to_le_bytes());
        buf.extend_from_slice(k.as_bytes());
        buf.extend_from_slice(&(v.len() as u32).to_le_bytes());
        buf.extend_from_slice(v.as_bytes());
    }
    hash_128_hex(&[&buf])
}

impl ProbeCacheStore {
    /// 返回指向系统临时目录 `zeroflow-probe-cache-v2` 的默认缓存存储（TTL 60s）。
    pub fn default_store() -> Self {
        Self::new(
            std::env::temp_dir().join("zeroflow-probe-cache-v2"),
            DEFAULT_PROBE_CACHE_TTL,
        )
    }

    /// 以指定目录与 TTL 构造缓存存储。
    pub fn new(dir: PathBuf, ttl: Duration) -> Self {
        Self { dir, ttl }
    }

    /// 返回缓存目录路径。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 返回缓存有效期。
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// 以 `(binary_path, file_size, mtime_nanos, schema_ver, scope_key)` 生成确定性哈希键。
    pub fn cache_key(fp: &BinaryFingerprint, schema_ver: &str, scope_key: &str) -> String {
        let path_str = fp.path.to_string_lossy();
        let size_bytes = fp.file_size.to_le_bytes();
        let mtime_bytes = fp.mtime_nanos.to_le_bytes();
        hash_128_hex(&[
            path_str.as_bytes(),
            &size_bytes,
            &mtime_bytes,
            schema_ver.as_bytes(),
            scope_key.as_bytes(),
        ])
    }

    /// 读取并校验缓存条目；文件缺失、损坏、指纹失配或过期时一律返回 `None`。
    pub fn get_json(
        &self,
        fp: &BinaryFingerprint,
        schema_ver: &str,
        scope_key: &str,
    ) -> Option<Value> {
        let key = Self::cache_key(fp, schema_ver, scope_key);
        let scope_hash = hash_128_hex(&[scope_key.as_bytes()]);
        let path = self.dir.join(format!("{key}.json"));
        let bytes = std::fs::read(&path).ok()?;
        let entry: Value = serde_json::from_slice(&bytes).ok()?;
        if entry.get("schema_ver").and_then(Value::as_str) != Some(schema_ver) {
            return None;
        }
        if entry.get("scope_hash").and_then(Value::as_str) != Some(scope_hash.as_str()) {
            return None;
        }
        if entry.get("path").and_then(Value::as_str) != Some(fp.path.to_string_lossy().as_ref()) {
            return None;
        }
        if entry.get("file_size").and_then(Value::as_u64) != Some(fp.file_size) {
            return None;
        }
        if entry.get("mtime_nanos").and_then(Value::as_str) != Some(fp.mtime_nanos.to_string().as_str()) {
            return None;
        }
        let stored_at_ms = entry.get("stored_at_ms").and_then(Value::as_u64)?;
        let now_ms = now_unix_ms();
        // 系统时钟回拨或超过 TTL 均视为失效。
        if now_ms < stored_at_ms {
            return None;
        }
        let age_ms = now_ms - stored_at_ms;
        if u128::from(age_ms) > self.ttl.as_millis() {
            return None;
        }
        entry.get("payload").cloned()
    }

    /// 将 JSON 载荷原子写入磁盘缓存（临时文件 + `rename`）。
    pub fn put_json(
        &self,
        fp: &BinaryFingerprint,
        schema_ver: &str,
        scope_key: &str,
        payload: &Value,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let key = Self::cache_key(fp, schema_ver, scope_key);
        let scope_hash = hash_128_hex(&[scope_key.as_bytes()]);
        let target = self.dir.join(format!("{key}.json"));
        let tmp = self.dir.join(format!(
            ".{key}.{}.{}.tmp",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let wrapped = json!({
            "schema_ver": schema_ver,
            "path": fp.path.to_string_lossy(),
            "file_size": fp.file_size,
            "mtime_nanos": fp.mtime_nanos.to_string(),
            "scope_hash": scope_hash,
            "stored_at_ms": now_unix_ms(),
            "payload": payload,
        });
        let encoded = serde_json::to_vec(&wrapped)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        let write_res = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&encoded)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }

        if let Err(err) = std::fs::rename(&tmp, &target) {
            // Windows 上若目标文件已存在，先删除旧目标再完成重命名。
            if target.exists() {
                let _ = std::fs::remove_file(&target);
                if let Err(retry_err) = std::fs::rename(&tmp, &target) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(retry_err);
                }
                return Ok(());
            }
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

/// 将 `SlashCommandDescriptor` 切片编码为 JSON 值，供指纹缓存复用。
pub(crate) fn encode_slash_commands(cmds: &[SlashCommandDescriptor]) -> Value {
    Value::Array(
        cmds.iter()
            .map(|c| {
                json!({
                    "name": c.name,
                    "description": c.description,
                    "argument_hint": c.argument_hint,
                    "kind": c.kind,
                    "source": c.source,
                    "aliases": c.aliases,
                    "insert_only": c.insert_only,
                })
            })
            .collect(),
    )
}

/// 从缓存 JSON 值解码 `SlashCommandDescriptor` 列表；结构损坏时返回 `None`。
pub(crate) fn decode_slash_commands(val: &Value) -> Option<Vec<SlashCommandDescriptor>> {
    let arr = val.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let name = item.get("name").and_then(Value::as_str)?.to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let argument_hint = item
            .get("argument_hint")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("command")
            .to_string();
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let aliases = item
            .get("aliases")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let insert_only = item
            .get("insert_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(SlashCommandDescriptor {
            name,
            description,
            argument_hint,
            kind,
            source,
            aliases,
            insert_only,
        });
    }
    Some(out)
}

/// 获取当前 Unix 毫秒时间戳。
fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_cache_hits_for_same_binary_and_invalidates_on_change() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("fake-cli");
        std::fs::write(&bin, b"#!/bin/sh\necho v1\n").unwrap();

        let store = ProbeCacheStore::new(tmp.path().join("cache"), Duration::from_secs(60));
        let fp1 = fingerprint_binary(&bin).expect("应读取到二进制指纹");
        assert!(store.get_json(&fp1, "v1", "scope-a").is_none());

        store
            .put_json(
                &fp1,
                "v1",
                "args=--secret-arg|cwd=/private/my-ws",
                &json!({ "commands": ["review"] }),
            )
            .expect("原子写入必须成功");

        // 验证落盘 JSON 不包含 args / cwd 明文，只保存哈希后的 scope_hash。
        let key = ProbeCacheStore::cache_key(&fp1, "v1", "args=--secret-arg|cwd=/private/my-ws");
        let raw_json =
            std::fs::read_to_string(tmp.path().join("cache").join(format!("{key}.json"))).unwrap();
        assert!(!raw_json.contains("--secret-arg"));
        assert!(!raw_json.contains("/private/my-ws"));
        assert!(!raw_json.contains("\"scope_key\""));
        assert!(raw_json.contains("\"scope_hash\""));

        let fp1_again = fingerprint_binary(&bin).unwrap();
        assert_eq!(
            store.get_json(&fp1_again, "v1", "args=--secret-arg|cwd=/private/my-ws"),
            Some(json!({ "commands": ["review"] }))
        );
        assert!(store.get_json(&fp1_again, "v1", "scope-b").is_none());
        assert!(store
            .get_json(&fp1_again, "v2", "args=--secret-arg|cwd=/private/my-ws")
            .is_none());

        // 修改文件字节后指纹变更，缓存自动失效。
        std::fs::write(&bin, b"#!/bin/sh\necho v2-longer-binary\n").unwrap();
        let fp2 = fingerprint_binary(&bin).unwrap();
        assert_ne!(fp1, fp2);
        assert!(store
            .get_json(&fp2, "v1", "args=--secret-arg|cwd=/private/my-ws")
            .is_none());
    }

    #[test]
    fn probe_cache_ignores_corrupted_json_without_error() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("fake-cli");
        std::fs::write(&bin, b"#!/bin/sh\necho ok\n").unwrap();

        let cache_dir = tmp.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let store = ProbeCacheStore::new(cache_dir.clone(), Duration::from_secs(60));
        let fp = fingerprint_binary(&bin).unwrap();
        let key = ProbeCacheStore::cache_key(&fp, "v1", "cwd:/tmp");
        std::fs::write(cache_dir.join(format!("{key}.json")), b"{broken-json").unwrap();

        assert!(store.get_json(&fp, "v1", "cwd:/tmp").is_none());
    }

    #[test]
    fn probe_cache_expires_when_ttl_is_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("fake-cli");
        std::fs::write(&bin, b"bin").unwrap();

        let fp = fingerprint_binary(&bin).unwrap();
        let write_store = ProbeCacheStore::new(tmp.path().join("cache"), Duration::from_secs(60));
        write_store
            .put_json(&fp, "v1", "s", &json!([1, 2]))
            .unwrap();

        // 人为回拨写入时间戳以稳定验证 TTL 过期，不依赖 sleep。
        let key = ProbeCacheStore::cache_key(&fp, "v1", "s");
        let path = tmp.path().join("cache").join(format!("{key}.json"));
        let mut entry: Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        entry["stored_at_ms"] = json!(now_unix_ms().saturating_sub(120_000));
        std::fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();

        assert!(write_store.get_json(&fp, "v1", "s").is_none());
    }
}
