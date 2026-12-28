//! ZeroFlow Git Worktree 租约与隐藏 Checkpoint Ref 插件。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use zf_contracts::zeroflow_vcs::vcs::{
    self, CheckpointResult, Vcs, VcsServer, WorktreeLease, WorktreeLeaseResource, WorktreeSpec,
};
use zf_vault::{git_checkpoint::capture_git_checkpoint, proc::hidden_command};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

/// 递增租约代际，防止旧租约被丢弃时的 `on_release` 误删已被新租约接管的工作区。
static NEXT_WORKTREE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 当前各 Worktree 路径的最新租约代际（key 为规范化路径）。
fn active_worktree_generations() -> &'static Mutex<HashMap<String, u64>> {
    static ACTIVE: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn path_key(path: &Path) -> String {
    canonical_or_self(path).display().to_string()
}

fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn run_git(cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
    hidden_command("git").arg("-C").arg(cwd).args(args).output()
}

fn git_stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

/// 判断 `dir` 是否为属于 `repo_root` 的有效关联 Worktree（主工作区本身不算隔离 Worktree）。
fn is_valid_linked_worktree(repo_root: &Path, dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let dir_canon = canonical_or_self(dir);
    if dir_canon == canonical_or_self(repo_root) {
        return false;
    }
    let Ok(inside) = run_git(dir, &["rev-parse", "--is-inside-work-tree"]) else {
        return false;
    };
    if !inside.status.success() || git_stdout(&inside) != "true" {
        return false;
    }
    let Ok(top) = run_git(dir, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    if !top.status.success() {
        return false;
    }
    let top_path = PathBuf::from(git_stdout(&top));
    if canonical_or_self(&top_path) != dir_canon {
        return false;
    }
    let Ok(dir_common) = run_git(dir, &["rev-parse", "--git-common-dir"]) else {
        return false;
    };
    let Ok(repo_common) = run_git(repo_root, &["rev-parse", "--git-common-dir"]) else {
        return false;
    };
    if !dir_common.status.success() || !repo_common.status.success() {
        return false;
    }
    let resolve_common = |base: &Path, out: &Output| -> PathBuf {
        let raw = PathBuf::from(git_stdout(out));
        let full = if raw.is_absolute() { raw } else { base.join(raw) };
        canonical_or_self(&full)
    };
    resolve_common(dir, &dir_common) == resolve_common(repo_root, &repo_common)
}

fn current_branch(dir: &Path) -> Option<String> {
    let out = run_git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = git_stdout(&out);
    (!branch.is_empty()).then_some(branch)
}

fn branch_exists(repo_root: &Path, branch: &str) -> bool {
    let ref_name = format!("refs/heads/{branch}");
    run_git(repo_root, &["rev-parse", "--verify", "--quiet", &ref_name])
        .is_ok_and(|out| out.status.success())
}

/// 查找当前已登记且正在检出指定分支的 Worktree 路径。
fn registered_worktree_for_branch(repo_root: &Path, branch: &str) -> Option<PathBuf> {
    let out = run_git(repo_root, &["worktree", "list", "--porcelain"]).ok()?;
    if !out.status.success() {
        return None;
    }
    let expect_ref = format!("branch refs/heads/{branch}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut cur_path: Option<PathBuf> = None;
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            cur_path = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(rest.trim()));
        } else if line == expect_ref {
            if let Some(path) = cur_path.clone() {
                return Some(path);
            }
        }
    }
    None
}

fn is_empty_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false)
}

/// 确保有效 Worktree 检出期望任务分支：不重置已有提交，也不清理未提交改动。
fn ensure_worktree_branch(repo_root: &Path, dir: &Path, branch: &str) -> std::result::Result<(), String> {
    if current_branch(dir).as_deref() == Some(branch) {
        return Ok(());
    }
    let out = if branch_exists(repo_root, branch) {
        run_git(dir, &["checkout", branch])
    } else {
        run_git(dir, &["checkout", "-b", branch])
    }
    .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(git_stderr(&out))
    }
}

struct GitWorktreeLease {
    repo_root: PathBuf,
    worktree_dir: PathBuf,
    branch_name: String,
    generation: u64,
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
        let status_out = hidden_command("git")
            .arg("-C")
            .arg(&self.worktree_dir)
            .args(["status", "--porcelain"])
            .output()
            .map_err(|e| Error::internal(e.to_string()))?;
        let has_changes = String::from_utf8_lossy(&status_out.stdout)
            .lines()
            .any(|l| !l.trim().is_empty() && !l.contains(".zeroflow"));
        if has_changes {
            let _ = hidden_command("git")
                .arg("-C")
                .arg(&self.worktree_dir)
                .args(["add", "-A", "--", ".", ":!.zeroflow"])
                .output();
            let _ = hidden_command("git")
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

        let checkout = hidden_command("git")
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

        let merge = hidden_command("git")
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
            let _ = hidden_command("git")
                .arg("-C")
                .arg(&self.repo_root)
                .args(["merge", "--abort"])
                .output();
            return Ok(WitResult::Ok(false));
        }
        Ok(WitResult::Ok(true))
    }

    async fn on_release(&self) {
        let key = path_key(&self.worktree_dir);
        {
            let mut generations = active_worktree_generations().lock().unwrap();
            if let Some(latest) = generations.get(&key).copied() {
                if latest != self.generation {
                    // 同一路径已被更新租约接管，旧租约释放时不得删除新工作区
                    return;
                }
                generations.remove(&key);
            }
        }
        let _ = run_git(
            &self.repo_root,
            &[
                "worktree",
                "remove",
                "--force",
                &self.worktree_dir.display().to_string(),
            ],
        );
        let _ = run_git(&self.repo_root, &["worktree", "prune"]);
    }
}

struct GitVcsImpl;

#[zpf_sdk::async_trait]
impl Vcs for GitVcsImpl {
    async fn acquire_worktree(
        &self,
        spec: WorktreeSpec,
    ) -> Result<WitResult<WorktreeLease, String>> {
        let repo_root = PathBuf::from(&spec.repo_root);
        let branch_name = format!("zf/{}/{}", spec.flow_id, spec.task_key);
        let worktree_dir = PathBuf::from(&spec.target_dir);
        if let Some(parent) = worktree_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::internal(e.to_string()))?;
        }

        // 清理目录已不存在的失效 Worktree 登记，避免分支被幽灵登记占用
        let _ = run_git(&repo_root, &["worktree", "prune"]);

        let mut lease_dir = worktree_dir.clone();
        let mut attached_elsewhere = false;

        if worktree_dir.exists() {
            if !worktree_dir.is_dir() {
                return Ok(WitResult::Err(format!(
                    "目标 Worktree 路径 `{}` 已被文件占用，无法创建隔离工作区；请人工清理后重试",
                    worktree_dir.display()
                )));
            }
            if canonical_or_self(&worktree_dir) == canonical_or_self(&repo_root) {
                return Ok(WitResult::Err(format!(
                    "隔离 Worktree 目标路径 `{}` 与主工作区相同，已拒绝复用主工作区",
                    worktree_dir.display()
                )));
            }
            if is_valid_linked_worktree(&repo_root, &worktree_dir) {
                // 恢复场景：已有有效 Worktree 直接复用，保留未提交现场与既有分支提交
                if let Err(err) = ensure_worktree_branch(&repo_root, &worktree_dir, &branch_name) {
                    return Ok(WitResult::Err(format!(
                        "复用已有隔离 Worktree `{}` 失败（无法切换到分支 `{branch_name}`）: {err}",
                        worktree_dir.display()
                    )));
                }
            } else if is_empty_dir(&worktree_dir) {
                // 仅空目录可安全移除后重建；移除后再次 prune 清掉指向空目录的残余登记
                let _ = std::fs::remove_dir(&worktree_dir);
                let _ = run_git(&repo_root, &["worktree", "prune"]);
            } else {
                // 非空但非有效 Worktree：保留现场并明确报错，绝不自动删除用户内容
                return Ok(WitResult::Err(format!(
                    "目标 Worktree 目录 `{}` 已存在但不是有效的 Git Worktree（可能已损坏或残留其他文件）；为避免丢失现场未自动清理，请人工检查后移除该目录再重试",
                    worktree_dir.display()
                )));
            }
        }

        if !worktree_dir.exists() {
            // 目标目录缺失：若同一任务分支仍被其他有效 Worktree 检出，则直接附着复用（兼容历史路径变化）
            if let Some(existing) = registered_worktree_for_branch(&repo_root, &branch_name) {
                if canonical_or_self(&existing) != canonical_or_self(&repo_root)
                    && is_valid_linked_worktree(&repo_root, &existing)
                {
                    if let Err(err) = ensure_worktree_branch(&repo_root, &existing, &branch_name) {
                        return Ok(WitResult::Err(format!(
                            "附着已有隔离 Worktree `{}` 失败（无法切换到分支 `{branch_name}`）: {err}",
                            existing.display()
                        )));
                    }
                    lease_dir = existing;
                    attached_elsewhere = true;
                }
            }
        }

        if !worktree_dir.exists() && !attached_elsewhere {
            let dir_str = worktree_dir.display().to_string();
            // 分支已存在时直接检出以保留历史已提交快照；仅新建分支时才从 base_ref 切出
            let out = if branch_exists(&repo_root, &branch_name) {
                run_git(&repo_root, &["worktree", "add", &dir_str, &branch_name])
            } else {
                let base_ref = if spec.base_ref.trim().is_empty() {
                    "HEAD"
                } else {
                    spec.base_ref.trim()
                };
                run_git(
                    &repo_root,
                    &["worktree", "add", "-b", &branch_name, &dir_str, base_ref],
                )
            }
            .map_err(|e| Error::internal(e.to_string()))?;
            if !out.status.success() {
                return Ok(WitResult::Err(git_stderr(&out)));
            }
        }

        let generation = NEXT_WORKTREE_GENERATION.fetch_add(1, Ordering::Relaxed);
        active_worktree_generations()
            .lock()
            .unwrap()
            .insert(path_key(&lease_dir), generation);
        let lease = WorktreeLease::local(GitWorktreeLease {
            repo_root,
            worktree_dir: lease_dir,
            branch_name,
            generation,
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
