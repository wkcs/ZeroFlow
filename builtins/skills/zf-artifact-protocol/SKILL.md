---
name: zf-artifact-protocol
description: ZeroFlow 只读交付金库操作与交付件登记、召回协议
---

# 交付件操作协议

1. **严禁直接写入 `.zeroflow/`**：该目录对所有 AI 严格只读，任何直接文件写入或 Shell 重定向都会被 Hook 与沙箱拦截。
2. **Markdown 与二进制产物登记**：
   - 将文档或二进制产物先写入 `$ZF_STAGE_DIR/<filename>`；
   - 执行 `zf artifact register --name <artifact_name> --from "$ZF_STAGE_DIR/<filename>"`。
3. **代码交付件登记**：
   - 在绑定工作区或隔离 Worktree 中修改项目代码；
   - 执行 `zf artifact register --name <artifact_name> --from-git` 自动生成隐藏 Checkpoint Ref 与 PatchSet。
4. **上游交付件召回**：
   - 优先执行 `zf artifact recall --target <node.artifact> --level summary` 获取结构摘要，按需再切片拉取具体章节。
