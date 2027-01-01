# 变更日志

本文件记录 ZeroFlow 的全部重要版本变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.1.0] - 2027-01-01

### 新增
- **多智能体动态工作流引擎与编排工作台**：提供 Rust 核心编排引擎、Tauri v2 + React 19 桌面端工作台、`zf` CLI、宿主真相金库与工作区 `.zeroflow/` 只读镜像、审批中心与 Gerrit 风格产物评审台。
- **ZeroPluginFW 插件生态与多运行时适配**：内置 3 个核心静态插件、13 个随仓动态插件（覆盖多 AI Runtime、飞书通道、桌面通知与 Git/本地市场）及 `@zeroflow/plugin-sdk`。
- **桌面端 Modern UI 与三平台打包体系**：提供沉静纸页架构、多主题与亮/暗双模式支持，以及 Windows / macOS / Linux 三平台一键打包与 GitHub Actions 自动发布流水线。
- **统一版本号管理与发版闭环**：建立以根 `Cargo.toml` 为单一真相源的全仓版本同步/校验脚本 `scripts/version.mjs`、`CHANGELOG.md`、CI 版本一致性前置门禁与项目级发版 Skill（`version-release`）。

[Unreleased]: https://github.com/wkcs/ZeroFlow/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/wkcs/ZeroFlow/releases/tag/v0.1.0
