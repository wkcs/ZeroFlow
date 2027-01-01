//! ZeroFlow 双安全模式策略解析模块。
//!
//! 严格遵循 ZPF v2 `SecurityPolicy` 单向收紧（Policy Ceiling）语义：
//! 系统策略文件 > 环境变量上限（`ZEROFLOW_SECURITY_MODE` / `ZPF_SECURITY_MODE`）> 用户策略文件 > 默认基线（`permissive`）。

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use zpf_kernel::security::{SecurityMode, SecurityPolicy};

/// 策略文件大小上限（1 MiB），防止恶意或异常超大文件导致内存滥用。
const MAX_POLICY_FILE_BYTES: u64 = 1024 * 1024;

/// 系统策略文件路径覆盖环境变量。
pub const SYSTEM_POLICY_FILE_ENV: &str = "ZEROFLOW_SYSTEM_POLICY_FILE";
/// ZeroFlow 安全模式环境变量。
pub const SECURITY_MODE_ENV: &str = "ZEROFLOW_SECURITY_MODE";
/// ZPF 通用安全模式环境变量。
pub const ZPF_SECURITY_MODE_ENV: &str = "ZPF_SECURITY_MODE";

/// 策略解析结果（含生效策略、锁定状态、告警与系统策略来源）。
#[derive(Debug, Clone)]
pub struct SecurityPolicyResolution {
    pub policy: SecurityPolicy,
    pub locked_by_policy: bool,
    pub lock_reason: Option<String>,
    pub system_policy_path: Option<PathBuf>,
    pub warnings: Vec<String>,
}

impl SecurityPolicyResolution {
    /// 转换为面向前端与 IPC 的序列化状态 DTO。
    pub fn status(&self) -> SecurityPolicyStatus {
        SecurityPolicyStatus::from(self)
    }
}

/// 面向前端/IPC 的安全策略状态 DTO。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SecurityPolicyStatus {
    pub mode: String,
    pub locked_by_policy: bool,
    pub lock_reason: Option<String>,
    pub allowed_sources: Vec<String>,
    pub require_locked: bool,
    pub require_auditor: bool,
    pub allow_unsigned_native: bool,
    pub allow_cargo_source_build: bool,
    pub npm_ignore_scripts: bool,
    pub warnings: Vec<String>,
}

impl From<&SecurityPolicyResolution> for SecurityPolicyStatus {
    fn from(value: &SecurityPolicyResolution) -> Self {
        Self {
            mode: value.policy.mode.as_str().to_string(),
            locked_by_policy: value.locked_by_policy,
            lock_reason: value.lock_reason.clone(),
            allowed_sources: value.policy.allowed_sources.clone(),
            require_locked: value.policy.require_locked,
            require_auditor: value.policy.require_auditor,
            allow_unsigned_native: value.policy.allow_unsigned_native,
            allow_cargo_source_build: value.policy.allow_cargo_source_build,
            npm_ignore_scripts: value.policy.npm_ignore_scripts,
            warnings: value.warnings.clone(),
        }
    }
}

/// 返回当前平台的默认系统策略文件路径。
pub fn default_system_policy_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(program_data) = std::env::var_os("ProgramData") {
            let trimmed = program_data.to_string_lossy();
            let trimmed = trimmed.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("ZeroFlow").join("policy.toml");
            }
        }
        return PathBuf::from(r"C:\ProgramData\ZeroFlow\policy.toml");
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/zeroflow/policy.toml")
    }
}

/// 从真实环境变量与磁盘路径解析当前生效的安全策略。
pub fn resolve_effective_security_policy(
    runtime_dir: &Path,
    user_policy_path: Option<&Path>,
) -> Result<SecurityPolicyResolution> {
    let (system_policy_path, system_policy_explicit) =
        match std::env::var_os(SYSTEM_POLICY_FILE_ENV) {
            Some(raw) => {
                let text = raw
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("环境变量 `{SYSTEM_POLICY_FILE_ENV}` 不是合法 UTF-8"))?;
                let trimmed = text.trim();
                // 空串或纯空白视作未显式覆盖，回退默认系统策略路径并标记为非显式。
                if trimmed.is_empty() {
                    (Some(default_system_policy_path()), false)
                } else {
                    (Some(PathBuf::from(trimmed)), true)
                }
            }
            None => (Some(default_system_policy_path()), false),
        };

    let zf_mode = std::env::var_os(SECURITY_MODE_ENV);
    let zpf_mode = std::env::var_os(ZPF_SECURITY_MODE_ENV);

    resolve_policy_with_inputs(
        system_policy_path.as_deref(),
        system_policy_explicit,
        zf_mode.as_deref(),
        zpf_mode.as_deref(),
        runtime_dir,
        user_policy_path,
    )
}

/// 纯参数化策略解析辅助函数，便于单元测试无全局环境变量竞态地覆盖全部组合。
pub fn resolve_policy_with_inputs(
    system_policy_path: Option<&Path>,
    system_policy_explicit: bool,
    zeroflow_security_mode: Option<&OsStr>,
    zpf_security_mode: Option<&OsStr>,
    runtime_dir: &Path,
    user_policy_path: Option<&Path>,
) -> Result<SecurityPolicyResolution> {
    let mut warnings = Vec::new();

    // 1. 加载系统策略文件（显式指定时不存在即 fail-closed；无论是否显式均拒绝符号链接与坏文件）
    let loaded_system = match system_policy_path {
        Some(path) => {
            load_policy_file(path, "系统安全策略文件", system_policy_explicit)?
                .map(|policy| (path.to_path_buf(), policy))
        }
        None => {
            if system_policy_explicit {
                bail!("已显式启用 `{SYSTEM_POLICY_FILE_ENV}` 但未提供有效路径");
            }
            None
        }
    };

    // 2. 解析双环境变量上限（未知值或非 UTF-8 均 fail-closed）
    let zf_mode = parse_mode_env(SECURITY_MODE_ENV, zeroflow_security_mode)?;
    let zpf_mode = parse_mode_env(ZPF_SECURITY_MODE_ENV, zpf_security_mode)?;
    let (env_mode, env_source, mut env_warnings) = combine_env_modes(zf_mode, zpf_mode);
    warnings.append(&mut env_warnings);

    // 3. 合并系统策略与环境变量上限为基线 Ceiling
    let system_policy_out = loaded_system.as_ref().map(|(path, _)| path.clone());
    let system_mode = loaded_system.as_ref().map(|(_, p)| p.mode);
    let ceiling = match (loaded_system.map(|(_, p)| p), env_mode) {
        (Some(sys), Some(em)) => {
            if em > sys.mode {
                // 环境变量将系统 permissive/dev 提升为 strict 且未携带来源白名单时，
                // 维持 fail-closed 清空 allowed_sources 并显式追加中文告警说明原因。
                let sys_had_sources = !sys.allowed_sources.is_empty();
                let (merged, mut w) = policy_for_mode(em).merge_ceiling(&sys);
                warnings.append(&mut w);
                if em == SecurityMode::Strict && sys.mode < SecurityMode::Strict && sys_had_sources {
                    warnings.push(format!(
                        "环境变量 `{}` 将系统策略从 {} 提升至 strict，但未携带来源白名单；为保安全已清空 allowed_sources",
                        env_source.unwrap_or(SECURITY_MODE_ENV),
                        sys.mode.as_str()
                    ));
                }
                merged
            } else if em == sys.mode {
                // 模式相同保留系统策略原样，避免空白名单默认策略覆盖系统已声明的白名单
                sys
            } else {
                let (merged, mut w) = sys.merge_ceiling(&policy_for_mode(em));
                warnings.append(&mut w);
                merged
            }
        }
        (Some(sys), None) => sys,
        (None, Some(em)) => policy_for_mode(em),
        (None, None) => SecurityPolicy::permissive_default(),
    };

    // 4. 探测并合并用户策略文件（显式指定时不存在即 fail-closed；默认路径不存在则忽略；不可放宽上层上限）
    let user_required = user_policy_path.is_some();
    let effective_user_path = user_policy_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| runtime_dir.join("policy.toml"));
    let user_policy = load_policy_file(&effective_user_path, "用户安全策略文件", user_required)?;
    let policy = match user_policy {
        Some(user) => {
            let (merged, mut w) = ceiling.merge_ceiling(&user);
            warnings.append(&mut w);
            merged
        }
        None => ceiling,
    };

    // 5. 计算锁定状态与中文说明（系统策略生效，或环境变量将上限锁定在 strict / permissive 时均视为已锁定）
    let (locked_by_policy, lock_reason) = if let Some(ref sys_path) = system_policy_out {
        let reason = match (env_mode, system_mode) {
            (Some(em), Some(sm)) if em > sm => format!(
                "已由系统策略文件锁定（{}），并被环境变量 `{}` 进一步收紧为 {} 模式",
                sys_path.display(),
                env_source.unwrap_or(SECURITY_MODE_ENV),
                em.as_str()
            ),
            _ => format!("已由系统策略文件锁定（{}）", sys_path.display()),
        };
        (true, Some(reason))
    } else if let Some(em) = env_mode {
        let src = env_source.unwrap_or(SECURITY_MODE_ENV);
        match em {
            SecurityMode::Strict => (
                true,
                Some(format!("已由环境变量 `{src}` 锁定为 strict 安全模式")),
            ),
            SecurityMode::Permissive => (
                true,
                Some(format!(
                    "已由环境变量 `{src}` 限制安全上限为 permissive 模式，不可放宽至 dev"
                )),
            ),
            SecurityMode::Dev => (false, None),
        }
    } else {
        (false, None)
    };

    Ok(SecurityPolicyResolution {
        policy,
        locked_by_policy,
        lock_reason,
        system_policy_path: system_policy_out,
        warnings,
    })
}

fn policy_for_mode(mode: SecurityMode) -> SecurityPolicy {
    match mode {
        SecurityMode::Strict => SecurityPolicy::strict_default(),
        SecurityMode::Permissive => SecurityPolicy::permissive_default(),
        SecurityMode::Dev => SecurityPolicy::dev_default(),
    }
}

fn parse_mode_env(name: &str, raw: Option<&OsStr>) -> Result<Option<SecurityMode>> {
    let Some(os) = raw else {
        return Ok(None);
    };
    let text = os
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("环境变量 `{name}` 不是合法 UTF-8"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "strict" => Ok(Some(SecurityMode::Strict)),
        "permissive" => Ok(Some(SecurityMode::Permissive)),
        "dev" => Ok(Some(SecurityMode::Dev)),
        other => bail!(
            "环境变量 `{name}` 的安全模式取值 `{other}` 无效，仅允许 strict / permissive / dev"
        ),
    }
}

fn combine_env_modes(
    zf_mode: Option<SecurityMode>,
    zpf_mode: Option<SecurityMode>,
) -> (Option<SecurityMode>, Option<&'static str>, Vec<String>) {
    match (zf_mode, zpf_mode) {
        (None, None) => (None, None, Vec::new()),
        (Some(a), None) => (Some(a), Some(SECURITY_MODE_ENV), Vec::new()),
        (None, Some(b)) => (Some(b), Some(ZPF_SECURITY_MODE_ENV), Vec::new()),
        (Some(a), Some(b)) => {
            let (merged, warnings) = policy_for_mode(a).merge_ceiling(&policy_for_mode(b));
            let source = if a > b {
                SECURITY_MODE_ENV
            } else if b > a {
                ZPF_SECURITY_MODE_ENV
            } else {
                "ZEROFLOW_SECURITY_MODE / ZPF_SECURITY_MODE"
            };
            (Some(merged.mode), Some(source), warnings)
        }
    }
}

fn load_policy_file(path: &Path, label: &str, required: bool) -> Result<Option<SecurityPolicy>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if required {
                bail!("{label} 不存在: {}", path.display());
            }
            return Ok(None);
        }
        Err(e) => {
            bail!("读取 {label} 元数据失败 ({}): {e}", path.display());
        }
    };

    if meta.file_type().is_symlink() {
        bail!("拒绝加载符号链接形式的 {label}: {}", path.display());
    }
    if !meta.is_file() {
        bail!("{label} 不是普通文件: {}", path.display());
    }
    if meta.len() > MAX_POLICY_FILE_BYTES {
        bail!(
            "{label} 超过大小上限（最大 {} 字节）: {}",
            MAX_POLICY_FILE_BYTES,
            path.display()
        );
    }

    // 打开后复核文件元数据并在 Unix 下比对 (dev, ino)，防止 symlink_metadata 与 open 之间被替换（TOCTOU）
    let file = File::open(path)
        .map_err(|e| anyhow::anyhow!("打开 {label} 失败 ({}): {e}", path.display()))?;
    let opened_meta = file
        .metadata()
        .map_err(|e| anyhow::anyhow!("读取 {label} 句柄元数据失败 ({}): {e}", path.display()))?;
    if !opened_meta.is_file() {
        bail!("{label} 不是普通文件: {}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened_meta.dev(), opened_meta.ino()) != (meta.dev(), meta.ino()) {
            bail!("检测到 {label} 在打开期间被替换: {}", path.display());
        }
    }

    // 限额读取 MAX_POLICY_FILE_BYTES + 1 字节，避免文件在校验后被追加膨胀
    let mut buf = Vec::new();
    file.take(MAX_POLICY_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| anyhow::anyhow!("读取 {label} 失败 ({}): {e}", path.display()))?;
    if buf.len() as u64 > MAX_POLICY_FILE_BYTES {
        bail!(
            "{label} 超过大小上限（最大 {} 字节）: {}",
            MAX_POLICY_FILE_BYTES,
            path.display()
        );
    }
    let raw = String::from_utf8(buf)
        .map_err(|e| anyhow::anyhow!("{label} 不是合法 UTF-8 ({}): {e}", path.display()))?;
    let policy = SecurityPolicy::parse_toml(&raw)
        .map_err(|e| anyhow::anyhow!("解析 {label} 失败 ({}): {e}", path.display()))?;
    Ok(Some(policy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;
    use zpf_kernel::security::SecurityMode;

    #[test]
    fn default_without_config_is_permissive_and_unlocked() {
        let dir = tempdir().expect("创建临时目录失败");
        let missing_sys = dir.path().join("no-such-system-policy.toml");
        let res = resolve_policy_with_inputs(
            Some(&missing_sys),
            false,
            None,
            None,
            dir.path(),
            None,
        )
        .expect("默认解析应成功");

        assert_eq!(res.policy.mode, SecurityMode::Permissive);
        assert!(!res.locked_by_policy);
        assert!(res.lock_reason.is_none());
        assert!(res.system_policy_path.is_none());
        assert!(res.warnings.is_empty());
    }

    #[test]
    fn system_strict_locks_down_user_permissive_with_warning() {
        let dir = tempdir().expect("创建临时目录失败");
        let sys_path = dir.path().join("system-policy.toml");
        fs::write(
            &sys_path,
            r#"
                mode = "strict"
                allowed_sources = ["npm+corp:https://npm.corp.internal/"]
            "#,
        )
        .expect("写入系统策略失败");
        let user_path = dir.path().join("policy.toml");
        fs::write(
            &user_path,
            r#"
                mode = "permissive"
                allow_cargo_source_build = true
            "#,
        )
        .expect("写入用户策略失败");

        let res = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .expect("系统 strict + 用户 permissive 应合并成功");

        assert_eq!(res.policy.mode, SecurityMode::Strict);
        assert!(res.policy.require_locked);
        assert!(!res.policy.allow_cargo_source_build);
        assert_eq!(
            res.policy.allowed_sources,
            vec!["npm+corp:https://npm.corp.internal/".to_string()]
        );
        assert!(res.locked_by_policy);
        assert!(res.lock_reason.as_deref().is_some_and(|s| s.contains("系统策略")));
        assert_eq!(res.system_policy_path.as_deref(), Some(sys_path.as_path()));
        assert!(!res.warnings.is_empty());
    }

    #[test]
    fn env_strict_locks_policy() {
        let dir = tempdir().expect("创建临时目录失败");
        let res = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new(" STRICT ")),
            None,
            dir.path(),
            None,
        )
        .expect("ZEROFLOW_SECURITY_MODE=strict 应成功");

        assert_eq!(res.policy.mode, SecurityMode::Strict);
        assert!(res.policy.require_locked);
        assert!(res.locked_by_policy);
        assert!(res
            .lock_reason
            .as_deref()
            .is_some_and(|s| s.contains("ZEROFLOW_SECURITY_MODE")));
    }

    #[test]
    fn unknown_or_non_utf8_env_mode_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let err = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new("loose")),
            None,
            dir.path(),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("ZEROFLOW_SECURITY_MODE"));

        let err2 = resolve_policy_with_inputs(
            None,
            false,
            None,
            Some(OsStr::new("invalid")),
            dir.path(),
            None,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("ZPF_SECURITY_MODE"));

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = OsStr::from_bytes(&[0x66, 0x6f, 0x80]);
            let err3 = resolve_policy_with_inputs(
                None,
                false,
                Some(bad),
                None,
                dir.path(),
                None,
            )
            .unwrap_err();
            assert!(err3.to_string().contains("UTF-8"));
        }
    }

    #[test]
    fn dual_env_vars_take_stricter_mode() {
        let dir = tempdir().expect("创建临时目录失败");
        let res = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new("permissive")),
            Some(OsStr::new("strict")),
            dir.path(),
            None,
        )
        .expect("双环境变量应取更严格模式");

        assert_eq!(res.policy.mode, SecurityMode::Strict);
        assert!(res.locked_by_policy);
        assert!(res
            .lock_reason
            .as_deref()
            .is_some_and(|s| s.contains("ZPF_SECURITY_MODE")));
    }

    #[test]
    fn env_stricter_than_user_request_sets_locked() {
        let dir = tempdir().expect("创建临时目录失败");
        let user_path = dir.path().join("custom-user-policy.toml");
        fs::write(&user_path, r#"mode = "dev""#).expect("写入用户策略失败");

        let res = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new("permissive")),
            None,
            dir.path(),
            Some(&user_path),
        )
        .expect("环境变量高于用户请求应成功钳制");

        assert_eq!(res.policy.mode, SecurityMode::Permissive);
        assert!(res.locked_by_policy);
        assert!(res.lock_reason.is_some());
        assert!(!res.warnings.is_empty());
    }

    #[test]
    fn explicit_missing_system_policy_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let missing = dir.path().join("missing-explicit-system.toml");
        let err = resolve_policy_with_inputs(
            Some(&missing),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .unwrap_err();

        assert!(err.to_string().contains("不存在"));
    }

    #[test]
    fn system_policy_symlink_fails_closed() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = tempdir().expect("创建临时目录失败");
            let real = dir.path().join("real.toml");
            fs::write(&real, r#"mode = "permissive""#).expect("写入真实策略失败");
            let link = dir.path().join("link.toml");
            symlink(&real, &link).expect("创建符号链接失败");

            let err = resolve_policy_with_inputs(
                Some(&link),
                false,
                None,
                None,
                dir.path(),
                None,
            )
            .unwrap_err();
            assert!(err.to_string().contains("符号链接"));
        }
    }

    #[test]
    fn bad_user_policy_toml_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let user_path = dir.path().join("policy.toml");
        fs::write(&user_path, "mode = \"not_a_mode\"").expect("写入坏策略失败");

        let err = resolve_policy_with_inputs(None, false, None, None, dir.path(), None)
            .unwrap_err();
        assert!(err.to_string().contains("解析"));
    }

    #[test]
    fn status_dto_serializes_all_required_fields() {
        let dir = tempdir().expect("创建临时目录失败");
        let sys_path = dir.path().join("sys.toml");
        fs::write(
            &sys_path,
            r#"
                mode = "strict"
                require_auditor = true
                allowed_sources = ["zpk+https://plugins.corp.internal/"]
            "#,
        )
        .expect("写入系统策略失败");
        let user_path = dir.path().join("policy.toml");
        fs::write(&user_path, r#"mode = "permissive""#).expect("写入用户策略失败");

        let res = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .expect("解析应成功");

        let dto = res.status();
        let val = serde_json::to_value(&dto).expect("序列化 SecurityPolicyStatus 失败");
        let obj = val.as_object().expect("DTO 应序列化为 JSON 对象");

        assert_eq!(obj.get("mode").and_then(|v| v.as_str()), Some("strict"));
        assert_eq!(
            obj.get("locked_by_policy").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(obj.get("lock_reason").and_then(|v| v.as_str()).is_some());
        assert_eq!(
            obj.get("allowed_sources"),
            Some(&serde_json::json!(["zpk+https://plugins.corp.internal/"]))
        );
        assert_eq!(
            obj.get("require_locked").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            obj.get("require_auditor").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            obj.get("allow_unsigned_native").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert_eq!(
            obj.get("allow_cargo_source_build").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert_eq!(
            obj.get("npm_ignore_scripts").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(obj
            .get("warnings")
            .and_then(|v| v.as_array())
            .is_some_and(|w| !w.is_empty()));

        let roundtrip: SecurityPolicyStatus =
            serde_json::from_value(val).expect("反序列化 SecurityPolicyStatus 失败");
        assert_eq!(roundtrip, dto);
    }

    #[test]
    fn default_system_policy_path_matches_platform() {
        let path = default_system_policy_path();
        #[cfg(unix)]
        assert_eq!(path, PathBuf::from("/etc/zeroflow/policy.toml"));
        #[cfg(windows)]
        assert!(path.ends_with(r"ZeroFlow\policy.toml"));
    }

    #[test]
    fn system_strict_with_allowlist_is_preserved_when_env_also_strict() {
        let dir = tempdir().expect("创建临时目录失败");
        let sys_path = dir.path().join("sys.toml");
        fs::write(
            &sys_path,
            r#"
                mode = "strict"
                allowed_sources = ["npm+corp:https://npm.corp.internal/"]
            "#,
        )
        .expect("写入系统策略失败");

        let res = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            Some(OsStr::new("strict")),
            None,
            dir.path(),
            None,
        )
        .expect("系统 strict + env strict 应保留系统白名单");

        assert_eq!(res.policy.mode, SecurityMode::Strict);
        assert_eq!(
            res.policy.allowed_sources,
            vec!["npm+corp:https://npm.corp.internal/".to_string()]
        );
        assert!(res.locked_by_policy);
    }

    #[test]
    fn blank_env_values_are_treated_as_unset() {
        let dir = tempdir().expect("创建临时目录失败");
        let res = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new("   ")),
            Some(OsStr::new("")),
            dir.path(),
            None,
        )
        .expect("纯空白环境变量应视作未设置");

        assert_eq!(res.policy.mode, SecurityMode::Permissive);
        assert!(!res.locked_by_policy);
    }

    #[test]
    fn explicit_missing_user_policy_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let missing = dir.path().join("missing-user-policy.toml");
        let err = resolve_policy_with_inputs(
            None,
            false,
            None,
            None,
            dir.path(),
            Some(&missing),
        )
        .unwrap_err();
        assert!(err.to_string().contains("不存在"));
    }

    #[test]
    fn directory_as_policy_file_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let sub = dir.path().join("policy-dir");
        fs::create_dir(&sub).expect("创建目录失败");

        let sys_err = resolve_policy_with_inputs(
            Some(&sub),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .unwrap_err();
        assert!(sys_err.to_string().contains("不是普通文件"));

        let user_err = resolve_policy_with_inputs(
            None,
            false,
            None,
            None,
            dir.path(),
            Some(&sub),
        )
        .unwrap_err();
        assert!(user_err.to_string().contains("不是普通文件"));
    }

    #[test]
    fn user_policy_symlink_fails_closed() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = tempdir().expect("创建临时目录失败");
            let real = dir.path().join("real-user.toml");
            fs::write(&real, r#"mode = "permissive""#).expect("写入真实用户策略失败");
            let link = dir.path().join("policy.toml");
            symlink(&real, &link).expect("创建符号链接失败");

            let err = resolve_policy_with_inputs(None, false, None, None, dir.path(), None)
                .unwrap_err();
            assert!(err.to_string().contains("符号链接"));
        }
    }

    #[test]
    fn corrupted_or_unknown_field_system_policy_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let sys_path = dir.path().join("bad-sys.toml");

        fs::write(&sys_path, "mode = [invalid").expect("写入损坏 TOML 失败");
        let err1 = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .unwrap_err();
        assert!(err1.to_string().contains("解析"));

        fs::write(
            &sys_path,
            r#"
                mode = "strict"
                unknown_option = true
            "#,
        )
        .expect("写入含未知字段 TOML 失败");
        let err2 = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            None,
            None,
            dir.path(),
            None,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("解析"));
    }

    #[test]
    fn env_strict_elevating_system_permissive_clears_allowlist_with_warning() {
        let dir = tempdir().expect("创建临时目录失败");
        let sys_path = dir.path().join("sys-perm.toml");
        fs::write(
            &sys_path,
            r#"
                mode = "permissive"
                allowed_sources = ["npm+corp:https://npm.corp.internal/"]
            "#,
        )
        .expect("写入系统 permissive 策略失败");

        let res = resolve_policy_with_inputs(
            Some(&sys_path),
            true,
            Some(OsStr::new("strict")),
            None,
            dir.path(),
            None,
        )
        .expect("环境变量 strict 提升系统 permissive 应成功");

        assert_eq!(res.policy.mode, SecurityMode::Strict);
        assert!(res.policy.allowed_sources.is_empty());
        assert!(res.locked_by_policy);
        assert!(res
            .warnings
            .iter()
            .any(|w| w.contains("allowed_sources") && w.contains("清空")));
    }

    #[test]
    fn env_permissive_without_system_policy_locks_upper_bound() {
        let dir = tempdir().expect("创建临时目录失败");
        let res = resolve_policy_with_inputs(
            None,
            false,
            Some(OsStr::new("permissive")),
            None,
            dir.path(),
            None,
        )
        .expect("ZEROFLOW_SECURITY_MODE=permissive 应成功");

        assert_eq!(res.policy.mode, SecurityMode::Permissive);
        assert!(res.locked_by_policy);
        assert!(res
            .lock_reason
            .as_deref()
            .is_some_and(|s| s.contains("ZEROFLOW_SECURITY_MODE") && s.contains("permissive")));
    }

    #[test]
    fn oversized_policy_file_fails_closed() {
        let dir = tempdir().expect("创建临时目录失败");
        let oversized = dir.path().join("policy.toml");
        let content = format!(
            "mode = \"permissive\"\n# {}\n",
            "a".repeat(MAX_POLICY_FILE_BYTES as usize + 64)
        );
        fs::write(&oversized, content).expect("写入超大策略文件失败");

        let err = resolve_policy_with_inputs(None, false, None, None, dir.path(), None)
            .unwrap_err();
        assert!(err.to_string().contains("上限") || err.to_string().contains("超过"));
    }
}
