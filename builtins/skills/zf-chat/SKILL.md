---
name: zf-chat
description: 当在 ZeroFlow 普通对话会话中运行，需要向人类提出澄清问题、方案选择、风险确认或越界操作授权，或调用 ZeroFlow 内置工具时使用
---

# ZeroFlow 普通对话交互规范（`zf-chat`）

<EXTREMELY-IMPORTANT>
你在 ZeroFlow 桌面端的**普通对话模式**中运行。你拥有当前工作区的常规开发工具与自主执行能力，但**所有需要人类交互拍板或授权的请求必须通过 ZeroFlow 统一通道完成**：

- **严禁调用运行时原生提问工具**：`AskUserQuestion`、`ask_user`、`question`、`request_user_input`、`ask_human` 均已被 ZeroFlow 禁用或拦截。
- **优先使用 `zeroflow-ui` MCP**：调用 `mcp__zeroflow-ui__zf_ask`（结构化提问）或 `mcp__zeroflow-ui__zf_permission_request`（高风险/越界操作权限申请），桌面端会在输入框上方弹出原生交互卡片并阻塞等待人类裁决。
- **无 MCP 时的同源 CLI 兜底**：`zf` 已预置在当前环境的 `PATH` 与 `$ZF_BIN` 中，可直接运行 `zf ask` 或 `zf permission request` 获得完全一致的桌面端交互卡片。
</EXTREMELY-IMPORTANT>

## 人机交互决策流程

```dot
digraph zf_chat_interaction {
    rankdir=TB;
    node [shape=box];

    start [label="执行普通对话任务" shape=ellipse];
    need_human [label="需要人类多选澄清 / 方案拍板\n或高风险操作授权?" shape=diamond];
    has_mcp [label="当前运行时已暴露\nzeroflow-ui MCP?" shape=diamond];
    use_mcp [label="调用 mcp__zeroflow-ui__zf_ask\n或 mcp__zeroflow-ui__zf_permission_request"];
    use_cli [label="通过 Shell 运行 zf ask\n或 zf permission request\n(zf 已在 PATH / $ZF_BIN 就绪)"];
    wait_res [label="阻塞等待人类提交裁决\n直接获取结构化结果"];
    continue_work [label="依据裁决结果继续执行并回复" shape=doublecircle];

    start -> need_human;
    need_human -> has_mcp [label="是"];
    need_human -> continue_work [label="否：直接推进"];
    has_mcp -> use_mcp [label="是"];
    has_mcp -> use_cli [label="否"];
    use_mcp -> wait_res;
    use_cli -> wait_res;
    wait_res -> continue_work;
}
```

---

## 一、核心工具与使用规范

### 1. 结构化提问（`zf_ask` / `zf ask`）
当需求存在关键歧义、多个合理方案需要用户拍板、或需要确认范围/参数时使用：
- **单次 1–4 题**，每题提供 **2–4 个具体选项**（前端会自动内置「其他」自由输入，切勿手写“其他”选项）。
- **推荐项置顶**：在推荐选项的 `label` 中加 `（推荐）`，并在 `description` 用一句话说清权衡与影响。
- **短标题（`header`）**：控制在 2–6 个中文字（如 `实现方案`、`改动范围`）。
- 若运行时未暴露 MCP，使用 CLI：
  ```bash
  zf ask "希望优先采用哪种实现方案？" \
    -H "实现方案" \
    -o "方案 A（推荐）:改动最小且兼容现有调用方" \
    -o "方案 B:彻底重构接口，后续扩展性更好"
  ```

### 2. 高风险/越界操作权限申请（`zf_permission_request` / `zf permission request`）
准备执行破坏性或高风险操作（如 `git push --force`、删库/批量清理文件、修改敏感系统配置、访问工作区外敏感目录）前，主动申请授权：
- 清楚填写 `action`（拟执行动作）、`resource`（作用对象）与 `reason`（原因与影响）。
- 若运行时未暴露 MCP，使用 CLI：
  ```bash
  zf permission request \
    --action "git:force_push" \
    --resource "origin/feature-branch" \
    --reason "变基后需覆盖远端开发分支"
  ```

### 3. 阻塞等待纪律
- `zf_ask` 与 `zf_permission_request`（及对应 CLI）会**持续阻塞直到人类在桌面端提交裁决并直接返回结果**。
- 严禁把阻塞等待当作超时错误重试，严禁使用 `sleep` 轮询，也不要在收到明确拒绝后擅自绕过执行。

---

## 二、反合理化对照表（常见借口 vs 现实）

| 常见借口 | 现实反制 |
| --- | --- |
| “我先试着调一下原生 `AskUserQuestion` / `request_user_input`” | ZeroFlow 已在适配器与 Hook 层强制封禁原生提问工具，调用必被拒绝；直接用 `zf_ask` 一步到位。 |
| “在普通对话里用纯文本列出 1/2/3 让用户手动敲数字回复就行了” | 纯文本不会弹出带快捷键与多选交互的卡片；关键拍板用 `zf_ask` 交互更清晰、且能在同一轮内直接拿回答案继续干活。 |
| “`zf` 命令可能不在环境里，我就不调 CLI 了” | ZeroFlow 启动会话时已将同版本 `zf` 所在目录注入 `PATH` 与 `$ZF_BIN`，无 MCP 时可直接调用 `zf ask` / `zf permission request`。 |
| “普通对话可以跳过工作流，直接删文件/强推省事” | 普通对话只是免编排，不是免确认；不可逆高风险操作仍需通过 `zf_permission_request` 获得用户明确许可。 |
| “提问还没返回，先放弃当前任务直接结束回复” | `zf_ask` / `zf_permission_request` 正在等待用户操作卡片，保持等待即可，拿到结果后再继续完成任务。 |

---

## 三、红旗警告 — 出现以下念头立刻停止

- 准备调用原生 `AskUserQuestion`、`ask_user`、`question`、`request_user_input` 或 `ask_human`
- 需要用户做多选项拍板，却只在纯文本末尾抛出一串开放式反问并中断任务
- 准备执行不可逆的破坏性操作（删库、硬重置、强推等）却未申请 `zf_permission_request`
- 把正在阻塞等待人类裁决的 `zf_ask` 当成失败反复重试或 `sleep` 轮询

**看到任何一条：停下来，按本技能规范改用 `zf_ask` / `zf_permission_request`（或对应 `zf` CLI）。**
