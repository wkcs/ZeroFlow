# ADR-005 `.zeroflow` 交付金库防篡改与宿主真相隔离机制（2026-12 v3 修订）

- 状态：已修订（原决策 2026-12-05，v3 修订 2026-12-06）
- 日期：2026-12-06
- 决策方式：拍板 + 实测
- 负责人：ZeroFlow 架构组
- 截止：P0 / M1

## 背景
工作流的全部交付件版本、审计事件 `events.jsonl`、运行进度 `README.md` 与恢复指南 `RESUME.md` 均通过 `$WORKSPACE/.zeroflow/` 向人类和 AI 暴露。规则要求 `.zeroflow/` 对所有 AI 只读，所有状态变更与交付登记必须经由 `zf` CLI / `zeroflow-core` MCP 完成。

在早期实现与审计中发现，原方案存在三处严重工程落差：
1. 依赖文件只读标志位（`perms.set_readonly(true)`）无法抵御同一用户下的 Shell 改写，而在三平台对任意外部 Node/CLI 子进程强套 OS DACL/AppContainer 沙箱维护成本极高且极易破坏外部 CLI 自身登录态与缓存读取；
2. 原 ZPF `before_tool` Hook 仅在外部子进程退出后事后审计，无法在写入发生前阻断；
3. 原 `protect-zeroflow-dir` 基于整段参数 JSON 字符串子串匹配，导致普通业务代码只要正文提及 `.zeroflow` 就会被误杀，而用 `python -c` 等 Shell 命令又能轻松绕过。

## 选项
- **选项 A：继续在三平台折腾外部 CLI 的 OS AppContainer / Landlock 强沙箱**
  - 缺点：Claude Code / Codex / OpenCode 均需读取用户主目录认证凭据、临时缓存与语言工具链，强沙箱极易导致外部 CLI 自身崩溃，维护脆弱。
- **选项 B：仅靠 PreToolUse Hook 拦截**
  - 缺点：并非所有外部 Runtime 都支持原生 PreToolUse Hook（如部分 Tier 2 适配器），一旦绕过 Hook 直接修改工作区文件，真相源就会损坏。
- **选项 C（当前决策）：宿主数据目录真相金库 + 工作区 `.zeroflow/` 单向只读镜像 + `zf hook pre-tool` 精准实时拦截 + BLAKE3 完整性校验**
  - 优点：
    1. **架构级防破坏（真相隔离）**：SQLite WAL、不可变版本库 `.versions/`、`events.jsonl` 与 BLAKE3 基线全部**以宿主私有数据目录 `$ZF_HOME/vaults/<workspace-id>/<flow-id>/` 为唯一真相源**；工作区 `$WORKSPACE/.zeroflow/flows/<flow-id>/` 仅作为宿主单向物化的只读镜像视图（供人类阅读、IDE 预览、Git 查阅与 AI 只读召回）。即便某个无原生 Hook 的 Runtime 强行篡改了工作区 `.zeroflow/`，真相源依然毫发无损，宿主检测出哈希漂移后可告警并一键从真相库重建镜像。
    2. **零延迟原生实时拦截（`zf hook pre-tool`）**：由编译好的单文件 Rust 二进制 `zf hook pre-tool` 挂载到支持原生 Hook 的 Runtime（如 Claude Code `PreToolUse`），**仅校验目标文件路径字段（canonical 规范化后判定是否落入 `.zeroflow/`）与写命令目标**，彻底不扫描文件内容正文，根除误杀。
    3. **本地 IPC 作用域令牌代理写入**：所有合法登记与状态变更统一经绑定当前用户权限（Windows SID DACL / Unix `0600`）的本地 IPC + 作用域 `ZF_RUN_TOKEN` 提交 ZeroFlow Core，先原子落盘宿主真相库，再物化到工作区镜像。

## 判定标准
1. 无论底层 Runtime 是否支持原生 Hook，AI 均**无法破坏或伪造**工作流状态机、历史交付版本与审计事件；
2. 支持原生 Hook 的 Runtime 能在写入发生前毫秒级实时拦截并引导正确工具，且对正常代码编辑零误杀；
3. 零依赖、跨 Windows / macOS / Linux 稳定运行，不破坏外部 CLI 原生登录态。

## 决策
选择 **选项 C**：以**宿主数据目录真相金库 + 工作区 `.zeroflow/` 单向物化镜像**作为不依赖外部 Runtime 配合的底层硬防线，叠加 **`zf hook pre-tool` 原生实时拦截**与 **本地 IPC 作用域令牌 + BLAKE3 校验**。

## 理由
把“不可信任目录”降级为“单向物化视图”，从架构根源上消除了 AI 篡改工作区文件破坏状态机的可能性，比强行给外部第三方 CLI 套 OS 沙箱更稳健、更诚实、跨平台零坑。

## 影响
- 受影响章节：[00-总体架构与方案选型](../design/00-总体架构与方案选型.md)、[02-交付件系统与zeroflow空间规范](../design/02-交付件系统与zeroflow空间规范.md)、[05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。
