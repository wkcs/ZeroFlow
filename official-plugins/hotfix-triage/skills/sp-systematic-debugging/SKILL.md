---
name: sp-systematic-debugging
description: Use when diagnosing a bug, test failure, crash, or unexpected behavior before proposing or implementing any fix.
---

# 系统化根因诊断协议（Systematic Debugging）

## 铁律
**NO FIXES WITHOUT ROOT CAUSE INVESTIGATION FIRST（未建立可验证的根因证据链前，禁止任何猜测性修补）。**

## 四阶段科学诊断
1. **根因调查**：调 `zf_context` 通读缺陷报告与节点模板；构造最小确定性复现步骤并亲眼验证复现（缺复现信息时经 `zf_ask` 精准提问）；排查近期 `git log` 变更，顺着调用链数据流追溯至非法状态真正源头。
2. **模式对比**：在代码库中找到同类正常工作路径，逐项列出正常路径与故障路径在前提、边界、并发时序与类型转换上的全部差异。
3. **单一假设与最小实验**：提出唯一可证伪假设，一次仅验证一个变量。**三振出局规则**：若连续 3 个假设被证伪或试错不断引发新问题，立即停下重审架构前提并通过 `zf_ask` 同步人类。
4. **登记诊断报告**：按 `zf_context` 声明模板输出确定性复现步骤、根因证据链（精确到 `文件:行号`）、影响范围与最小修复蓝图（**不在诊断节点留未登记脏代码**），经 `zf_artifact_register` 登记后调用 `zf_node_report`（查明走 `next`，无法复现/外部阻塞走 `error`）。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “一眼就能看出来，直接改那行得了” | 表面现象常掩盖真因，跳步修补会导致修一处炸一处。 |
| “同时试三个改动看哪个管用” | 无法确认根因且遗留冗余副作用。 |
| “加个空判断/重试先兜住” | 防御性掩盖只会把真实缺陷藏得更深。 |
