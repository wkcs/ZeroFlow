---
name: sp-test-driven-development
description: Use when writing production code or implementing a bug fix patch in any implementation node.
---

# 测试驱动开发协议（TDD）

## 铁律
**NO PRODUCTION CODE WITHOUT A FAILING TEST FIRST（未先亲眼看到失败测试，绝不编写生产代码）。**
若先写了生产代码再补测试，删掉该生产代码，从失败测试重新开始。

## RED → GREEN → REFACTOR 循环
1. **上下文确认**：调 `zf_context` 与 `zf_artifact_read` 确认作用域、交付件名称与返工批注。
2. **RED**：写一个聚焦单一行为的最小自动化测试（缺陷修复写稳定复现该 Bug 的回归测试）；亲手运行并确认它**因预期原因失败**（非拼写/环境错误）。
3. **GREEN**：编写刚好让该测试变绿的最小清晰实现，不塞入未测的投机功能；运行目标与相关既有测试确认全绿。
4. **REFACTOR**：在绿灯保护下消除重复、理清命名，每次重构后重新跑测试与静态检查。
5. **登记收口**：核对 `git status`/`git diff` 无调试残留或硬编码密钥，调用 `zf_artifact_register(from_git=true)` 登记代码 PatchSet，随后调用 `zf_node_report` 上报改动文件与新鲜验证结果。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “改动很小，不用先写测试” | 简单改动最易引入边界回归，写最小测试只需几十秒。 |
| “先写完实现再补测试一样” | 事后补测试立即变绿，从未验证它在出错时真能抓到 Bug。 |
| “手工测一下就够了” | 手工操作无法被下游自动回归复用，也不构成客观证据。 |
