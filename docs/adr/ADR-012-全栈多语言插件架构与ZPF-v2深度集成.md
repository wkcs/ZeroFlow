# ADR-012 全栈多语言插件架构与 ZPF v2 深度集成

- 状态：已决定
- 日期：2026-12-31
- 决策方式：拍板
- 负责人：ZeroFlow 架构负责人
- 截止：v9.0

## 背景

ZeroFlow 当前底层能力插件基于 `ZeroPluginFW` (`zpf`) v1 接入，但受限于 `crates/zf-host/src/zpf_host.rs` 仅放行 `LoaderKind::Native` 以及 `zpf` v1 强依赖 `ed25519` 公钥、单一 `zpf.toml` 清单、封闭 `.zpk` 目录源与静态 WIT 契约，导致：
1. 插件实际上只能用 Rust 编写并编译为动态库，开发者门槛极高；
2. 仅支持本地目录安装，无法从 npm、Cargo（crates.io / 私有 Registry）或 GitHub 直接安装；
3. 宿主层被迫写入临时假 `zpf.toml`/`zpf.app.toml` 并注册假驱动插件 `zf.host.driver` 来桥接内核；
4. 缺少类似 DeepSeek Harness（`dsh` / Cordis）的工具动态注册、斜杠命令、生命周期中间件、插件设置表单与桌面端 UI 扩展插槽。

鉴于 `ZeroPluginFW` 本身也是 Zero 生态自研底座，架构上允许对其做彻底的 v2 重构，无需强行迁就 v1 不合理的历史包袱。

## 选项

| 选项 | 说明 | 优点 | 缺点 |
| --- | --- | --- | --- |
| A：维持 Rust-only ZPF v1 | 继续只允许动态库 `.dylib/.dll/.so` 和本地目录 | 零重构成本 | 生态封闭，难以支持社区扩展、UI 面板与 AI 现场创建插件 |
| B：抛弃 ZPF，改用纯 Node.js / Cordis 内核 | 直接照搬 DSH 体系，把插件层全迁到 Node.js | 社区 JS 插件门槛最低 | 丢失 Rust/Wasm/OS 沙箱混布、`own<T>` 句柄租约、`origin` 防混淆代理与企业高合规能力，且难以直接承载 Cargo/Rust 生态 |
| C：演进 ZPF v2 + ZeroFlow v9 全栈融合架构 | 扩展并重构 ZPF 为 v2（多源身份、strict/permissive/dev、三轨清单、EffectScope、EmbeddedKernel、zpf-installer），ZeroFlow 在其上开放全栈扩展点与 L1+L2 UI 插槽 | 兼得 ZPF 安全/多语言壁垒与 Cordis 级开放敏捷度，一次打通 npm / Cargo / GitHub / `.zpk` 四大生态 | 需两仓库协同分 4 阶段落地 |

## 判定标准

1. **生态与门槛**：社区可用免构建 TypeScript、Cargo crate（预编译优先）或 GitHub 仓库快速开发与一键安装插件。
2. **多 Runtime 复用红利**：插件贡献的自定义工具必须能够统一赋能 ZeroFlow 编排的全部底层 Runtime（而非绑定某单一 Agent Loop）。
3. **安全与合规底线**：必须同时满足个人社区场景的零门槛和政企场景的严格模式（Policy Ceiling 不可降级、禁止未签名 `native`、阻断隐式安装脚本与严格模式源码编译）。
4. **桌面端体验与安全隔离**：UI 扩展既要能定制交互面板，又不得破坏 ZeroFlow Modern UI 设计令牌体系或暴露 Tauri 特权命令。

## 决策

采用**选项 C**，核心架构决策如下：

1. **保留并重构 `ZeroPluginFW` 为 v2**：ZeroFlow 迁移至 ZPF v2 `EmbeddedKernel`，移除启动期临时假清单，保留静态 `zf.host.driver` 捕获宿主上下文，统一放开 `native`、`wasm`、`js`、`proc`、`exec` 五类加载器，同时继续保留 3 个静态核心必须插件（`zf.hook.builtin`、`zf.vcs.git`、`zf.checker.builtin`）不可卸载。
2. **接入双安全模式与四大包源**：默认以 `permissive` 运行，支持系统策略/环境变量单向锁定为 `strict`；接入 `zpf-installer` 原生支持 `npm:`、`cargo:`（含私有 Registry 与预编译优先）、`github:`、`zpk:`、`dir:`。
3. **自定义工具统一汇聚进受控 MCP**：插件通过 `tool` 扩展点注册的工具由 ZeroFlow 宿主自动聚合入内置受控 MCP Server 并透传给全部底层 Runtime，实现“写一次工具，全 Runtime 通用”；受控核心工具（`zeroflow-ui`）保持最高优先级不可覆盖。
4. **新增 `zeroflow:host@1.0.0` 与 5 大动态扩展点**：在保持既有 7 组基础设施契约兼容的基础上，开放隔离 KV、Vault 命名空间凭证、受限工作区只读、流状态查询、通知与可选 LLM 复用，以及 `tool`、`command`、`hook`、`workflow_node`、`settings`（含 `x-secret` 自动落 Vault）扩展点；`tool:before` 保持同步实时拦截与封闭决策。
5. **桌面端 L1 + L2 分层 UI 扩展**：首选 L1 声明式 UI（复用 `components/ui/`，使用设计令牌和结构化渲染）；自定义交互视图采用 L2 隔离 `iframe`（`zf-plugin://` 协议 + `sandbox="allow-scripts"` + `--zf-*` 主题同步 + 文档绑定端口与白名单 RPC）。
6. **保留 `.zfw` 与新增 `zf.bundle` 边界**：`.zfw` 继续专注领域工作流资产包；`zf.bundle` 负责聚合多语言插件、配置叠加层与关联 `.zfw` 资产。

## 理由

- 相对于抛弃 ZPF 改用纯 Node.js，ZPF v2 在安全隔离、多语言混布（特别是 Rust/Cargo 与 Wasm）和政企合规上具备不可替代的结构性优势。
- Tool 聚合进受控 MCP 使 ZeroFlow 在开放插件生态上甚至比单一 Runtime 的 Harness（如 DSH）具备更强的杠杆效应。
- L1 + L2 分层设计避免第三方插件污染桌面端主题样式或接触 Tauri 原生特权 API。

## 影响

- 新增设计规范：[16-v9-全栈开放插件框架与ZPF-v2融合架构](../design/16-v9-全栈开放插件框架与ZPF-v2融合架构.md)。
- 协同底座文档：`ZeroPluginFW/docs/design/11-v2-开放生态与双安全模式重构总设计.md`、`ZeroPluginFW/docs/adr/ADR-019`、`ADR-020`。
- 后续受影响模块：`crates/zf-host`、`crates/zf-contracts`、`contracts/zeroflow.wit`、`crates/zf-cli`、`crates/zf-workbench`、`crates/zf-orchestrator`、`apps/desktop/src-tauri`、`apps/desktop/src/views/PluginsView.tsx`。
- 可逆性：属于 v9.0 核心插件平台架构基线，按 Phase 1 ~ Phase 4 渐进演进，每阶段保持旧插件与核心流程向后兼容。
