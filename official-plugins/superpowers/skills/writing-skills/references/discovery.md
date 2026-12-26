# 面向发现优化编写 SKILL.md

本参考文档隶属于 `superpowers:writing-skills`：包含 `SKILL.md` 的标准模板，以及如何为技能命名、撰写描述与控制体积，从而确保智能体能够准确找到并完整阅读它。

## SKILL.md 结构

**Frontmatter（YAML 元数据）：**
- 两个必填字段：`name` 与 `description`（完整支持字段请参见 [agentskills.io/specification](https://agentskills.io/specification)）
- `name`：最多 64 个字符；仅限小写字母、数字和连字符，必须与目录名完全一致，且不能以连字符开头或结尾，也不能出现连续连字符（禁止大写字母、括号或特殊字符）
- `description`：最多 1,024 个字符；使用第三人称视角，**只描述何时使用**（绝不描述技能具体做什么）
  - 遵循 CSO 触发规范：中文以“当……时使用”（对应英文 `Use when...`）开头，聚焦于触发条件
  - 包含具体的症状、场景与上下文线索
  - **绝不要概括技能的内部流程或工作流**（原因见下文“技能发现优化”）
  - 尽量控制在 500 个字符以内

```markdown
---
name: skill-name-with-hyphens
description: 当[出现具体的触发条件和症状]时使用
---

# 技能名称

## 概述
这是什么？用 1-2 句话讲清核心原则。

## 何时使用
[仅当决策路径不直观时，附带小型内联流程图]

列出包含具体**症状**与使用场景的项目符号清单
明确何时**不应**使用

## 核心模式（适用于技术型/模式型技能）
改造前/改造后的代码对比

## 快速参考
便于快速扫读常用操作的表格或列表

## 实现方式
简单模式直接内联代码
重型参考资料或可复用工具则链接至独立文件

## 常见错误
常见踩坑点 + 修复方案

## 真实影响（可选）
可量化的实际成效
```

## 技能发现优化（SDO / CSO）

**对可发现性至关重要：** 未来的智能体必须能够顺利**找到**你的技能。

### 1. 信息丰富的 Description 字段

**作用：** 智能体通过读取 `description` 来决定当前任务该加载哪些技能。你的描述必须清晰回答一个问题：“我现在应该打开并阅读这个技能吗？”

**格式：** 中文以“当……时使用”（对应英文 `Use when...`）开头，紧扣触发条件。

**核心原则：Description = 何时使用，绝非“技能做什么”**

`description` 应当**只**描述触发条件。绝不要在 `description` 中概括技能的流程或工作流步骤。

**为什么这如此关键：** 实测表明，一旦 `description` 概括了技能的工作流，智能体就可能直接照着 `description` 行动，而根本不去阅读完整的技能正文。比如，当描述中写了“在任务之间进行代码审查”时，智能体只执行了**一次**审查，尽管技能正文中的流程图明确要求执行**两次**审查（先做规格一致性审查，再做代码质量审查）。

当把描述改为纯粹的“当在当前会话中执行包含独立任务的实施计划时使用”（去掉所有流程概括）后，智能体就会老老实实地去阅读流程图，并严格执行双阶段审查流程。

**隐藏陷阱：** 概括工作流的描述等于给智能体造了一条偷懒的捷径，结果技能正文就沦为了被直接跳过的摆设文档。

```yaml
# ❌ 错误：概括了工作流——智能体可能会照着摘要直接干，而不去读技能正文
description: 当执行计划时使用 - 为每个任务派发子代理并在任务间进行代码审查

# ❌ 错误：暴露了过多流程细节
description: 用于 TDD 时使用 - 先写测试、观察失败、编写最简代码、再重构

# ✅ 正确：仅描述触发条件，不概括任何工作流
description: 当在当前会话中执行包含独立任务的实施计划时使用

# ✅ 正确：只写触发时机
description: 当实现任何新功能或修复缺陷、准备动手编写实现代码之前使用
```

**内容要求：**
- 使用能明确表明该技能适用的具体触发条件、症状与场景
- 描述**问题本质**（如竞态条件、行为不一致），而非**特定语言的表面症状**（如 `setTimeout`、`sleep`）
- 除非技能本身绑定特定技术栈，否则触发条件应保持技术栈无关
- 如果技能确实针对特定技术栈，必须在触发条件中明确指出
- 使用第三人称客观叙述（该字段会被注入系统提示词）
- **绝不概括技能的流程或工作流**

```yaml
# ❌ 错误：过于抽象笼统，没有说明何时使用
description: 用于异步测试

# ❌ 错误：使用了第一人称
description: 当你的异步测试不够稳定时，我可以帮你处理

# ❌ 错误：提及了特定技术，但技能本身并不局限于该技术
description: 当测试使用了 setTimeout/sleep 且运行不稳定时使用

# ✅ 正确：以“当……时使用”开头，准确描述问题症状，无流程剧透
description: 当测试出现竞态条件、时序依赖或时过时不过的不稳定表现时使用

# ✅ 正确：针对特定技术栈的技能，明确写出技术限定
description: 当使用 React Router 并需要处理认证重定向时使用
```

### 2. 关键词覆盖

使用智能体在排障时会主动检索的词汇：
- 错误信息：`"Hook timed out"`、`"ENOTEMPTY"`、`"race condition"`（竞态条件）
- 故障症状：`"flaky"`（不稳定 / 偶发失败）、`"hanging"`（卡死 / 挂起）、`"zombie"`（僵尸进程）、`"pollution"`（状态污染）
- 同义词组：超时 / 卡死 / 冻结（`timeout/hang/freeze`）、清理 / 卸载 / 善后（`cleanup/teardown/afterEach`）
- 工具名称：实际命令名、类库名称、文件格式

### 3. 直观的命名

**采用主动语态、动词/动名词优先（针对 `name` 字段的英文短横线命名）：**
- ✅ `creating-skills`，而不是 `skill-creation`
- ✅ `condition-based-waiting`，而不是 `async-test-helpers`

### 4. Token 效率（关键）

**核心问题：** 在会话启动时注入的技能会加载到每一次对话中，而按需加载的 `SKILL.md` 里的每一个 Token 都会在加载后与对话历史争夺上下文空间。一旦发生上下文压缩（compaction），Claude Code 会将每个已调用的技能截断为前 20,000 个字符重新挂载；超出截断线的任何内容都会从上下文中消失，除非智能体重新读取原文件。

**体积限制：**
- **全会话 / 启动引导类技能：** 控制在 `500 词（<500 words）` 以内（`wc -w path/to/skill/SKILL.md`）——它们会加载进每一次会话，每一行都在持续消耗固定成本。
- **按需加载的 `SKILL.md` 文件：** 必须控制在 20,000 字节以内（`wc -c path/to/skill/SKILL.md`）。在 Superpowers 仓库中，`tests/skill-size/test-skill-size.sh` 会对每一个技能强制校验这一上限。
- 将重型参考资料或条件分支工作流移入 `references/` 目录，让智能体只在真正走到对应步骤时按需从磁盘读取。
- 只写智能体在无人告知时不会知道或不会去做的事。

**精简技巧：**

**将详细参数说明交给工具自身的 `--help`：**
```bash
# ❌ 错误：把所有 CLI 参数全抄进 SKILL.md
search-conversations 支持 --text、--both、--after DATE、--before DATE、--limit N

# ✅ 正确：引导查阅 --help
search-conversations 支持多种检索模式与过滤条件，运行 `--help` 查看详情。
```

**使用跨技能引用：**
```markdown
# ❌ 错误：重复复制别处已有的工作流细节
搜索时，使用以下模板派发子代理……
[重复 20 行的操作说明]

# ✅ 正确：直接引用对应技能
始终使用子代理（可节省 50-100 倍上下文）。必需前置技能：使用 `[other-skill-name]` 执行对应工作流。
```

**压缩示例篇幅：**
```markdown
# ❌ 错误：啰嗦的示例（42 词）
你的人类搭档：“我们之前在 React Router 里是怎么处理认证错误的？”
你：我来搜索一下历史对话，看看 React Router 的认证模式是如何实现的。
[使用查询词 "React Router authentication error handling 401" 派发子代理]

# ✅ 正确：极简示例（20 词）
搭档：“我们在 React Router 里怎么处理的认证错误？”
你：正在检索……
[派发子代理 → 汇总结论]
```

**消除一切冗余：**
- 不要重复已在引用技能中写明的内容
- 不要解释从命令本身就能一眼看懂的事情
- 不要为同一个模式堆砌多个相似示例

**体积校验命令：**
```bash
# 全会话 / 启动引导类技能：目标控制在 500 词以内
wc -w path/to/bootstrap-skill/SKILL.md

# 每个 SKILL.md 都必须低于 20,000 字节
wc -c path/to/skill/SKILL.md

# 在 Superpowers 仓库检出目录中工作时：
bash tests/skill-size/test-skill-size.sh
```

**按“你做什么”或核心洞见来命名：**
- ✅ `condition-based-waiting` 优于 `async-test-helpers`
- ✅ `using-skills` 优于 `skill-usage`
- ✅ `flatten-with-flags` 优于 `data-structure-refactoring`
- ✅ `root-cause-tracing` 优于 `debugging-techniques`

**动名词（`-ing`）非常适合表达流程动作：**
- `creating-skills`、`testing-skills`、`debugging-with-logs`
- 语气主动，直指当前正在执行的动作

### 5. 跨技能引用

**在编写引用其他技能的文档时：**

只写技能名称，并搭配明确的强制级别标记：
- ✅ 推荐：`**REQUIRED SUB-SKILL:** Use superpowers:test-driven-development`（或中文等价标记：**必需子技能：** 使用 `superpowers:test-driven-development`）
- ✅ 推荐：`**REQUIRED BACKGROUND:** You MUST understand superpowers:systematic-debugging`（或中文等价标记：**必备背景知识：** 你必须先理解 `superpowers:systematic-debugging`）
- ❌ 避免：`See skills/testing/test-driven-development`（看不出是否为强制前置条件）
- ❌ 禁止：`@skills/testing/test-driven-development/SKILL.md`（会强制预加载，白白烧光上下文）

**为什么禁止使用 `@` 链接：** `@` 语法会在真正需要之前就立刻强行加载整个目标文件，瞬间吞噬 200k+ 级别上下文中的宝贵空间。
