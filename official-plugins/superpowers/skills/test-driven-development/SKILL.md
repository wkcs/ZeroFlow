---
name: test-driven-development
description: 当实现任何功能或修复 Bug 时，在编写实现代码之前使用
---

# 测试驱动开发（TDD）

## 概述

先写测试。观察其失败。编写最精简的代码使其通过。

**核心原则：** 如果你没有亲眼看着测试失败，你就不知道它测的是否是正确的东西。

**违背规则的字面要求，就是违背规则的精神内核。**

## 何时使用

**始终使用：**
- 新功能开发
- Bug 修复
- 代码重构
- 行为变更

**例外情况（请征询你的人类搭档）：**
- 一次性抛弃型原型
- 自动生成的代码
- 配置文件

脑子里冒出“就这一次跳过 TDD 吧”？打住。那是在找借口合理化。

## 铁律

```
没有先写出失败的测试，绝不编写生产代码
```

在测试之前就写了代码？删掉它。从头再来。

**没有任何例外：**
- 不要留着当“参考”
- 不要边写测试边“改造”它
- 看都不要看它
- 删除就是彻底删除

完全依据测试重新实现。就这样。

## 红-绿-重构循环

```dot
digraph tdd_cycle {
    rankdir=LR;
    red [label="RED\n编写失败测试", shape=box, style=filled, fillcolor="#ffcccc"];
    verify_red [label="验证是否以\n预期方式失败", shape=diamond];
    green [label="GREEN\n编写最简代码", shape=box, style=filled, fillcolor="#ccffcc"];
    verify_green [label="验证是否通过\n全部变绿", shape=diamond];
    refactor [label="REFACTOR\n清理重构", shape=box, style=filled, fillcolor="#ccccff"];
    next [label="下一个", shape=ellipse];

    red -> verify_red;
    verify_red -> green [label="是"];
    verify_red -> red [label="失败原因\n不对"];
    green -> verify_green;
    verify_green -> refactor [label="是"];
    verify_green -> green [label="否"];
    refactor -> verify_green [label="保持\n全绿"];
    verify_green -> next;
    next -> red;
}
```

### RED — 编写失败测试

编写一个最小化的测试，展示预期应该发生什么。

<Good>
```typescript
test('retries failed operations 3 times', async () => {
  let attempts = 0;
  const operation = () => {
    attempts++;
    if (attempts < 3) throw new Error('fail');
    return 'success';
  };

  const result = await retryOperation(operation);

  expect(result).toBe('success');
  expect(attempts).toBe(3);
});
```
命名清晰，测试真实行为，只测一件事
</Good>

<Bad>
```typescript
test('retry works', async () => {
  const mock = jest.fn()
    .mockRejectedValueOnce(new Error())
    .mockRejectedValueOnce(new Error())
    .mockResolvedValueOnce('success');
  await retryOperation(mock);
  expect(mock).toHaveBeenCalledTimes(3);
});
```
命名含糊，测的是 mock 而非代码
</Bad>

**要求：**
- 只测单一行为
- 命名清晰明确
- 使用真实代码（除非万不得已，否则不用 mock）

### 验证 RED — 观察其失败

**强制要求。绝不跳过。**

```bash
npm test path/to/test.test.ts
```

确认以下几点：
- 测试失败（而非报错崩溃）
- 失败信息符合预期
- 失败原因是功能尚未实现（而非拼写错误）

**测试直接通过了？** 说明你在测试既有行为。请修正测试。

**测试直接报错（error）了？** 修复错误并重新运行，直到它以正确的方式失败为止。

### GREEN — 编写最简代码

编写能够让测试通过的最简单代码。

<Good>
```typescript
async function retryOperation<T>(fn: () => Promise<T>): Promise<T> {
  for (let i = 0; i < 3; i++) {
    try {
      return await fn();
    } catch (e) {
      if (i === 2) throw e;
    }
  }
  throw new Error('unreachable');
}
```
刚好满足测试通过即可
</Good>

<Bad>
```typescript
async function retryOperation<T>(
  fn: () => Promise<T>,
  options?: {
    maxRetries?: number;
    backoff?: 'linear' | 'exponential';
    onRetry?: (attempt: number) => void;
  }
): Promise<T> {
  // YAGNI（你并不需要它）
}
```
过度设计
</Bad>

不要添加额外功能，不要重构其他代码，也不要在测试要求之外“顺手优化”。

### 验证 GREEN — 观察其通过

**强制要求。**

```bash
npm test path/to/test.test.ts
```

确认以下几点：
- 当前测试通过
- 其他测试依然通过
- 输出干干净净（无报错、无警告）

**测试失败了？** 改代码，不要改测试。

**其他测试失败了？** 立刻修复。

**“其他测试”指的是整个项目的测试套件，而不仅仅是你修改的那个文件。** 你自己写的测试跑绿了，不代表整个测试套件是绿的。在宣布修改完成之前，即使你的任务只点名了一个测试文件，也必须运行项目的完整测试命令（直接运行 `pytest`、`npm test`、`cargo test` —— 视仓库所用工具而定）。任务中的范围说明限定的是交付物范围，而不是你的验证范围。该次运行暴露出的任何失败——哪怕不是你导致的——都必须按名称写入你的报告；看着红色失败测试滚屏而过却只字不提，就是因遗漏而造假的报告。

### REFACTOR — 清理重构

仅在全绿之后进行：
- 消除重复代码
- 改进命名
- 提取辅助函数

保持测试全绿。不要添加新行为。

### 重复循环

针对下一个特性编写下一个失败测试。

## 好的测试

| 质量维度 | 好的做法 | 坏的做法 |
|---------|---------|---------|
| **最小化** | 只测一件事。测试名里出现了 "and"？拆开它。 | `test('validates email and domain and whitespace')` |
| **清晰** | 名称直接描述行为 | `test('test1')` |
| **表达意图** | 展示期望的 API 用法 | 掩盖代码应该做什么 |

编写或修改任何测试时，请阅读 [writing-good-tests.md](writing-good-tests.md) 以掌握保持测试诚实的规则：
- 在写测试之前，先说出什么生产代码改动会让该测试失败
- 对真实行为做断言，绝不对 mock 行为做断言
- 仅测试需要的代码放在测试工具中，不要放进生产类里
- 在 mock 一个依赖之前，先理清它的所有副作用

## 常见合理化借口

| 借口 | 事实 |
|--------|---------|
| “太简单了不用测” | 简单代码也会出错。写个测试只要 30 秒。 |
| “我写完代码再补测试” | 事后写的测试一跑就过——这什么也证明不了。它们可能测错了东西、测的是实现细节而非行为，或者漏掉了你忘记的边界情况。你从未亲眼看着它失败，所以从未证明它能抓出 Bug。先写测试才能强制触发那次失败。 |
| “事后测试也能达到同样目的（重在精神而非仪式）” | 事后测试回答的是“这段代码做了什么？”；先写测试回答的是“这段代码应该做什么？”。事后测试会受到已写代码的先入为主影响——你只会验证自己记得的情况，而不是本可以发现的问题。只有覆盖率却没有证据表明测试有效。 |
| “我已经手动测过了” | 手动测试是临时随意的：没有覆盖范围记录，代码改动后无法重跑，压力之下极易漏掉情况。“我试过能跑” ≠ 全面验证。自动化测试每次都能以完全一致的方式运行。 |
| “删掉已经写了 X 小时的代码太浪费了” | 沉没成本谬误——不管怎样那些时间都已经花出去了。真正的选择是：用 TDD 重写（高置信度） vs. 保留代码再往外打测试补丁（低置信度，极可能藏有 Bug）。保留不可信的代码才是真正的浪费。 |
| “留着当参考，我先写测试” | 到头来你还是会照着改它。这就是事后测试。删除就是彻底删除。 |
| “我需要先探索一下” | 没问题。探索完把代码扔掉，再用 TDD 正式开始。 |
| “测试太难写 = 设计不够清晰” | 倾听测试的反馈。难测的设计通常就意味着难用。 |
| “TDD 会拖慢我的速度” | TDD 本身就是最务实的路径：在提交前拦截 Bug，防止回归，让你毫无顾虑地重构。“走捷径”意味着去生产环境调试——只会更慢，不会更快。 |
| “手动测试更快” | 手动测试无法证明边界条件。每次改动你都得重测一遍。 |
| “原有代码本来就没有测试” | 你正在改进它。为原有代码补充测试。 |

## 红旗警告 — 立即停止并从头再来

- 先写代码再写测试
- 实现之后才补测试
- 测试一上来就直接通过
- 解释不清测试为什么失败
- 打算“稍后”再补测试
- 找借口“就这一次”
- “我已经手动测试过了”
- “事后写测试目的是一样的”
- “重在精神而非死守仪式”
- “留着做参考”或“改造现有代码”
- “已经花了 X 小时，删掉太浪费”
- “TDD 太教条了，我只是讲求实用”
- “这次情况不一样，因为……”

**以上任何一条出现，都意味着：删掉代码。用 TDD 从头再来。**

## 示例：Bug 修复

**Bug：** 空邮箱被错误接受

**RED**
```typescript
test('rejects empty email', async () => {
  const result = await submitForm({ email: '' });
  expect(result.error).toBe('Email required');
});
```

**验证 RED**
```bash
$ npm test
FAIL: expected 'Email required', got undefined
```

**GREEN**
```typescript
function submitForm(data: FormData) {
  if (!data.email?.trim()) {
    return { error: 'Email required' };
  }
  // ...
}
```

**验证 GREEN**
```bash
$ npm test
PASS
```

**REFACTOR**
如有需要，提取多字段通用的校验逻辑。

## 验证清单

在将工作标记为完成之前，逐项核对：

- [ ] 每个新函数/方法都有对应的测试
- [ ] 在实现之前亲眼看到每个测试失败
- [ ] 每个测试都因预期原因失败（功能缺失，而非拼写错误）
- [ ] 为每个测试编写了最精简的通过代码
- [ ] 所有测试均已通过
- [ ] 输出干干净净（无报错、无警告）
- [ ] 测试使用了真实代码（仅在不可避免时使用 mock）
- [ ] 覆盖了边界条件和错误场景

不能勾选全部方框？说明你跳过了 TDD。从头再来。

## 遇到卡壳时

| 问题 | 解决方案 |
|---------|----------|
| 不知道该怎么测 | 先写出你理想中的 API。先写断言。向你的人类搭档求助。 |
| 测试写得太复杂 | 说明设计太复杂了。简化接口。 |
| 不得不 mock 所有东西 | 代码耦合度过高。使用依赖注入。 |
| 测试前置准备代码极其庞大 | 提取辅助函数。还是复杂？简化设计。 |

## 与调试流程集成

发现 Bug 了？先写一个复现该 Bug 的失败测试。遵循 TDD 循环。测试既能证明修复有效，又能防止未来回归。

绝不在没有测试的情况下修复 Bug。

## 最终规则

```
生产代码 → 必须先有测试存在且先行失败
否则 → 就不是 TDD
```

未经你的人类搭档许可，没有任何例外。

## ZeroFlow 工作流集成

- Register code patches via `zf artifact register --name code-changes --from-git` (or `--name fix-patch --from-git` in `bugfix-cycle`).
- Before claiming green tests, run the full verification command fresh in this turn and include its exit code and key output in your summary.
- Do not write scratch files directly into `.zeroflow/`; use `$ZF_STAGE_DIR`.
