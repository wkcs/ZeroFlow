//! ZeroFlow 本地工作流市场 ZPF 插件 (`zeroflow.market/registry-source@1.0.0`)。

use std::path::PathBuf;

use serde::Deserialize;
use zf_contracts::zeroflow_market::registry_source::{
    self, RegistrySource, RegistrySourceServer, WorkflowSummary,
};
use zf_market::LocalMarketCatalog;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

#[derive(Debug, Clone, Default, Deserialize)]
struct MarketConfig {
    #[serde(default)]
    catalog_dir: Option<String>,
}

struct LocalMarketImpl {
    catalog_dir: PathBuf,
}

#[zpf_sdk::async_trait]
impl RegistrySource for LocalMarketImpl {
    async fn search(&self, query: String) -> Result<WitResult<Vec<WorkflowSummary>, String>> {
        let cat = match LocalMarketCatalog::open(&self.catalog_dir) {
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
        let cat = match LocalMarketCatalog::open(&self.catalog_dir) {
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
        let cat = match LocalMarketCatalog::open(&self.catalog_dir) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e.to_string())),
        };
        match cat.publish_archive(&PathBuf::from(&zfw_archive_path)) {
            Ok(entry) => Ok(WitResult::Ok(format!("{}@{}", entry.id, entry.version))),
            Err(e) => Ok(WitResult::Err(e.to_string())),
        }
    }
}

pub struct LocalMarketPlugin {
    server: RegistrySourceServer<LocalMarketImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for LocalMarketPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let cfg: MarketConfig = if ctx.config().is_empty() {
            MarketConfig::default()
        } else {
            let text = std::str::from_utf8(ctx.config())
                .map_err(|e| Error::invalid_argument(format!("配置非 UTF-8: {e}")))?;
            toml::from_str(text)
                .map_err(|e| Error::invalid_argument(format!("解析市场配置失败: {e}")))?
        };
        let catalog_dir = cfg
            .catalog_dir
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("zeroflow-market"));

        let base = registry_source::register_attributes();
        let attrs = [base[0], base[1], ("source", "local")];
        ctx.register(registry_source::INTERFACE, &attrs)?;
        Ok(Self {
            server: registry_source::serve_registry_source(
                ctx,
                LocalMarketImpl { catalog_dir },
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
