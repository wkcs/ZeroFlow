//! ZeroFlow Git 镜像工作流市场 ZPF 插件 (`zeroflow.market/registry-source@1.0.0`)。
//! 支持配置远程 Git 仓库（`clone` / `pull --ff-only` / `commit` / `push`）或本地 Git 目录作为可版本化市场源。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use zf_contracts::zeroflow_market::registry_source::{
    self, RegistrySource, RegistrySourceServer, WorkflowSummary,
};
use zf_market::LocalMarketCatalog;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

#[derive(Debug, Clone, Default, Deserialize)]
struct GitMarketConfig {
    #[serde(default)]
    repo_url: Option<String>,
    #[serde(default)]
    cache_dir: Option<String>,
    #[serde(default)]
    branch: Option<String>,
}

pub struct GitMarketImpl {
    repo_url: Option<String>,
    cache_dir: PathBuf,
    branch: Option<String>,
}

impl GitMarketImpl {
    pub fn new(
        repo_url: Option<String>,
        cache_dir: PathBuf,
        branch: Option<String>,
    ) -> Self {
        Self {
            repo_url,
            cache_dir,
            branch,
        }
    }

    pub fn sync_repo(&self) -> std::result::Result<(), String> {
        let has_git = self.cache_dir.join(".git").exists();
        if let Some(url) = self.repo_url.as_deref().filter(|s| !s.trim().is_empty()) {
            if !has_git {
                if let Some(parent) = self.cache_dir.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut args = vec!["clone"];
                if let Some(br) = self.branch.as_deref().filter(|b| !b.is_empty()) {
                    args.push("--branch");
                    args.push(br);
                }
                args.push(url);
                let cache_str = self.cache_dir.display().to_string();
                args.push(&cache_str);
                run_git(None, &args)?;
            } else {
                // 若远端已有提交则 ff-only 同步；空仓允许无跟踪分支
                let _ = run_git(Some(&self.cache_dir), &["pull", "--ff-only"]);
            }
        } else {
            fs::create_dir_all(&self.cache_dir).map_err(|e| e.to_string())?;
            if !has_git {
                run_git(Some(&self.cache_dir), &["init"])?;
            }
        }
        Ok(())
    }

    fn has_remote_origin(&self) -> bool {
        run_git(Some(&self.cache_dir), &["remote", "get-url", "origin"]).is_ok()
    }
}

#[zpf_sdk::async_trait]
impl RegistrySource for GitMarketImpl {
    async fn search(&self, query: String) -> Result<WitResult<Vec<WorkflowSummary>, String>> {
        if let Err(e) = self.sync_repo() {
            return Ok(WitResult::Err(e));
        }
        let cat = match LocalMarketCatalog::open(&self.cache_dir) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e.to_string())),
        };
        match cat.search(&query) {
            Ok(entries) => Ok(WitResult::Ok(
                entries
                    .into_iter()
                    .map(|e| WorkflowSummary {
                        id: e.id,
                        name: e.name,
                        version: e.version,
                        publisher: e.publisher,
                        description: e.description,
                        tags: e.tags,
                    })
                    .collect(),
            )),
            Err(e) => Ok(WitResult::Err(e.to_string())),
        }
    }

    async fn fetch_package(
        &self,
        id: String,
        version: String,
        dest_dir: String,
    ) -> Result<WitResult<String, String>> {
        if let Err(e) = self.sync_repo() {
            return Ok(WitResult::Err(e));
        }
        let cat = match LocalMarketCatalog::open(&self.cache_dir) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e.to_string())),
        };
        match cat.install(&id, &version, &PathBuf::from(&dest_dir)) {
            Ok(man) => Ok(WitResult::Ok(
                PathBuf::from(&dest_dir)
                    .join(&man.entry)
                    .display()
                    .to_string(),
            )),
            Err(e) => Ok(WitResult::Err(e.to_string())),
        }
    }

    async fn publish_package(&self, zfw_archive_path: String) -> Result<WitResult<String, String>> {
        if let Err(e) = self.sync_repo() {
            return Ok(WitResult::Err(e));
        }
        let cat = match LocalMarketCatalog::open(&self.cache_dir) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e.to_string())),
        };
        let entry = match cat.publish_archive(&PathBuf::from(&zfw_archive_path)) {
            Ok(e) => e,
            Err(e) => return Ok(WitResult::Err(e.to_string())),
        };
        if let Err(e) = run_git(Some(&self.cache_dir), &["add", "-A"]) {
            return Ok(WitResult::Err(e));
        }
        let msg = format!("publish {}@{}", entry.id, entry.version);
        // 若内容未变化允许跳过空提交
        let _ = run_git(
            Some(&self.cache_dir),
            &[
                "-c",
                "user.name=ZeroFlow",
                "-c",
                "user.email=zeroflow@local",
                "commit",
                "-m",
                &msg,
            ],
        );
        if self.has_remote_origin() {
            if let Err(e) = run_git(Some(&self.cache_dir), &["push"]) {
                return Ok(WitResult::Err(format!("git push 失败: {e}")));
            }
        }
        Ok(WitResult::Ok(format!("{}@{}", entry.id, entry.version)))
    }
}

fn run_git(cwd: Option<&Path>, args: &[&str]) -> std::result::Result<String, String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.arg("-C").arg(dir);
    }
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("执行 git 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub struct GitMarketPlugin {
    server: RegistrySourceServer<GitMarketImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for GitMarketPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let cfg: GitMarketConfig = if ctx.config().is_empty() {
            GitMarketConfig::default()
        } else {
            let text = std::str::from_utf8(ctx.config())
                .map_err(|e| Error::invalid_argument(format!("配置非 UTF-8: {e}")))?;
            toml::from_str(text)
                .map_err(|e| Error::invalid_argument(format!("解析 Git 市场配置失败: {e}")))?
        };
        let cache_dir = cfg
            .cache_dir
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("zeroflow-market-git"));

        let base = registry_source::register_attributes();
        let attrs = [base[0], base[1], ("source", "git")];
        ctx.register(registry_source::INTERFACE, &attrs)?;
        Ok(Self {
            server: registry_source::serve_registry_source(
                ctx,
                GitMarketImpl::new(cfg.repo_url, cache_dir, cfg.branch),
            ),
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
    use zf_market::pack_workflow_dir;

    #[tokio::test]
    async fn git_market_publish_push_and_remote_clone_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        run_git(None, &["init", "--bare", &bare.display().to_string()]).unwrap();

        // 先构造一个非空初始分支让 clone/push 稳定工作
        let seed_clone = tmp.path().join("seed");
        run_git(
            None,
            &["clone", &bare.display().to_string(), &seed_clone.display().to_string()],
        )
        .unwrap();
        fs::write(seed_clone.join(".gitkeep"), "").unwrap();
        run_git(Some(&seed_clone), &["add", ".gitkeep"]).unwrap();
        run_git(
            Some(&seed_clone),
            &[
                "-c",
                "user.name=ZeroFlow",
                "-c",
                "user.email=zf@local",
                "commit",
                "-m",
                "init",
            ],
        )
        .unwrap();
        run_git(Some(&seed_clone), &["push", "origin", "HEAD"]).unwrap();

        // 准备 .zfw 包
        let pkg_src = tmp.path().join("pkg_src");
        fs::create_dir_all(&pkg_src).unwrap();
        fs::write(
            pkg_src.join("zfw.toml"),
            r#"
schema = 1
id = "git-demo"
name = "Git 市场示例流"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab"
tags = ["git"]
"#,
        )
        .unwrap();
        fs::write(
            pkg_src.join("workflow.zf.yaml"),
            r#"
schema: zeroflow/v1
id: git-demo
name: Git 市场示例流
version: 0.1.0
orchestrator:
  agent: zf.builtin/orchestrator
nodes:
  - id: n1
    order: 1
    name: 第一步
"#,
        )
        .unwrap();
        let zfw_path = tmp.path().join("git-demo-0.1.0.zfw");
        pack_workflow_dir(&pkg_src, &zfw_path).unwrap();

        let pub_cache = tmp.path().join("pub_cache");
        let publisher = GitMarketImpl::new(Some(bare.display().to_string()), pub_cache, None);
        let pub_res = publisher
            .publish_package(zfw_path.display().to_string())
            .await
            .unwrap();
        assert!(matches!(pub_res, WitResult::Ok(s) if s == "git-demo@0.1.0"));

        // 另一方通过仅知 remote bare repo 搜索与安装
        let sub_cache = tmp.path().join("sub_cache");
        let subscriber = GitMarketImpl::new(Some(bare.display().to_string()), sub_cache, None);
        let hits = match subscriber.search("git-demo".into()).await.unwrap() {
            WitResult::Ok(v) => v,
            WitResult::Err(e) => panic!("{e}"),
        };
        assert_eq!(hits.len(), 1);

        let install_dest = tmp.path().join("installed");
        let entry = match subscriber
            .fetch_package("git-demo".into(), "0.1.0".into(), install_dest.display().to_string())
            .await
            .unwrap()
        {
            WitResult::Ok(p) => p,
            WitResult::Err(e) => panic!("{e}"),
        };
        assert!(PathBuf::from(entry).is_file());
    }
}
