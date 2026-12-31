use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use clap::ValueEnum;

pub mod bot_cli;
pub mod hook;
pub mod mcp;
pub mod wf;

/// 全局输出格式（默认 json 便于机器与 AI 解析，text 便于人类阅读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliOutputFormat {
    Json,
    Text,
}

/// 经规范化拆解后的 `zf plugin cmd` 入参结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedPluginCmdInput {
    pub args: Vec<String>,
    pub plugins_dir: Option<PathBuf>,
    pub flow_id: Option<String>,
    pub workspace_id: Option<String>,
    pub output_format: CliOutputFormat,
}

/// 解析 `--format` / `-f` / `--output` 的取值。
pub fn parse_cli_output_format_value(raw: &str) -> Result<CliOutputFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "json" => Ok(CliOutputFormat::Json),
        "text" => Ok(CliOutputFormat::Text),
        other => bail!("未知的输出格式 `{other}`（仅支持 json 或 text）"),
    }
}

/// 从 `trailing_var_arg` 捕获的原始参数中提取 `--` 之前的已知 CLI 选项。
///
/// 约定：
/// - 仅扫描位于 `--` 之前的 `raw_args[..scan_end]`，`--` 之后的全部参数原样透传给插件；
/// - 若已知选项（`--format`/`-f`/`--output`/`--plugins-dir`/`--flow-id`/`--workspace-id`）
///   位于 `--` 之前末尾缺少参数值或 `=` 后为空，返回明确中文错误，绝不静默透传；
/// - 重复出现的已知选项统一采用后者覆盖前者（last-wins），保证前置与后置语义完全对称。
pub fn normalize_plugin_cmd_args_with_after_dd(
    raw_args: &[String],
    after_dd_len: usize,
    explicit_plugins_dir: &Option<PathBuf>,
    explicit_flow_id: &Option<String>,
    explicit_workspace_id: &Option<String>,
    initial_format: CliOutputFormat,
) -> Result<NormalizedPluginCmdInput> {
    let scan_end = raw_args.len().saturating_sub(after_dd_len);

    let mut clean_args = Vec::with_capacity(raw_args.len());
    let mut plugins_dir = explicit_plugins_dir.clone();
    let mut flow_id = explicit_flow_id.clone();
    let mut workspace_id = explicit_workspace_id.clone();
    let mut output_format = initial_format;

    let mut i = 0;
    while i < scan_end {
        let token = &raw_args[i];
        if let Some(val) = token.strip_prefix("--plugins-dir=") {
            if val.trim().is_empty() {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            plugins_dir = Some(PathBuf::from(val));
            i += 1;
            continue;
        }
        if token == "--plugins-dir" {
            if i + 1 >= scan_end {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--plugins-dir` 缺少参数值");
            }
            plugins_dir = Some(PathBuf::from(val));
            i += 2;
            continue;
        }
        if let Some(val) = token.strip_prefix("--flow-id=") {
            if val.trim().is_empty() {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            flow_id = Some(val.to_string());
            i += 1;
            continue;
        }
        if token == "--flow-id" {
            if i + 1 >= scan_end {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--flow-id` 缺少参数值");
            }
            flow_id = Some(val.clone());
            i += 2;
            continue;
        }
        if let Some(val) = token.strip_prefix("--workspace-id=") {
            if val.trim().is_empty() {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            workspace_id = Some(val.to_string());
            i += 1;
            continue;
        }
        if token == "--workspace-id" {
            if i + 1 >= scan_end {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `--workspace-id` 缺少参数值");
            }
            workspace_id = Some(val.clone());
            i += 2;
            continue;
        }
        if let Some((flag_name, val)) = token
            .strip_prefix("--format=")
            .map(|v| ("--format", v))
            .or_else(|| token.strip_prefix("-f=").map(|v| ("-f", v)))
            .or_else(|| token.strip_prefix("--output=").map(|v| ("--output", v)))
        {
            if val.trim().is_empty() {
                bail!("选项 `{flag_name}` 缺少参数值");
            }
            output_format = parse_cli_output_format_value(val)?;
            i += 1;
            continue;
        }
        if token == "--format" || token == "-f" || token == "--output" {
            if i + 1 >= scan_end {
                bail!("选项 `{token}` 缺少参数值");
            }
            let val = &raw_args[i + 1];
            if val.trim().is_empty() {
                bail!("选项 `{token}` 缺少参数值");
            }
            output_format = parse_cli_output_format_value(val)?;
            i += 2;
            continue;
        }
        clean_args.push(token.clone());
        i += 1;
    }
    clean_args.extend_from_slice(&raw_args[scan_end..]);

    Ok(NormalizedPluginCmdInput {
        args: clean_args,
        plugins_dir,
        flow_id,
        workspace_id,
        output_format,
    })
}

/// 结合进程 `std::env::args()` 计算 `--` 边界并规范化 `zf plugin cmd` 入参。
pub fn normalize_plugin_cmd_args(
    raw_args: &[String],
    explicit_plugins_dir: &Option<PathBuf>,
    explicit_flow_id: &Option<String>,
    explicit_workspace_id: &Option<String>,
    initial_format: CliOutputFormat,
) -> Result<NormalizedPluginCmdInput> {
    let argv: Vec<String> = std::env::args().collect();
    let after_dd_len = argv
        .iter()
        .position(|a| a == "--")
        .map(|idx| argv.len().saturating_sub(idx + 1))
        .unwrap_or(0);
    normalize_plugin_cmd_args_with_after_dd(
        raw_args,
        after_dd_len,
        explicit_plugins_dir,
        explicit_flow_id,
        explicit_workspace_id,
        initial_format,
    )
}

/// 检测目录是否真实可写（创建并立即删除探针文件），仅用于非只读命令的密钥库落盘判定。
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(
        ".zf-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// `zf plugin` CLI 挂载 `Store` 与 `SecretVault` 的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCliStoragePaths {
    pub db_path: PathBuf,
    pub secrets_dir: PathBuf,
}

/// 按命令读写语义解析 `zf plugin` CLI 的 `Store` 与 `SecretVault` 路径：
/// - 只读子命令（`list`/`ext`/`mode`/`verify-lock`）绝不在上层目录创建 `secrets/` 或写入探测文件：
///   仅当 `parent/desktop.db` 或 `parent/secrets` 已存在时只读复用，否则回落到随进程清理的 `rt_tmp`；
/// - 写/执行子命令（如 `cmd`/`add` 等）：若 `parent/secrets` 已存在且可写则复用；否则仅当
///   `parent/desktop.db` 已存在（确为真实 `$ZEROFLOW_HOME`）时按需创建 `parent/secrets`；
///   其余情形统一回落至 `rt_tmp`，保持 `Store` 与 `SecretVault` 生命周期一致。
pub fn resolve_plugin_cli_storage_paths(
    plugins_dir: &Path,
    rt_tmp: &Path,
    readonly: bool,
) -> PluginCliStoragePaths {
    let parent_dir = plugins_dir.parent().filter(|p| !p.as_os_str().is_empty());
    let existing_parent_db = parent_dir
        .map(|p| p.join("desktop.db"))
        .filter(|p| p.is_file());
    let existing_parent_secrets = parent_dir
        .map(|p| p.join("secrets"))
        .filter(|p| p.is_dir());

    let db_path = existing_parent_db
        .clone()
        .unwrap_or_else(|| rt_tmp.join("cli-plugin.db"));

    let secrets_dir = if readonly {
        existing_parent_secrets.unwrap_or_else(|| rt_tmp.join("secrets"))
    } else if let Some(existing_dir) = existing_parent_secrets {
        if is_dir_writable(&existing_dir) {
            existing_dir
        } else {
            let fallback = rt_tmp.join("secrets");
            let _ = std::fs::create_dir_all(&fallback);
            fallback
        }
    } else if existing_parent_db.is_some() {
        parent_dir
            .map(|p| p.join("secrets"))
            .filter(|dir| std::fs::create_dir_all(dir).is_ok() && is_dir_writable(dir))
            .unwrap_or_else(|| {
                let fallback = rt_tmp.join("secrets");
                let _ = std::fs::create_dir_all(&fallback);
                fallback
            })
    } else {
        let fallback = rt_tmp.join("secrets");
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    };

    PluginCliStoragePaths {
        db_path,
        secrets_dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_plugin_cmd_args_errors_when_known_option_missing_value_before_double_dash() {
        for flag in [
            "--format",
            "-f",
            "--output",
            "--plugins-dir",
            "--flow-id",
            "--workspace-id",
        ] {
            let trailing = vec!["world".to_string(), flag.to_string()];
            let err = normalize_plugin_cmd_args_with_after_dd(
                &trailing,
                0,
                &None,
                &None,
                &None,
                CliOutputFormat::Text,
            )
            .expect_err(&format!("选项 `{flag}` 位于末尾缺值时必须报错"));
            assert!(
                err.to_string().contains("缺少参数值"),
                "选项 `{flag}` 错误信息不符预期: {err}"
            );

            let empty_eq = vec!["world".to_string(), format!("{flag}=")];
            let eq_err = normalize_plugin_cmd_args_with_after_dd(
                &empty_eq,
                0,
                &None,
                &None,
                &None,
                CliOutputFormat::Text,
            )
            .expect_err(&format!("选项 `{flag}=` 值为空时必须报错"));
            assert!(
                eq_err.to_string().contains("缺少参数值"),
                "选项 `{flag}=` 错误信息不符预期: {eq_err}"
            );
        }
    }

    #[test]
    fn normalize_plugin_cmd_args_preserves_tokens_after_double_dash() {
        let raw = vec![
            "world".to_string(),
            "--format".to_string(),
            "json".to_string(),
            "--format".to_string(),
            "-f".to_string(),
            "--plugins-dir".to_string(),
        ];
        // 后 3 个 token 位于 `--` 之后，必须原样透传给插件
        let parsed = normalize_plugin_cmd_args_with_after_dd(
            &raw,
            3,
            &None,
            &None,
            &None,
            CliOutputFormat::Text,
        )
        .expect("`--` 之后的选项类参数应原样透传而不报错");
        assert_eq!(parsed.output_format, CliOutputFormat::Json);
        assert_eq!(
            parsed.args,
            vec![
                "world".to_string(),
                "--format".to_string(),
                "-f".to_string(),
                "--plugins-dir".to_string()
            ]
        );
    }

    #[test]
    fn normalize_plugin_cmd_args_overwrites_repeated_options_symmetrically() {
        let raw = vec![
            "hello".to_string(),
            "--plugins-dir".to_string(),
            "/tmp/p2".to_string(),
            "--plugins-dir=/tmp/p3".to_string(),
            "--flow-id".to_string(),
            "flow-2".to_string(),
            "--workspace-id".to_string(),
            "ws-2".to_string(),
            "-f".to_string(),
            "json".to_string(),
            "--format=text".to_string(),
        ];
        let parsed = normalize_plugin_cmd_args_with_after_dd(
            &raw,
            0,
            &Some(PathBuf::from("/tmp/p1")),
            &Some("flow-1".to_string()),
            &Some("ws-1".to_string()),
            CliOutputFormat::Json,
        )
        .expect("重复选项应按 last-wins 对称覆盖");
        assert_eq!(parsed.args, vec!["hello".to_string()]);
        assert_eq!(parsed.plugins_dir, Some(PathBuf::from("/tmp/p3")));
        assert_eq!(parsed.flow_id.as_deref(), Some("flow-2"));
        assert_eq!(parsed.workspace_id.as_deref(), Some("ws-2"));
        assert_eq!(parsed.output_format, CliOutputFormat::Text);
    }

    #[test]
    fn resolve_plugin_cli_storage_paths_avoids_parent_secrets_side_effects() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins_dir = tmp.path().join("plugins");
        let rt_tmp = tmp.path().join("rt_tmp");
        std::fs::create_dir_all(&plugins_dir).unwrap();
        std::fs::create_dir_all(&rt_tmp).unwrap();

        // 1. 只读命令在独立临时目录（无 desktop.db / 无 secrets/）下绝不创建 parent/secrets
        let ro_paths = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_paths.db_path, rt_tmp.join("cli-plugin.db"));
        assert_eq!(ro_paths.secrets_dir, rt_tmp.join("secrets"));
        assert!(
            !tmp.path().join("secrets").exists(),
            "只读命令绝不能在上层目录创建 secrets/"
        );

        // 2. 写/执行命令在无 desktop.db 且无既有 secrets/ 时统一落 rt_tmp，不污染上层目录
        let rw_isolated = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, false);
        assert_eq!(rw_isolated.db_path, rt_tmp.join("cli-plugin.db"));
        assert_eq!(rw_isolated.secrets_dir, rt_tmp.join("secrets"));
        assert!(!tmp.path().join("secrets").exists());

        // 3. 当存在真实 desktop.db 时：只读命令仍不创建 secrets/；写命令按需创建 parent/secrets
        std::fs::write(tmp.path().join("desktop.db"), b"").unwrap();
        let ro_with_db = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_with_db.db_path, tmp.path().join("desktop.db"));
        assert_eq!(ro_with_db.secrets_dir, rt_tmp.join("secrets"));
        assert!(
            !tmp.path().join("secrets").exists(),
            "即使存在 desktop.db，只读命令也不应主动创建空的 secrets/"
        );

        let rw_with_db = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, false);
        assert_eq!(rw_with_db.db_path, tmp.path().join("desktop.db"));
        assert_eq!(rw_with_db.secrets_dir, tmp.path().join("secrets"));
        assert!(tmp.path().join("secrets").is_dir());

        // 4. 当 parent/secrets 已存在时，只读命令直接复用之
        let ro_reused = resolve_plugin_cli_storage_paths(&plugins_dir, &rt_tmp, true);
        assert_eq!(ro_reused.secrets_dir, tmp.path().join("secrets"));
    }
}
