//! ZeroFlow 内置交付件合规检查插件 (`zeroflow.checker/checker@1.0.0`)。
//! 负责校验 Markdown 模板完整性、`zeroflow-plan` 块语法、代码补丁隔离边界与硬编码密钥泄漏扫描。

use std::fs;
use std::path::Path;

use zf_contracts::plan::extract_plan_from_markdown;
use zf_contracts::zeroflow_checker::checker::{
    self, ArtifactKind, CheckFinding, CheckRequest, CheckResult, Checker, CheckerServer,
    Severity,
};
use zf_vault::template::validate_markdown_against_template;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

const SECRET_PREFIXES: &[(&str, &str)] = &[
    ("sk-", "疑似 OpenAI/Anthropic API 密钥前缀 (`sk-`)"),
    ("ghp_", "疑似 GitHub Personal Access Token (`ghp_`)"),
    ("AKIA", "疑似 AWS Access Key ID (`AKIA`)"),
    ("-----BEGIN RSA PRIVATE KEY-----", "检测到 RSA 私钥明文块"),
    ("-----BEGIN PRIVATE KEY-----", "检测到 PKCS#8 私钥明文块"),
    ("-----BEGIN OPENSSH PRIVATE KEY-----", "检测到 OpenSSH 私钥明文块"),
];

pub fn verify_request_sync(req: &CheckRequest) -> CheckResult {
    let mut findings = Vec::new();
    let file_path = Path::new(&req.file_path);

    if !file_path.is_file() {
        findings.push(CheckFinding {
            severity: Severity::Error,
            path: req.file_path.clone(),
            line: None,
            message: format!("交付件文件 `{}` 不存在或不可读", req.file_path),
        });
        return CheckResult {
            passed: false,
            findings,
        };
    }

    match req.kind {
        ArtifactKind::Markdown => {
            match fs::read_to_string(file_path) {
                Ok(text) => {
                    if text.trim().is_empty() {
                        findings.push(CheckFinding {
                            severity: Severity::Error,
                            path: req.file_path.clone(),
                            line: Some(1),
                            message: "Markdown 交付件内容为空".into(),
                        });
                    }
                    if let Some(tpl) = req.template_path.as_deref() {
                        match fs::read_to_string(tpl) {
                            Ok(tpl_raw) => {
                                if let Err(e) = validate_markdown_against_template(&text, &tpl_raw) {
                                    findings.push(CheckFinding {
                                        severity: Severity::Error,
                                        path: req.file_path.clone(),
                                        line: Some(1),
                                        message: format!("模板规范检查未通过: {e}"),
                                    });
                                }
                            }
                            Err(e) => {
                                findings.push(CheckFinding {
                                    severity: Severity::Warning,
                                    path: tpl.to_string(),
                                    line: None,
                                    message: format!("未能读取模板 `{tpl}`: {e}"),
                                });
                            }
                        }
                    }
                    if text.contains("```zeroflow-plan") {
                        if let Err(e) = extract_plan_from_markdown(&text) {
                            findings.push(CheckFinding {
                                severity: Severity::Error,
                                path: req.file_path.clone(),
                                line: None,
                                message: format!("`zeroflow-plan` 块校验失败: {e}"),
                            });
                        }
                    }
                    scan_secrets_in_text(&req.file_path, &text, false, &mut findings);
                }
                Err(e) => findings.push(CheckFinding {
                    severity: Severity::Error,
                    path: req.file_path.clone(),
                    line: None,
                    message: format!("Markdown 交付件非合法 UTF-8: {e}"),
                }),
            }
        }
        ArtifactKind::Code => {
            match fs::read_to_string(file_path) {
                Ok(diff_text) => {
                    for (idx, line) in diff_text.lines().enumerate() {
                        if line.starts_with("+++ b/.zeroflow/")
                            || line.starts_with("--- a/.zeroflow/")
                        {
                            findings.push(CheckFinding {
                                severity: Severity::Error,
                                path: req.file_path.clone(),
                                line: Some((idx + 1) as u32),
                                message: "代码交付件补丁禁止直接修改 `.zeroflow/` 受控目录".into(),
                            });
                        }
                    }
                    scan_secrets_in_text(&req.file_path, &diff_text, true, &mut findings);
                }
                Err(e) => findings.push(CheckFinding {
                    severity: Severity::Error,
                    path: req.file_path.clone(),
                    line: None,
                    message: format!("读取代码补丁失败: {e}"),
                }),
            }
        }
        ArtifactKind::Binary => {
            match fs::metadata(file_path) {
                Ok(meta) if meta.len() == 0 => findings.push(CheckFinding {
                    severity: Severity::Error,
                    path: req.file_path.clone(),
                    line: None,
                    message: "二进制交付件大小为 0 字节".into(),
                }),
                Ok(_) => {}
                Err(e) => findings.push(CheckFinding {
                    severity: Severity::Error,
                    path: req.file_path.clone(),
                    line: None,
                    message: format!("读取二进制文件元数据失败: {e}"),
                }),
            }
        }
    }

    let passed = !findings.iter().any(|f| f.severity == Severity::Error);
    CheckResult { passed, findings }
}

fn scan_secrets_in_text(
    path: &str,
    text: &str,
    only_added_diff_lines: bool,
    findings: &mut Vec<CheckFinding>,
) {
    for (idx, line) in text.lines().enumerate() {
        if only_added_diff_lines && (!line.starts_with('+') || line.starts_with("+++")) {
            continue;
        }
        for (pat, desc) in SECRET_PREFIXES {
            if let Some(pos) = line.find(pat) {
                // 跳过纯占位符/示例（仅当后面紧跟长度足够的 token 时才判定为硬编码秘钥）
                let rest = &line[pos + pat.len()..];
                let token_len = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .count();
                if pat.starts_with("-----BEGIN") || token_len >= 8 {
                    findings.push(CheckFinding {
                        severity: Severity::Error,
                        path: path.to_string(),
                        line: Some((idx + 1) as u32),
                        message: format!("安全红线：{desc}"),
                    });
                }
            }
        }
    }
}

struct BuiltinCheckerImpl;

#[zpf_sdk::async_trait]
impl Checker for BuiltinCheckerImpl {
    async fn verify(&self, req: CheckRequest) -> Result<WitResult<CheckResult, String>> {
        Ok(WitResult::Ok(verify_request_sync(&req)))
    }
}

pub struct BuiltinCheckerPlugin {
    server: CheckerServer<BuiltinCheckerImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for BuiltinCheckerPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        ctx.register(checker::INTERFACE, &checker::register_attributes())?;
        Ok(Self {
            server: checker::serve_checker(ctx, BuiltinCheckerImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checker_detects_secrets_and_accepts_clean_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let clean = dir.path().join("clean.md");
        fs::write(&clean, "# PRD\n\n## 背景\n一切正常。\n").unwrap();

        let ok_res = verify_request_sync(&CheckRequest {
            flow_id: "f1".into(),
            node_id: "clarify".into(),
            artifact_name: "prd".into(),
            kind: ArtifactKind::Markdown,
            file_path: clean.display().to_string(),
            template_path: None,
            config_json: "{}".into(),
        });
        assert!(ok_res.passed);
        assert!(ok_res.findings.is_empty());

        let leak = dir.path().join("leak.patch");
        fs::write(
            &leak,
            "diff --git a/src/cfg.rs b/src/cfg.rs\n+const KEY: &str = \"sk-1234567890abcdef\";\n",
        )
        .unwrap();
        let bad_res = verify_request_sync(&CheckRequest {
            flow_id: "f1".into(),
            node_id: "dev".into(),
            artifact_name: "code".into(),
            kind: ArtifactKind::Code,
            file_path: leak.display().to_string(),
            template_path: None,
            config_json: "{}".into(),
        });
        assert!(!bad_res.passed);
        assert_eq!(bad_res.findings[0].severity, Severity::Error);
    }
}
