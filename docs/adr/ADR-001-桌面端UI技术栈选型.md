# ADR-001 桌面端 UI 技术栈选型

- 状态：已决定
- 日期：2026-12-05
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：M0

## 背景
ZeroFlow 桌面工作台既需要高性能的 Rust 核心（以零 FFI 成本直接嵌入 `ZeroPluginFW` 内核、SQLite WAL 事件引擎与本地子进程托管），又需要承载多工作空间看板、可缩放嵌套式图形化工作流编排画布（含动态容器钻取）以及类 Gerrit 的多版本 Diff/Markdown 行级批注评审台。

## 选项
- **选项 A：纯 Rust 核心底座 + Tauri v2 + React/TypeScript 前端**
  - 优点：可直接使用成熟的 XYFlow (React Flow) + ELK 分层布局、语法高亮 Diff 与富文本 Markdown 联动生态，图形化编排与 Gerrit 评审研发效率高；Rust 核心层依然保持 100% 原生并直接嵌入 `ZeroPluginFW`；Tauri IPC 不需要开放任何本地 TCP 端口。
  - 缺点：存在 WebView 内存占用（高于纯 GPUI），前后端需维护 Typed IPC 契约。
- **选项 B：纯 Rust + GPUI（参考 ZeroWork 的 `gpui-kit`）**
  - 优点：极致内存与 144 FPS 渲染性能。
  - 缺点：GPUI 缺乏成熟的可拖拽嵌套节点/连线 DAG 图形编排器与富文本/源码联动预览组件，需大量从零造轮子，大幅拖慢桌面交付节奏。

## 判定标准
在核心引擎与插件系统保持纯 Rust 与零端口面安全边界的前提下，优先保证图形化编排画布与 Gerrit 评审台的高交互品质与可维护交付周期。

## 决策
选择 **选项 A**：纯 Rust Core（Headless Engine + ZeroPluginFW）+ **Tauri v2 + React/TypeScript** 桌面前端。

## 理由
图形化 DAG 编排器与 Gerrit 风格行级批注是 ZeroFlow 区别于普通对话客户端的核心生产力界面，Tauri v2 既能让核心逻辑全部留在安全的 Rust 与 ZeroPluginFW 内核中，又能发挥前端生态在复杂交互画布与代码评审组件上的压倒性优势，并通过 120Hz 流合并泵规避 WebView 重绘抖动。

## 影响
- 受影响章节：[00-总体架构与方案选型](../design/00-总体架构与方案选型.md)、[08-工作台UI与工作流市场设计](../design/08-工作台UI与工作流市场设计.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。
- 后续工作：UI 与 Core 分层解耦，Core 保持完全 Headless，未来若有需要仍可平滑挂载其他客户端（如独立 TUI 或 GPUI 客户端）。
