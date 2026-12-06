//! ZeroFlow Git Worktree 租约与隐藏 Checkpoint Ref 插件。

use std::path::PathBuf;
use std::process::Command;

use zf_contracts::zeroflow_vcs::vcs::{
    self, CheckpointResult, Vcs, VcsServer, WorktreeLease, WorktreeLeaseResource, WorktreeSpec,
};
use zf_vault::git_checkpoint::capture_git_checkpoint;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

struct GitWorktreeLease {
    repo_root: PathBuf,
    worktree_dir: PathBuf,
    branch_name: String,
}

#[zpf_sdk::async_trait]
impl WorktreeLeaseResource for GitWorktreeLease {
    async fn path(&self) -> Result<String> {
        Ok(self.worktree_dir.display().to_string())
    }

    async fn capture_checkpoint(
        &self,
        ref_path: String,
        base_ref: Option<String>,
    ) -> Result<WitResult<CheckpointResult, String>> {
        match capture_git_checkpoint(&self.worktree_dir, &ref_path, base_ref.as_deref()) {
            Ok(cap) => Ok(WitResult::Ok(CheckpointResult {
                ref_name: cap.ref_name.unwrap_or(ref_path),
                commit_oid: cap.commit_oid.unwrap_or_default(),
                unified_diff: cap.unified_diff,
                changed_files: cap.changed_files,
            })),
            Err(e) => Ok(WitResult::Err(e.to_string())),
        }
    }

    async fn merge_into(&self, target_branch: String) -> Result<WitResult<bool, String>> {
        // 仅在存在工作区变更时创建任务提交，避免无改动或无全局 git user 配置导致失败
        let status_out = Command::new("git")
            .arg("-C")
            .arg(&self.worktree_dir)
            .args(["status", "--porcelain"])
            .output()
            .map_err(|e| Error::internal(e.to_string()))?;
        let has_changes = String::from_utf8_lossy(&status_out.stdout)
            .lines()
            .any(|l| !l.trim().is_empty() && !l.contains(".zeroflow"));
        if has_changes {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.worktree_dir)
                .args(["add", "-A", "--", ".", ":!.zeroflow"])
                .output();
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.worktree_dir)
                .args([
                    "-c",
                    "user.name=ZeroFlow",
                    "-c",
                    "user.email=zeroflow@local",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "zeroflow worktree task snapshot",
                ])
                .output();
        }

        let checkout = Command::new("git")
            .arg("-C")
            .arg(&self.repo_root)
            .args(["checkout", &target_branch])
            .output()
            .map_err(|e| Error::internal(e.to_string()))?;
        if !checkout.status.success() {
            return Ok(WitResult::Err(
                String::from_utf8_lossy(&checkout.stderr).into_owned(),
            ));
        }

        let merge = Command::new("git")
            .arg("-C")
            .arg(&self.repo_root)
            .args([
                "-c",
                "user.name=ZeroFlow",
                "-c",
                "user.email=zeroflow@local",
                "merge",
                "--no-ff",
                "--no-gpg-sign",
                "-m",
                &format!("Merge zeroflow task branch {}", self.branch_name),
                &self.branch_name,
            ])
            .output()
            .map_err(|e| Error::internal(e.to_string()))?;
        if !merge.status.success() {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.repo_root)
                .args(["merge", "--abort"])
                .output();
            return Ok(WitResult::Ok(false));
        }
        Ok(WitResult::Ok(true))
    }

    async fn on_release(&self) {
        let _ = Command::new("git")
            .arg("-C")
            .arg(&self.repo_root)
            .args(["worktree", "remove", "--force"])
            .arg(&self.worktree_dir)
            .output();
    }
}

struct GitVcsImpl;

#[zpf_sdk::async_trait]
impl Vcs for GitVcsImpl {
    async fn acquire_worktree(
        &self,
        spec: WorktreeSpec,
    ) -> Result<WitResult<WorktreeLease, String>> {
        let branch_name = format!("zf/{}/{}", spec.flow_id, spec.task_key);
        let worktree_dir = PathBuf::from(&spec.target_dir);
        if let Some(parent) = worktree_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(&spec.repo_root)
            .args([
                "worktree",
                "add",
                "-B",
                &branch_name,
                &worktree_dir.display().to_string(),
                &spec.base_ref,
            ])
            .output()
            .map_err(|e| Error::internal(e.to_string()))?;
        if !out.status.success() {
            return Ok(WitResult::Err(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        let lease = WorktreeLease::local(GitWorktreeLease {
            repo_root: PathBuf::from(spec.repo_root),
            worktree_dir,
            branch_name,
        });
        Ok(WitResult::Ok(lease))
    }

    async fn capture_direct(
        &self,
        repo_root: String,
        ref_path: String,
        base_ref: Option<String>,
    ) -> Result<WitResult<CheckpointResult, String>> {
        match capture_git_checkpoint(&PathBuf::from(repo_root), &ref_path, base_ref.as_deref()) {
            Ok(cap) => Ok(WitResult::Ok(CheckpointResult {
                ref_name: cap.ref_name.unwrap_or(ref_path),
                commit_oid: cap.commit_oid.unwrap_or_default(),
                unified_diff: cap.unified_diff,
                changed_files: cap.changed_files,
            })),
            Err(e) => Ok(WitResult::Err(e.to_string())),
        }
    }
}

pub struct GitVcsPlugin {
    server: VcsServer<GitVcsImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for GitVcsPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        ctx.register(vcs::INTERFACE, &vcs::register_attributes())?;
        Ok(Self {
            server: vcs::serve_vcs(ctx, GitVcsImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}
