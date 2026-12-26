# Case: <session-id>

Workspace: $ZF_STAGE_DIR/diagnosing/<flow_id>/ (在 ZeroFlow 之外: ~/.superpowers/diagnosing-superpowers/<session-id>/)
Created: <ISO timestamp>

## 问题陈述（已与人类搭档确认一致）

<一段话。写明涉及的会话、轮次范围（如已知）、预期行为、实际发生的情况，以及搭档关注的可观测指标：墙钟耗时、token 消耗、重复操作或某个具体的意外操作。>

Goal is a superpowers bug report: yes | no

## 会话列表

| Role | Session id | Absolute path | Lines | Bytes | Longest line (bytes) | First prompt (first 120 chars) | First timestamp |
|---|---|---|---|---|---|---|---|
| main | | | | | | | |
| subagent | | | | | | | |

Rejected candidates: <id — path — why rejected>, or "none".

Session still running at read time: yes | no (mtime <ISO>, lines <N>)

## 环境

- OS: <name and version>
- Harness: <name> <version>
- Models seen: <model id — where (main / subagent id)>
- Superpowers install root: <path>; version <x.y.z>; git sha <sha or "not a checkout">
- 会话期间读取或注入的技能文件：

| Skill / source path | sha1 or unavailable | Provenance | Supporting location |
|---|---|---|---|

将环境与技能观测记录标注为 `historical evidence`（历史证据）、`unverified snapshot`（未验证快照）、`current observation`（当前观测）或 `unknown`（未知）。在宣布历史信息不可用之前，先检查已提供的溯源备注、归档文件及捕获到的技能正文。原始路径缺失并不会抹除保留下来的副本。当前版本或修改时间（mtime）不能证明历史版本；单一捕获到的技能正文也不能验证整个安装目录。

- 配置的其他插件 / 扩展 / MCP 服务器：<list, or "none found">
- 存在的指令文件（仅列路径）：<list>

## 供每位文件阅读者遵循的上下文安全规则

- 读取此处列出的任何文件前，先遵循 `references/context-safety.md`。
- 在子智能体会话记录中，“user”是父智能体。

## 已发现的数据源与记录语义

- 查阅的数据源：<absolute path, tool, help, or documentation source>
- 提取命令或查询：<bounded commands or tool queries used for each source>
- 目标身份证据：<session id, working directory, timestamps, matching content, and supporting record locations>
- 关联会话：<session id, relationship, and supporting record locations, or "none found">
- 人类消息：<record shape and evidence for its meaning>
- 注入消息与父级派发：<record shape and evidence for its meaning>
- 助手消息：<record shape and evidence for its meaning>
- 工具调用与结果：<record shapes, how they match, and evidence for those meanings>
- 用量计数器：<fields, incremental or cumulative semantics, units, and evidence, or "unavailable">
- 耗时统计：<fields, units, event boundaries, and evidence, or "unavailable">
- 其他相关记录：<models, versions, compactions, or other meanings and evidence>
- 未解决信息：<missing, inaccessible, ambiguous, or absent information, or "none">
