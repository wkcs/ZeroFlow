# 纵深防御校验

## 概述

当你修复一个由无效数据引发的 Bug 时，只在单个位置加校验看似已经足够。但这一处检查很容易被其他代码路径、重构或 mock 绕过。

**核心原则：** 在数据流经的每一层都进行校验。让 Bug 在结构上就不可能发生。

## 为什么要多层防御

单层校验：“我们修好了这个 Bug”
多层校验：“我们让这个 Bug 不可能再发生”

不同层级捕获不同场景的问题：
- 入口校验拦截大多数明显错误
- 业务逻辑校验拦截边界情况
- 环境守卫防止特定上下文下的危险操作
- 调试日志在其他层失守时提供取证线索

## 四个防御层级

### 第 1 层：入口点校验
**目的：** 在 API 边界直接拒绝明显无效的输入

```typescript
function createProject(name: string, workingDirectory: string) {
  if (!workingDirectory || workingDirectory.trim() === '') {
    throw new Error('workingDirectory cannot be empty');
  }
  if (!existsSync(workingDirectory)) {
    throw new Error(`workingDirectory does not exist: ${workingDirectory}`);
  }
  if (!statSync(workingDirectory).isDirectory()) {
    throw new Error(`workingDirectory is not a directory: ${workingDirectory}`);
  }
  // ... 继续执行
}
```

### 第 2 层：业务逻辑校验
**目的：** 确保数据对当前操作而言在语义上合理

```typescript
function initializeWorkspace(projectDir: string, sessionId: string) {
  if (!projectDir) {
    throw new Error('projectDir required for workspace initialization');
  }
  // ... 继续执行
}
```

### 第 3 层：环境守卫
**目的：** 防止在特定运行上下文中执行危险操作

```typescript
import { tmpdir } from 'node:os';
import { resolve, normalize, sep } from 'node:path';

async function gitInit(directory: string) {
  // 在测试环境中，拒绝在临时目录之外执行 git init
  if (process.env.NODE_ENV === 'test') {
    const normalized = normalize(resolve(directory));
    const tmpDir = normalize(resolve(tmpdir()));
    const prefix = tmpDir.endsWith(sep) ? tmpDir : tmpDir + sep;

    if (normalized !== tmpDir && !normalized.startsWith(prefix)) {
      throw new Error(
        `Refusing git init outside temp dir during tests: ${directory}`
      );
    }
  }
  // ... 继续执行
}
```

### 第 4 层：调试埋点
**目的：** 为事后取证捕获完整上下文

```typescript
async function gitInit(directory: string) {
  const stack = new Error().stack;
  logger.debug('About to git init', {
    directory,
    cwd: process.cwd(),
    stack,
  });
  // ... 继续执行
}
```

## 应用此模式

当你发现一个 Bug 时：

1. **追踪数据流** —— 坏值从哪里产生？在哪里被使用？
2. **梳理所有检查点** —— 列出数据流经的每一个环节
3. **在每一层添加校验** —— 入口、业务、环境、调试
4. **逐层测试** —— 尝试绕过第 1 层，验证第 2 层是否成功拦截

## 来自真实会话的示例

Bug：空的 `projectDir` 导致在源码目录里执行了 `git init`

**数据流：**
1. 测试初始化 → 空字符串
2. `Project.create(name, '')`
3. `WorkspaceManager.createWorkspace('')`
4. `git init` 在 `process.cwd()` 中执行

**添加的四层防御：**
- 第 1 层：`Project.create()` 校验目录非空 / 存在 / 可写
- 第 2 层：`WorkspaceManager` 校验 `projectDir` 非空
- 第 3 层：`WorktreeManager` 在测试模式下拒绝在 `tmpdir` 之外执行 `git init`
- 第 4 层：在执行 `git init` 前记录堆栈跟踪日志

**结果：** 全部 1847 个测试通过，该 Bug 已不可能再被复现

## 关键洞察

这四层防御缺一不可。在测试过程中，每一层都截获了其他层漏掉的问题：
- 不同的调用路径绕过了入口校验
- Mock 绕过了业务逻辑检查
- 不同平台上的边界情况需要环境守卫来兜底
- 调试日志暴露了结构性的误用

**不要在加上一个校验点后就停手。** 在每一层都加上检查。
