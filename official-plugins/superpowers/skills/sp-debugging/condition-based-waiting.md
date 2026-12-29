# 基于条件的等待

## 概述

不稳定的测试（Flaky tests）往往通过随意的固定延时来猜测耗时。这会制造竞态条件：测试在性能强劲的机器上能通过，但在高负载下或 CI 环境中就会失败。

**核心原则：** 等待你真正关心的那个条件成立，而不是猜测操作需要多长时间。

## 何时使用

```dot
digraph when_to_use {
    "Test uses setTimeout/sleep?" [label="测试是否使用了 setTimeout/sleep？", shape=diamond];
    "Testing timing behavior?" [label="是否在测试时序行为本身？", shape=diamond];
    "Document WHY timeout needed" [label="用注释说明为何需要超时等待", shape=box];
    "Use condition-based waiting" [label="改用基于条件的等待", shape=box];

    "Test uses setTimeout/sleep?" -> "Testing timing behavior?" [label="是"];
    "Testing timing behavior?" -> "Document WHY timeout needed" [label="是"];
    "Testing timing behavior?" -> "Use condition-based waiting" [label="否"];
}
```

**使用时机：**
- 测试中存在随意的延时（`setTimeout`、`sleep`、`time.sleep()`）
- 测试不稳定（有时通过，高负载下失败）
- 并行运行测试时出现超时
- 需要等待异步操作完成

**不使用时机：**
- 测试真实的时序行为（防抖 debounce、节流 throttle 间隔）
- 若使用任意固定超时，务必写明原因

## 核心模式

```typescript
// ❌ 改造前：靠猜耗时
await new Promise(r => setTimeout(r, 50));
const result = getResult();
expect(result).toBeDefined();

// ✅ 改造后：等待条件成立
await waitFor(() => getResult() !== undefined);
const result = getResult();
expect(result).toBeDefined();
```

## 常用模式速查

| 场景 | 模式 |
|----------|---------|
| 等待事件 | `waitFor(() => events.find(e => e.type === 'DONE'))` |
| 等待状态 | `waitFor(() => machine.state === 'ready')` |
| 等待数量 | `waitFor(() => items.length >= 5)` |
| 等待文件 | `waitFor(() => fs.existsSync(path))` |
| 复合条件 | `waitFor(() => obj.ready && obj.value > 10)` |

## 实现方式

通用轮询函数：
```typescript
async function waitFor<T>(
  condition: () => T | undefined | null | false,
  description = 'condition',
  timeoutMs = 5000
): Promise<T> {
  const startTime = Date.now();

  while (true) {
    const result = condition();
    if (result) return result;

    if (Date.now() - startTime > timeoutMs) {
      throw new Error(`Timeout waiting for ${description} after ${timeoutMs}ms`);
    }

    await new Promise(r => setTimeout(r, 10)); // 每 10ms 轮询一次
  }
}
```

来自真实调试会话的完整实现（包含领域专用辅助函数 `waitForEvent`、`waitForEventCount`、`waitForEventMatch`），请参阅本目录下的 `condition-based-waiting-example.ts`。

## 常见错误

**❌ 轮询过快：** `setTimeout(check, 1)` —— 白白浪费 CPU
**✅ 修复方式：** 每 10ms 轮询一次

**❌ 没有超时上限：** 条件永远不满足时就会死循环
**✅ 修复方式：** 始终设置超时时间并抛出清晰的错误信息

**❌ 使用过期数据：** 在循环外提前缓存状态
**✅ 修复方式：** 在循环内部调用 getter 获取最新数据

## 何时可以使用固定超时等待

```typescript
// 工具每 100ms 触发一次 tick —— 需要 2 个 tick 来验证部分输出
await waitForEvent(manager, 'TOOL_STARTED'); // 第一步：先等待触发条件成立
await new Promise(r => setTimeout(r, 200));   // 第二步：再等待受时序约束的行为
// 200ms = 按 100ms 间隔计 2 个 tick —— 已有明确文档和依据
```

**前提要求：**
1. 先等待触发条件成立
2. 延时基于已知的确定时序（而非靠猜）
3. 附上解释原因的注释

## 真实收益

来自一次真实调试会话（2025-10-03）：
- 修复了 3 个文件中的 15 个不稳定测试
- 通过率：60% → 100%
- 执行耗时：缩短 40%
- 彻底消除了竞态条件
