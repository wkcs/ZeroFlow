# ADR-005 `.zeroflow` 目录只读防护机制

- 状态：已决定
- 日期：2026-12-05
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：M1

## 背景
工作流的所有交付件、运行进度 `README.md` 与恢复指南 `RESUME.md` 均保存在 `$WORKSPACE/.zeroflow/`。规则明确规定 `.zeroflow` 对所有 AI 只读，只能通过 `zf` CLI 进行登记并由 CLI 完成版本管理与校验。

## 选项
- **选项 A：仅靠 System Prompt 约束**
  - 缺点：AI 经常在上下文变长后直接用文件编辑或 Shell 重定向写入 `.zeroflow`，极易损坏状态或绕过模板校验。
- **选项 B：CLI 直写文件 + Hook 拦截**
  - 缺点：如果 `zf` CLI 进程自身带写权限且可被 AI 在同一沙箱外自由调用或绕过，无法防住 Shell 命令旁路篡改。
- **选项 C：OS 只读沙箱/DACL + 本地 IPC 作用域令牌代理写入 + PreToolUse Hook + 宿主私有 BLAKE3 基线审计**
  - 优点：AI 子进程对 `.zeroflow/` 物理只读；`zf` CLI 仅作为无写权的本地 IPC 客户端，携带短生命周期 `ZF_RUN_TOKEN` 请求具备写权的 ZeroFlow Core Vault 校验并原子落盘；同时宿主在私有数据库保存 BLAKE3 基线防止任何旁路破坏。

## 判定标准
必须从系统权限与工具拦截两层面杜绝 AI 直接写入，并确保不同节点/Step 之间不能越权冒名登记交付件。

## 决策
选择 **选项 C**：三层纵深防护 + ZeroFlow Core Vault 代理写入模型。

## 理由
利用 `ZeroPluginFW` 已验证的三平台沙箱机制结合 UDS/Named Pipe 代理，可以在不增加用户手动操作负担的前提下，提供接近系统级的防篡改保证。

## 影响
- 受影响章节：[02-交付件系统与zeroflow空间规范](../design/02-交付件系统与zeroflow空间规范.md)、[05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。
