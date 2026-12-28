//! 基于临时 `GIT_INDEX_FILE` 的隐藏 Checkpoint Ref 捕获，绝不污染用户 `.git/index`。

use std::path::Path;

use thiserror::Error;

use crate::proc::hidden_command;

#[derive(Debug, Error)]
pub enum GitCaptureError {
    #[error("执行 git `{args}` 失败: {reason}")]
    Command { args: String, reason: String },
}

#[derive(Debug, Clone)]
pub struct CapturedCodePatch {
    pub ref_name: Option<String>,
    pub commit_oid: Option<String>,
    pub unified_diff: String,
    pub changed_files: Vec<String>,
}

pub fn is_git_repo(dir: &Path) -> bool {
    hidden_command("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// 在临时 `GIT_INDEX_FILE` 中捕获全部工作区变动并写入隐藏引用 `refs/zf/checkpoints/...`。
pub fn capture_git_checkpoint(
    repo_root: &Path,
    ref_path: &str,
    prev_checkpoint_ref: Option<&str>,
) -> Result<CapturedCodePatch, GitCaptureError> {
    let tmp_dir = std::env::temp_dir().join(format!(
        "zf-git-idx-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let tmp_index = tmp_dir.join("index");

    // 1. 解析基线提交（优先用上一版 checkpoint，其次 HEAD）
    let base_rev = if let Some(prev) = prev_checkpoint_ref {
        prev.to_string()
    } else if git_ok(repo_root, &["rev-parse", "--verify", "HEAD"]).is_ok() {
        "HEAD".to_string()
    } else {
        // 尚无提交的新仓库：使用 Git 空树 OID
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string()
    };

    // 2. 在临时索引中写入工作树快照
    let mut add_cmd = hidden_command("git");
    add_cmd
        .arg("-C")
        .arg(repo_root)
        .env("GIT_INDEX_FILE", &tmp_index)
        .args(["add", "-A", "--", ".", ":!.zeroflow"]);
    let add_out = add_cmd.output().map_err(|e| GitCaptureError::Command {
        args: "add -A".into(),
        reason: e.to_string(),
    })?;
    if !add_out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(GitCaptureError::Command {
            args: "add -A".into(),
            reason: String::from_utf8_lossy(&add_out.stderr).into_owned(),
        });
    }

    let mut tree_cmd = hidden_command("git");
    tree_cmd
        .arg("-C")
        .arg(repo_root)
        .env("GIT_INDEX_FILE", &tmp_index)
        .args(["write-tree"]);
    let tree_out = tree_cmd.output().map_err(|e| GitCaptureError::Command {
        args: "write-tree".into(),
        reason: e.to_string(),
    })?;
    let _ = std::fs::remove_dir_all(&tmp_dir);
    if !tree_out.status.success() {
        return Err(GitCaptureError::Command {
            args: "write-tree".into(),
            reason: String::from_utf8_lossy(&tree_out.stderr).into_owned(),
        });
    }
    let tree_oid = String::from_utf8_lossy(&tree_out.stdout).trim().to_string();

    // 3. 创建隐藏 commit 并更新隐藏 ref
    let mut commit_args = vec![
        "commit-tree",
        &tree_oid,
        "-m",
        "zeroflow checkpoint",
    ];
    let parent_oid = git_ok(repo_root, &["rev-parse", "--verify", &base_rev]).ok();
    if let Some(ref p) = parent_oid {
        commit_args.push("-p");
        commit_args.push(p.as_str());
    }
    let commit_oid = git_ok(repo_root, &commit_args)?;
    git_ok(repo_root, &["update-ref", ref_path, &commit_oid])?;

    // 4. 生成相对 base_rev 的 Unified Diff 与变更文件清单
    let diff = git_ok(repo_root, &["diff", "--no-color", &base_rev, &commit_oid])?;
    let files_raw = git_ok(repo_root, &["diff", "--name-only", &base_rev, &commit_oid])?;
    let changed_files: Vec<String> = files_raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    Ok(CapturedCodePatch {
        ref_name: Some(ref_path.to_string()),
        commit_oid: Some(commit_oid),
        unified_diff: diff,
        changed_files,
    })
}

fn git_ok(repo_root: &Path, args: &[&str]) -> Result<String, GitCaptureError> {
    let out = hidden_command("git")
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .output()
        .map_err(|e| GitCaptureError::Command {
            args: args.join(" "),
            reason: e.to_string(),
        })?;
    if !out.status.success() {
        return Err(GitCaptureError::Command {
            args: args.join(" "),
            reason: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}
