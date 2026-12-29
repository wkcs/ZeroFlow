# 根因逆向追踪

## 概述

Bug 往往在调用栈深处才显现出来（比如在错误目录执行 `git init`、在错误位置创建文件、用错误路径打开数据库）。人的本能是在报错出现的地方直接修补，但那只是在治表象。

**核心原则：** 沿着调用链逆向追踪，直到找到最初的触发源头，然后在源头处修复。

## 何时使用

```dot
digraph when_to_use {
    "Bug appears deep in stack?" [label="Bug 是否出现在调用栈深处？", shape=diamond];
    "Can trace backwards?" [label="能否逆向追踪？", shape=diamond];
    "Fix at symptom point" [label="在症状点修复", shape=box];
    "Trace to original trigger" [label="追踪至最初触发源头", shape=box];
    "BETTER: Also add defense-in-depth" [label="更佳做法：同时添加纵深防御", shape=box];

    "Bug appears deep in stack?" -> "Can trace backwards?" [label="是"];
    "Can trace backwards?" -> "Trace to original trigger" [label="是"];
    "Can trace backwards?" -> "Fix at symptom point" [label="否 —— 无法继续回溯"];
    "Trace to original trigger" -> "BETTER: Also add defense-in-depth";
}
```

**使用时机：**
- 错误发生在执行深处（而非入口点）
- 堆栈跟踪显示很长的调用链
- 不清楚无效数据是从哪里产生的
- 需要查明究竟是哪个测试或哪段代码触发了问题

## 追踪流程

### 1. 观察症状
```
Error: git init failed in ~/project/packages/core
```

### 2. 找到直接诱因
**哪行代码直接导致了这一现象？**
```typescript
await execFileAsync('git', ['init'], { cwd: projectDir });
```

### 3. 追问：是谁调用了这里？
```typescript
WorktreeManager.createSessionWorktree(projectDir, sessionId)
  → 由 Session.initializeWorkspace() 调用
  → 由 Session.create() 调用
  → 由测试在 Project.create() 处调用
```

### 4. 继续向上追踪
**传入的是什么值？**
- `projectDir = ''`（空字符串！）
- 空字符串作为 `cwd` 会被解析为 `process.cwd()`
- 而那正是源码目录！

### 5. 找到最初的触发点
**空字符串是从哪里来的？**
```typescript
const context = setupCoreTest(); // 返回 { tempDir: '' }
Project.create('name', context.tempDir); // 在 beforeEach 之前就被访问了！
```

## 添加堆栈跟踪

当你无法靠人工直接看清调用链时，添加诊断埋点：

```typescript
// 在危险操作执行之前
async function gitInit(directory: string) {
  const stack = new Error().stack;
  console.error('DEBUG git init:', {
    directory,
    cwd: process.cwd(),
    nodeEnv: process.env.NODE_ENV,
    stack,
  });

  await execFileAsync('git', ['init'], { cwd: directory });
}
```

**关键点：** 在测试中使用 `console.error()`（不要用 logger —— 它可能会被静默吞掉）

**运行并捕获输出：**
```bash
npm test 2>&1 | grep 'DEBUG git init'
```

**分析堆栈跟踪：**
- 查找测试文件名
- 找出触发调用的具体行号
- 识别共同模式（是同一个测试？还是同一个参数？）

## 定位造成污染的测试

如果测试期间莫名出现了污染产物，但不知道是哪个测试干的：

使用本目录下的二分排查脚本 `find-polluter.sh`：

```bash
bash ./find-polluter.sh '.git' 'src/**/*.test.ts'
```

它会逐个运行测试，并在遇到第一个制造污染的测试时停下来。具体用法请参阅脚本注释。

## 真实案例：空的 projectDir

**症状：** `.git` 目录被创建在了 `packages/core/`（源码目录）中

**追踪链：**
1. `git init` 在 `process.cwd()` 中运行 ← 传入了空的 `cwd` 参数
2. 调用 `WorktreeManager` 时传入了空的 `projectDir`
3. `Session.create()` 向下传递了空字符串
4. 测试在 `beforeEach` 执行前就访问了 `context.tempDir`
5. `setupCoreTest()` 初始返回 `{ tempDir: '' }`

**根因：** 顶层变量初始化时访问了尚未赋值的空值

**修复方案：** 将 `tempDir` 改成 getter，如果在 `beforeEach` 之前被访问就直接抛出异常

**同时添加了纵深防御：**
- 第 1 层：`Project.create()` 校验目录合法性
- 第 2 层：`WorkspaceManager` 校验目录非空
- 第 3 层：`NODE_ENV` 守卫在测试环境下拒绝在 `tmpdir` 之外执行 `git init`
- 第 4 层：在执行 `git init` 之前记录堆栈跟踪日志

**结果：** 全部 1847 个测试通过，零目录污染

## 关键原则

```dot
digraph principle {
    "Found immediate cause" [label="找到直接诱因", shape=ellipse];
    "Can trace one level up?" [label="能否再向上追查一层？", shape=diamond];
    "Trace backwards" [label="继续逆向追踪", shape=box];
    "Is this the source?" [label="这就是源头吗？", shape=diamond];
    "Fix at source" [label="在源头修复", shape=box];
    "Add validation at each layer" [label="在每一层添加校验", shape=box];
    "Bug impossible" [label="Bug 不可能再发生", shape=doublecircle];
    "NEVER fix just the symptom" [label="绝不只修表面症状", shape=octagon, style=filled, fillcolor=red, fontcolor=white];

    "Found immediate cause" -> "Can trace one level up?";
    "Can trace one level up?" -> "Trace backwards" [label="是"];
    "Can trace one level up?" -> "NEVER fix just the symptom" [label="否"];
    "Trace backwards" -> "Is this the source?";
    "Is this the source?" -> "Trace backwards" [label="否 —— 继续向上追查"];
    "Is this the source?" -> "Fix at source" [label="是"];
    "Fix at source" -> "Add validation at each layer";
    "Add validation at each layer" -> "Bug impossible";
}
```

**绝不只在错误显现的位置打补丁。** 一路逆向回溯，直到找到最初的触发源头。

## 堆栈跟踪实用技巧

**在测试中：** 使用 `console.error()` 而非 logger —— logger 可能被测试框架静默屏蔽
**在操作前：** 在危险操作执行前打印日志，而不是等它失败后再打
**包含上下文：** 记录目录路径、cwd、环境变量和时间戳
**捕获调用栈：** `new Error().stack` 能展现完整的调用链

## 真实收益

来自一次真实调试会话（2025-10-03）：
- 通过 5 层调用链追踪找到根因
- 在源头处修复（getter 校验）
- 添加了 4 层纵深防御
- 1847 个测试全部通过，零污染
