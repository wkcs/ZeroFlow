---
name: zf-artifact-protocol
description: 当需要登记交付件、校验交付件齐全性、查询交付件清单/详情、召回上游产物或对比版本 Diff 时必须使用本技能。
---

# ZeroFlow 交付金库与产物操作协议

## 核心铁律（Iron Law）

**严禁任何 Agent 直接创建、编辑、删除或重定向写入 `.zeroflow/` 目录下的任何文件。**
`.zeroflow/` 受系统只读权限、PreToolUse Hook 与 BLAKE3 完整性基线三重保护；任何绕过 `zf` CLI / MCP 的写入都会触发安全拦截或 `TamperDetected` 告警。

---

## 1. 交付件登记（Write Path）

### Markdown 与二进制交付件
1. 先检查目标模板（若 `zf node info` 显示存在 `template`，先读取模板文件确认 `required_frontmatter` 与 `required_sections` 要求）；
2. 将文档或二进制产物写入临时暂存目录 `$ZF_STAGE_DIR/<filename>`；
3. 调用登记命令（CLI 与 MCP 二选一，语义完全一致）：
   - CLI：`zf artifact register --name <artifact_name> --from "$ZF_STAGE_DIR/<filename>"`
   - MCP：`zf_artifact_register({ "name": "<artifact_name>", "from_path": "$ZF_STAGE_DIR/<filename>" })`
4. 每次重新登记同一交付件，版本号自动递增（`v1 -> v2 -> ...`），旧版本快照永久不可变保留在 `.versions/`，开放中的 Gerrit 行级批注会自动按 Diff 行号重定位。

### 代码 PatchSet 交付件
1. 在绑定工作区或隔离 Git Worktree 中修改代码并完成必要测试；
2. 调用：
   - CLI：`zf artifact register --name <artifact_name> --from-git`
   - MCP：`zf_artifact_register({ "name": "<artifact_name>", "from_git": true })`
3. 宿主会自动生成隐藏 Git Checkpoint Ref 与 Unified Diff PatchSet（若非 Git 仓库，可先生成 `.patch` 文件再通过 `--from` 登记）。

---

## 2. 交付件查询与渐进式召回（Read Path）

为避免上下文窗口膨胀，始终按 **清单 -> 摘要 -> 章节 -> 全文** 渐进式读取：

1. **列清单**：`zf artifact list [--node-key <node>] [--latest-only]` / `zf_artifact_list`
2. **查详情与评审线程**：`zf artifact inspect --target <node.artifact> [--version <n>]` / `zf_artifact_inspect`
3. **摘要召回（首选）**：`zf artifact recall --target <node.artifact> --level summary` / `zf_artifact_recall`
4. **按章节精准拉取**：`zf artifact recall --target <node.artifact> --level section --section "## 2. 模块与接口设计"`
5. **分段全文拉取**：`zf artifact recall --target <node.artifact> --level full --offset 0 --limit 120`
6. **跨版本 Diff**：`zf artifact diff --target <node.artifact> [--from-version 1 --to-version 2]` / `zf_artifact_diff`

---

## 3. 交付件齐全性校验（Verify Path）

- 节点 Agent 提交前自查 / 编排 Agent 唤醒后验收：
  - CLI：`zf artifact verify --target-node <node_key> [--completeness-only]`
  - MCP：`zf_artifact_verify({ "target_node": "<node_key>", "completeness_only": true })`
- 返回字段：
  - `complete`: 必填交付件是否全部登记
  - `required` / `registered` / `missing`: 逐项清单
  - `integrity_ok` / `tampered_files`: `.zeroflow/` 文件基线校验结果
