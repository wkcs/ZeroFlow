# 会话诊断报告: <session-id>

Report path: $ZF_STAGE_DIR/diagnosing/<flow_id>/report.md (在 ZeroFlow 之外: ~/.superpowers/diagnosing-superpowers/<session-id>/report.md)
Written: <ISO timestamp>

## 1. 问题陈述（必填）

<从案例文件中复制。>

## 2. 分诊结论（必填）

<证据显示在所报告问题前后实际发生了什么。使用散文叙述，每项主张后必须附带 `path:line`。注明置信度：`high` / `medium` / `low`，以及需要什么证据才能提升置信度。不得包含任何关于 superpowers 应当做什么的陈述。>

## 3. 运行环境（必填）

- OS:
- Harness 与版本:
- 出现的模型:
- Superpowers 安装根目录 / 版本 / git sha:
- 读取或注入的技能文件（来自案例文件的 sha1 表格）:
- 其他插件、扩展、MCP 服务器:
- 存在的指令文件（仅列路径）:

将每项环境字段和技能观测记录标注为 `historical evidence`（历史证据）、`unverified snapshot`（未验证快照）、`current observation`（当前观测）或 `unknown`（未知），并记录其支撑证据位置。

## 4. 已检会话（必填）

| Role | Session id | Absolute path | Lines | Bytes |
|---|---|---|---|---|

Rejected candidates: <id — path — why>, or "none".

## 5. 时间线（必填）

每条人类输入的提示词占一行。`Events` 列记录调用的技能、派发的子智能体、上下文压缩、错误、恢复及中止事件。

| Turn | Line | Time | Request (one line) | Events |
|---|---|---|---|---|

## 6. 各维度发现（必填，每个维度一个小节）

每条发现格式如下：
```
- finding: <一句话说明>
  evidence: <path:line> — "<简短引文>"
  turns: <first>–<last>
  confidence: high | medium | low
```
某维度若无可报告内容，则填写 `none found — checked: <已检查的内容>`。

### 6.1 技能时间线（Skill timeline）
### 6.2 计划遵循（Plan adherence）
### 6.3 重复工作（Repeated work）
### 6.4 受阻卡顿（Stumbles）
### 6.5 质量证据（Quality evidence）
### 6.6 请求冲突（Request conflicts）
### 6.7 成本与耗时（Cost and time）
### 6.8 使用的其他插件与技能（Other plugins and skills used）

## 7. Superpowers 参与程度（必填）

not indicated | possible | likely

Evidence lines: <path:line list>. 本节仅陈述参与程度，不点名任何缺陷，也不提出任何修改建议。

## 8. 覆盖范围说明（必填）

- 未读取部分：<范围、文件及原因>
- 不可用的 harness 特性：<列表或 none>
- 读取时会话是否仍在进行中：yes/no
- 需人类搭档复核事项：<列表或 none>

## 9. 相似会话（仅在被要求时填写）

| Session id | Path | Date | Harness | Matched | Did not match |
|---|---|---|---|---|---|
