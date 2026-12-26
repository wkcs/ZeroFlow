# Skill 编写最佳实践

> 了解如何编写高效、清晰且易于智能体发现与成功使用的 Skill。

优秀的 Skill 应当简明扼要、结构清晰，并经过真实使用场景的测试。本指南提供实用的编写决策建议，帮助你写出能让智能体准确发现并高效使用的 Skill。

关于 Skill 工作原理的概念背景，请参阅 [Skills 概览](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview)。

## 核心原则

### 简明是关键

[上下文窗口（Context Window）](https://platform.claude.com/docs/en/build-with-claude/context-windows)是公共资源。你的 Skill 会与智能体需要了解的其他所有信息共享上下文窗口，包括：

* 系统提示词
* 对话历史
* 其他 Skill 的元数据
* 用户的实际请求

Skill 中并非每个 token 都会立即产生开销。在启动阶段，系统只会预加载所有 Skill 的元数据（名称与描述）。智能体仅在某个 Skill 与当前任务相关时才读取 `SKILL.md`，并按需读取其他附加文件。然而，保持 `SKILL.md` 简明扼要依然至关重要：一旦智能体加载了它，其中的每一个 token 都会与对话历史及其他上下文竞争空间。

**默认假设**：智能体本身已经非常聪明

只补充智能体尚未掌握的上下文。对每一项信息都提出质疑：

* 「智能体真的需要这段解释吗？」
* 「我能假设智能体已经知道这件事吗？」
* 「这一段内容是否值得占用对应的 token 成本？」

**正面示例：简明扼要**（约 50 个 token）：

````markdown  theme={null}
## 提取 PDF 文本

使用 pdfplumber 提取文本：

```python
import pdfplumber

with pdfplumber.open("file.pdf") as pdf:
    text = pdf.pages[0].extract_text()
```
````

**反面示例：过于冗长**（约 150 个 token）：

```markdown  theme={null}
## 提取 PDF 文本

PDF（Portable Document Format，便携式文档格式）文件是一种常见的文件格式，包含文本、图像以及其他内容。要从 PDF 中提取文本，你需要使用一个工具库。目前有许多可用于处理 PDF 的库，但我们推荐使用 pdfplumber，因为它易于使用且在大多数情况下表现良好。首先，你需要使用 pip 安装它。然后你可以运行下面的代码……
```

简明版本默认智能体已经知道 PDF 是什么以及代码库该如何导入和使用。

### 设定恰当的自由度

根据任务的脆弱程度与可变性，匹配合适粒度的具体指令。

**高自由度**（纯文本指导）：

适用于以下场景：

* 多种实现方式都可行
* 决策高度依赖具体上下文
* 依赖启发式原则来指导方法

示例：

```markdown  theme={null}
## 代码审查流程

1. 分析代码结构与组织方式
2. 检查潜在的 Bug 或边界情况
3. 针对可读性与可维护性提出改进建议
4. 验证是否符合项目规范
```

**中等自由度**（伪代码或带参数的脚本）：

适用于以下场景：

* 存在首选模式
* 允许一定程度的变化
* 配置参数会影响行为

示例：

````markdown  theme={null}
## 生成报告

使用以下模板并按需定制：

```python
def generate_report(data, format="markdown", include_charts=True):
    # 处理数据
    # 按指定格式生成输出
    # 可选包含可视化图表
```
````

**低自由度**（特定脚本，极少或无参数）：

适用于以下场景：

* 操作脆弱且容易出错
* 一致性至关重要
* 必须严格遵循特定执行顺序

示例：

````markdown  theme={null}
## 数据库迁移

严格执行以下脚本：

```bash
python scripts/migrate.py --verify --backup
```

切勿修改命令或添加额外参数。
````

**类比**：可以把智能体想象成正在探索路径的机器人：

* **两侧是悬崖的窄桥**：安全前进的路线只有一条。此时需要提供明确的护栏与精确的指令（低自由度）。例如：必须按精确顺序执行的数据库迁移。
* **没有危险的开阔原野**：多条路径都能通向终点。此时只需给出大致方向，信任智能体自己找到最佳路线（高自由度）。例如：由具体上下文决定最佳方案的代码审查。

### 使用你计划启用的所有模型进行测试

Skill 是对模型能力的补充，因此实际效果取决于底层模型。请使用所有计划配套使用的模型来测试你的 Skill。

**按模型划分的测试考量**：

* **Claude Haiku**（快速、经济）：Skill 是否提供了足够清晰的指引？
* **Claude Sonnet**（均衡）：Skill 是否清晰且高效？
* **Claude Opus**（强推理能力）：Skill 是否避免了过度解释？

对 Opus 而言恰到好处的内容，对 Haiku 可能需要更多细节。如果你计划在多个模型上通用该 Skill，请尽量编写对所有模型都友好的指令。

## Skill 结构

<Note>
  **YAML Frontmatter**：`SKILL.md` 的 frontmatter 必须包含两个字段：

  * `name` - 人类可读的 Skill 名称（最多 64 个字符）
  * `description` - 一句话描述该 Skill 的功能以及何时使用它（最多 1024 个字符）

  有关完整的 Skill 结构细节，请参阅 [Skills 概览](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#skill-structure)。
</Note>

### 命名规范

使用一致的命名模式，使 Skill 更易于引用和讨论。我们建议在英文命名中使用**动名词形式**（动词 + -ing），因为这能清晰地描述 Skill 所提供的活动或能力。

**良好的命名示例（动名词形式）**：

* "Processing PDFs"（处理 PDF）
* "Analyzing spreadsheets"（分析电子表格）
* "Managing databases"（管理数据库）
* "Testing code"（测试代码）
* "Writing documentation"（编写文档）

**可接受的替代形式**：

* 名词短语："PDF Processing"（PDF 处理）、"Spreadsheet Analysis"（电子表格分析）
* 动作导向："Process PDFs"（处理 PDF）、"Analyze Spreadsheets"（分析电子表格）

**应避免的命名**：

* 含糊的名称："Helper"、"Utils"、"Tools"
* 过于宽泛的名称："Documents"、"Data"、"Files"
* Skill 集合内部命名风格不一致

一致的命名有助于：

* 在文档与对话中引用 Skill
* 一眼看懂某个 Skill 的用途
* 组织并检索多个 Skill
* 维护专业、统一的 Skill 资产库

### 编写有效的描述（Description）

`description` 字段用于支持 Skill 的发现与触发，应当同时包含**该 Skill 做什么**以及**何时使用它**。

<Warning>
  **始终使用第三人称编写**。描述内容会被注入到系统提示词中，人称视角不一致会导致触发与发现问题。

  * **推荐：**「处理 Excel 文件并生成报告」（"Processes Excel files and generates reports"）
  * **避免：**「我可以帮你处理 Excel 文件」（"I can help you process Excel files"）
  * **避免：**「你可以用它来处理 Excel 文件」（"You can use this to process Excel files"）
</Warning>

**表述要具体并包含关键词**。同时写明 Skill 的具体功能，以及触发或使用它的典型上下文场景。

每个 Skill 有且仅有一个 `description` 字段。该字段对 Skill 筛选至关重要：智能体需要借助它从可能超过 100 个可用 Skill 中选出正确的那一个。你的描述必须提供足够细节，让智能体知道何时该选中此 Skill，而具体实现细节则放在 `SKILL.md` 的正文中。

高效示例：

**PDF 处理 Skill：**

```yaml  theme={null}
description: 从 PDF 文件中提取文本和表格、填写表单并合并文档。当处理 PDF 文件，或用户提及 PDF、表单或文档提取时使用。
```

**Excel 分析 Skill：**

```yaml  theme={null}
description: 分析 Excel 电子表格、创建数据透视表并生成图表。当分析 Excel 文件、电子表格、表格数据或 .xlsx 文件时使用。
```

**Git 提交助手 Skill：**

```yaml  theme={null}
description: 通过分析 git diff 生成具有描述性的提交信息。当用户请求协助编写 commit message 或审查暂存区改动时使用。
```

避免如下含糊不清的描述：

```yaml  theme={null}
description: 协助处理文档
```

```yaml  theme={null}
description: 处理数据
```

```yaml  theme={null}
description: 对文件做一些操作
```

### 渐进式披露模式

`SKILL.md` 扮演着概览与目录的角色，按需将智能体引导至详细材料，就像入职指南里的目录一样。关于渐进式披露（Progressive Disclosure）工作原理的说明，请参阅概览中的 [Skill 工作原理](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#how-skills-work)。

**实践建议：**

* 将 `SKILL.md` 正文控制在 500 行以内以获得最佳性能
* 当内容接近该上限时，将其拆分为独立文件
* 使用以下模式高效组织指令、代码与资源

#### 视觉概览：从简单到复杂

基础的 Skill 起初只是一个包含元数据与指令的 `SKILL.md` 文件：

<img src="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=87782ff239b297d9a9e8e1b72ed72db9" alt="展示 YAML frontmatter 与 Markdown 正文的简单 SKILL.md 文件" data-og-width="2048" width="2048" data-og-height="1153" height="1153" data-path="images/agent-skills-simple-file.png" data-optimize="true" data-opv="3" srcset="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=280&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=c61cc33b6f5855809907f7fda94cd80e 280w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=560&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=90d2c0c1c76b36e8d485f49e0810dbfd 560w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=840&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=ad17d231ac7b0bea7e5b4d58fb4aeabb 840w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=1100&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=f5d0a7a3c668435bb0aee9a3a8f8c329 1100w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=1650&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=0e927c1af9de5799cfe557d12249f6e6 1650w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-simple-file.png?w=2500&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=46bbb1a51dd4c8202a470ac8c80a893d 2500w" />

随着 Skill 不断扩展，你可以打包附加内容，智能体仅在需要时才会加载：

<img src="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=a5e0aa41e3d53985a7e3e43668a33ea3" alt="打包如 reference.md 和 forms.md 等附加参考文件。" data-og-width="2048" width="2048" data-og-height="1327" height="1327" data-path="images/agent-skills-bundling-content.png" data-optimize="true" data-opv="3" srcset="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=280&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=f8a0e73783e99b4a643d79eac86b70a2 280w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=560&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=dc510a2a9d3f14359416b706f067904a 560w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=840&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=82cd6286c966303f7dd914c28170e385 840w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=1100&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=56f3be36c77e4fe4b523df209a6824c6 1100w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=1650&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=d22b5161b2075656417d56f41a74f3dd 1650w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-bundling-content.png?w=2500&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=3dd4bdd6850ffcc96c6c45fcb0acd6eb 2500w" />

完整的 Skill 目录结构可能如下所示：

```
pdf/
├── SKILL.md              # 主指令（触发时加载）
├── FORMS.md              # 表单填写指南（按需加载）
├── reference.md          # API 参考（按需加载）
├── examples.md           # 使用示例（按需加载）
└── scripts/
    ├── analyze_form.py   # 工具脚本（直接执行，不加载进上下文）
    ├── fill_form.py      # 表单填写脚本
    └── validate.py       # 校验脚本
```

#### 模式 1：高层指南搭配参考文件

````markdown  theme={null}
---
name: PDF Processing
description: 从 PDF 文件中提取文本和表格、填写表单并合并文档。当处理 PDF 文件，或用户提及 PDF、表单或文档提取时使用。
---

# PDF 处理

## 快速开始

使用 pdfplumber 提取文本：
```python
import pdfplumber
with pdfplumber.open("file.pdf") as pdf:
    text = pdf.pages[0].extract_text()
```

## 高级功能

**表单填写**：完整指南见 [FORMS.md](FORMS.md)
**API 参考**：全部方法见 [REFERENCE.md](REFERENCE.md)
**使用示例**：常见模式见 [EXAMPLES.md](EXAMPLES.md)
````

智能体仅在需要时才会加载 `FORMS.md`、`REFERENCE.md` 或 `EXAMPLES.md`。

#### 模式 2：按领域组织内容

对于包含多个业务领域的 Skill，请按领域组织内容，避免加载无关上下文。当用户询问销售指标时，智能体只需读取销售相关的数据表结构，而无需读取财务或市场数据。这样能保持较低的 token 消耗并让上下文保持聚焦。

```
bigquery-skill/
├── SKILL.md（概览与导航）
└── reference/
    ├── finance.md（收入、账单指标）
    ├── sales.md（商机、销售漏斗）
    ├── product.md（API 用量、功能指标）
    └── marketing.md（营销活动、归因）
```

````markdown SKILL.md theme={null}
# BigQuery 数据分析

## 可用数据集

**财务**：收入、ARR、账单 → 参见 [reference/finance.md](reference/finance.md)
**销售**：商机、销售漏斗、客户账户 → 参见 [reference/sales.md](reference/sales.md)
**产品**：API 用量、功能特性、采用率 → 参见 [reference/product.md](reference/product.md)
**市场**：营销活动、归因分析、邮件触达 → 参见 [reference/marketing.md](reference/marketing.md)

## 快速检索

使用 grep 查找特定指标：

```bash
grep -i "revenue" reference/finance.md
grep -i "pipeline" reference/sales.md
grep -i "api usage" reference/product.md
```
````

#### 模式 3：按条件加载细节

先展示基础内容，再链接到进阶内容：

```markdown  theme={null}
# DOCX 处理

## 创建文档

新建文档请使用 docx-js。参见 [DOCX-JS.md](DOCX-JS.md)。

## 编辑文档

对于简单编辑，直接修改 XML。

**修订模式（Tracked changes）**：参见 [REDLINING.md](REDLINING.md)
**OOXML 细节**：参见 [OOXML.md](OOXML.md)
```

智能体仅在用户需要这些特定功能时才会读取 `REDLINING.md` 或 `OOXML.md`。

### 避免过深的嵌套引用

当文件从另一个被引用文件中再次被引用时，智能体可能会只做部分读取。遇到嵌套引用时，智能体可能会使用类似 `head -100` 的命令预览内容，而不是读取整个文件，从而导致获取的信息不完整。

**从 `SKILL.md` 出发的引用深度保持为一层**。所有参考文件都应直接从 `SKILL.md` 链接出去，以确保智能体在需要时读取完整文件。

**反面示例：嵌套过深**：

```markdown  theme={null}
# SKILL.md
参见 [advanced.md](advanced.md)...

# advanced.md
参见 [details.md](details.md)...

# details.md
这里才是真正的信息……
```

**正面示例：单层引用**：

```markdown  theme={null}
# SKILL.md

**基础用法**：[在 SKILL.md 中直接说明]
**高级功能**：参见 [advanced.md](advanced.md)
**API 参考**：参见 [reference.md](reference.md)
**使用示例**：参见 [examples.md](examples.md)
```

### 为较长的参考文件添加目录

对于超过 100 行的参考文件，请在文件顶部包含目录。这能确保即使智能体通过部分读取来预览文件，也能看清可用信息的完整范围。

**示例**：

```markdown  theme={null}
# API 参考

## 目录
- 认证与配置
- 核心方法（创建、读取、更新、删除）
- 高级特性（批量操作、Webhook）
- 错误处理模式
- 代码示例

## 认证与配置
...

## 核心方法
...
```

智能体随后即可按需读取完整文件，或直接跳转到特定章节。

关于这种基于文件系统的架构如何实现渐进式披露的细节，请参阅下文高级部分的[运行环境](#运行环境)一节。

## 工作流与反馈循环

### 为复杂任务设计工作流

将复杂操作拆解为清晰、有序的步骤。对于特别复杂的工作流，提供一份清单（checklist），让智能体可以复制到回复中并随着推进逐项勾选。

**示例 1：研究综合工作流**（适用于不含代码的 Skill）：

````markdown  theme={null}
## 研究综合工作流

复制以下清单并跟踪执行进度：

```
研究进度：
- [ ] 第 1 步：阅读所有原始文档
- [ ] 第 2 步：提炼关键主题
- [ ] 第 3 步：交叉核验论点
- [ ] 第 4 步：生成结构化摘要
- [ ] 第 5 步：核查引用来源
```

**第 1 步：阅读所有原始文档**

审阅 `sources/` 目录下的每份文档。记录主要论点及支撑证据。

**第 2 步：提炼关键主题**

寻找跨文档的共性模式。哪些主题反复出现？不同来源在哪些观点上达成一致或存在分歧？

**第 3 步：交叉核验论点**

针对每一项主要论点，验证其是否确实出现在原始材料中，并标注每一论点由哪份来源支持。

**第 4 步：生成结构化摘要**

按主题组织研究发现，需包含：
- 核心论点
- 来自原始资料的支撑证据
- 对立或冲突观点（如有）

**第 5 步：核查引用来源**

检查每项论点是否都准确引用了对应的原始文档。如引用不完整，返回第 3 步。
````

该示例展示了工作流如何应用于无需编写代码的分析任务。清单模式适用于任何复杂的多步骤流程。

**示例 2：PDF 表单填写工作流**（适用于包含代码的 Skill）：

````markdown  theme={null}
## PDF 表单填写工作流

复制以下清单并在完成时逐项勾选：

```
任务进度：
- [ ] 第 1 步：分析表单（运行 analyze_form.py）
- [ ] 第 2 步：创建字段映射（编辑 fields.json）
- [ ] 第 3 步：校验映射关系（运行 validate_fields.py）
- [ ] 第 4 步：填写表单（运行 fill_form.py）
- [ ] 第 5 步：验证输出结果（运行 verify_output.py）
```

**第 1 步：分析表单**

运行：`python scripts/analyze_form.py input.pdf`

该命令会提取表单字段及其位置，并保存至 `fields.json`。

**第 2 步：创建字段映射**

编辑 `fields.json`，为每个字段填入对应的值。

**第 3 步：校验映射关系**

运行：`python scripts/validate_fields.py fields.json`

修复所有校验错误后再继续。

**第 4 步：填写表单**

运行：`python scripts/fill_form.py input.pdf fields.json output.pdf`

**第 5 步：验证输出结果**

运行：`python scripts/verify_output.py output.pdf`

若验证失败，返回第 2 步。
````

清晰的步骤能防止智能体跳过关键校验环节。清单则能帮助用户和智能体共同跟踪多步工作流的进度。

### 建立反馈循环

**常见模式**：运行校验器 → 修复错误 → 重复执行

这一模式能显著提升输出质量。

**示例 1：风格指南合规检查**（适用于不含代码的 Skill）：

```markdown  theme={null}
## 内容审校流程

1. 遵循 `STYLE_GUIDE.md` 中的指南起草内容
2. 对照清单进行复核：
   - 检查术语一致性
   - 验证示例是否符合标准格式
   - 确认所有必需章节均已包含
3. 如发现问题：
   - 记录每个问题及其所属的具体章节位置
   - 修订内容
   - 重新对照清单复核
4. 仅在满足所有要求后继续下一步
5. 定稿并保存文档
```

这展示了利用参考文档而非脚本实现校验循环的模式。这里的「校验器」就是 `STYLE_GUIDE.md`，智能体通过阅读和比对来执行检查。

**示例 2：文档编辑流程**（适用于包含代码的 Skill）：

```markdown  theme={null}
## 文档编辑流程

1. 修改 `word/document.xml`
2. **立即校验**：`python ooxml/scripts/validate.py unpacked_dir/`
3. 若校验失败：
   - 仔细查看错误信息
   - 修复 XML 中的问题
   - 重新运行校验
4. **仅在校验通过后继续**
5. 重新打包：`python ooxml/scripts/pack.py unpacked_dir/ output.docx`
6. 测试输出文档
```

校验循环能够尽早捕获错误。

## 内容编写规范

### 避免包含时效性信息

不要在文档中包含会随时间过时的信息：

**反面示例：包含时效性信息**（日后会变成错误信息）：

```markdown  theme={null}
如果你在 2025 年 8 月之前执行此操作，请使用旧版 API。
在 2025 年 8 月之后，请使用新版 API。
```

**正面示例**（使用「旧版模式」折叠区块）：

```markdown  theme={null}
## 当前方法

使用 v2 API 端点：`api.example.com/v2/messages`

## 旧版模式

<details>
<summary>传统 v1 API（已于 2025-08 弃用）</summary>

v1 API 曾使用：`api.example.com/v1/messages`

该端点现已停止支持。
</details>
```

「旧版模式」区块既能保留历史背景，又不会干扰主干内容。

### 保持术语一致

选定一个术语并在整个 Skill 中始终如一地使用：

**正面 - 保持一致**：

* 始终使用「API 端点」（API endpoint）
* 始终使用「字段」（field）
* 始终使用「提取」（extract）

**反面 - 前后不一**：

* 混用「API 端点」「URL」「API 路由」「路径」
* 混用「字段」「输入框」「元素」「控件」
* 混用「提取」「拉取」「获取」「检索」

术语一致有助于智能体准确理解并严格遵循指令。

## 常见编写模式

### 模板模式

为输出格式提供模板，并根据实际需求调整严格程度。

**严格要求场景**（如 API 响应或固定数据格式）：

````markdown  theme={null}
## 报告结构

务必严格遵循以下模板结构：

```markdown
# [分析标题]

## 执行摘要
[一段话概括核心发现]

## 关键发现
- 发现 1 及支撑数据
- 发现 2 及支撑数据
- 发现 3 及支撑数据

## 建议措施
1. 具体且可执行的建议
2. 具体且可执行的建议
```
````

**灵活引导场景**（允许结合实际灵活调整）：

````markdown  theme={null}
## 报告结构

以下是推荐的默认格式，可根据分析内容自行判断调整：

```markdown
# [分析标题]

## 执行摘要
[概览]

## 关键发现
[根据实际发现调整小节]

## 建议措施
[结合具体场景定制]
```

可根据具体分析类型按需增删章节。
````

### 示例模式

对于输出质量高度依赖示例参考的 Skill，可以像常规提示词工程一样提供「输入 / 输出」配对示例：

````markdown  theme={null}
## 提交信息格式

参照以下示例生成 commit message：

**示例 1：**
输入：Added user authentication with JWT tokens
输出：
```
feat(auth): implement JWT-based authentication

Add login endpoint and token validation middleware
```

**示例 2：**
输入：Fixed bug where dates displayed incorrectly in reports
输出：
```
fix(reports): correct date formatting in timezone conversion

Use UTC timestamps consistently across report generation
```

**示例 3：**
输入：Updated dependencies and refactored error handling
输出：
```
chore: update dependencies and refactor error handling

- Upgrade lodash to 4.17.21
- Standardize error response format across endpoints
```

遵循此风格：`type(scope): 简短描述`，随后附上详细说明。
````

相比单纯的文字描述，示例能让智能体更清晰地理解期望的风格与详略程度。

### 条件分支工作流模式

引导智能体处理关键决策分支：

```markdown  theme={null}
## 文档修改工作流

1. 判断修改类型：

   **创建新内容？** → 遵循下方的「创建工作流」
   **编辑现有内容？** → 遵循下方的「编辑工作流」

2. 创建工作流：
   - 使用 docx-js 库
   - 从零构建文档
   - 导出为 .docx 格式

3. 编辑工作流：
   - 解包现有文档
   - 直接修改 XML
   - 每次修改后执行校验
   - 完成后重新打包
```

<Tip>
  如果工作流变得庞大或包含大量复杂步骤，请考虑将其拆入独立文件中，并指示智能体根据手头任务读取对应的文件。
</Tip>

## 评估与迭代

### 评估先行

**在编写大量说明文档之前，先构建评估用例（Evaluations）**。这能确保你的 Skill 解决的是真实存在的问题，而不是凭空臆想的需求。

**评估驱动开发（Evaluation-driven development）：**

1. **识别能力缺口**：在不加载 Skill 的情况下让智能体运行代表性任务，记录具体失败点或缺失的上下文
2. **构建评估用例**：针对这些缺口构建三个测试场景
3. **建立基线**：测量智能体在无 Skill 时的表现基线
4. **编写最小指令**：仅编写足以弥补缺口并通过评估的最精简内容
5. **持续迭代**：执行评估，与基线对比并打磨优化

这种方法能确保你在解决实际问题，而不是提前为可能永远不会出现的需求做过度设计。

**评估用例结构**：

```json  theme={null}
{
  "skills": ["pdf-processing"],
  "query": "从这个 PDF 文件中提取所有文本并保存到 output.txt",
  "files": ["test-files/document.pdf"],
  "expected_behavior": [
    "使用合适的 PDF 处理库或命令行工具成功读取该 PDF 文件",
    "提取文档所有页面的文本内容，不遗漏任何页面",
    "将提取的文本以清晰易读的格式保存到名为 output.txt 的文件中"
  ]
}
```

<Note>
  该示例展示了一种配合简单测试评分标准的数据驱动评估方式。目前我们尚未提供内置工具来运行此类评估，用户可自行搭建评估系统。评估结果是衡量 Skill 有效性的唯一事实依据（Source of Truth）。
</Note>

### 与智能体协作迭代开发 Skill

最高效的 Skill 开发流程正是让智能体自身参与其中。你可以与一个智能体实例（「Agent A」）协作创建 Skill，再将其交给其他实例（「Agent B」）使用。Agent A 帮你设计和打磨指令，Agent B 则在真实任务中测试这些指令。这种方式之所以奏效，是因为底层模型既理解如何编写高效的智能体指令，也清楚智能体在执行任务时真正需要什么信息。

**创建新 Skill：**

1. **先不用 Skill 完成一次任务**：通过常规对话提示与 Agent A 共同解决一个实际问题。在协作过程中，你会自然地补充背景上下文、说明偏好并传授流程经验。留意哪些信息是你反复提供的。

2. **提炼可复用模式**：任务完成后，梳理你刚才提供的哪些上下文对未来同类任务同样有价值。

   **示例**：如果你刚完成一次 BigQuery 分析，你可能向它提供了表名、字段定义、过滤规则（例如「始终排除测试账号」）以及常见查询模式。

3. **让 Agent A 创建 Skill**：「创建一个 Skill，把我们刚才这套 BigQuery 分析模式沉淀下来。包含表结构、命名规范，以及过滤测试账号的规则。」

   <Tip>
     现代智能体原生理解 Skill 的格式与结构。你不需要专门的系统提示词或「writing skills」技能也能让它帮你创建 Skill。只需直接让智能体创建一个 Skill，它就会生成结构规范的 `SKILL.md`（包含恰当的 frontmatter 与正文内容）。
   </Tip>

4. **审视精简度**：检查 Agent A 是否加入了不必要的解释。例如要求它：「删掉关于 win rate（赢单率）含义的解释——智能体已经知道这个概念了。」

5. **优化信息架构**：让 Agent A 更合理地组织内容。例如：「重新组织结构，把表结构放到单独的参考文件里，以后我们可能还会增加更多表。」

6. **在同类任务上测试**：用加载了该 Skill 的 Agent B（全新实例）处理相关用例。观察 Agent B 能否找到正确信息、准确应用规则并顺利完成任务。

7. **基于观察结果迭代**：如果 Agent B 遇到困难或遗漏了某项要求，带着具体问题回到 Agent A：「智能体在使用这个 Skill 时，忘记按 Q4 日期进行过滤了。我们是不是应该加一节日期过滤模式的说明？」

**迭代优化现有 Skill：**

改进已有 Skill 时同样延续这一分层协作模式。你在以下三个环节之间循环往复：

* **与 Agent A 协作**（协助打磨 Skill 的专家）
* **使用 Agent B 测试**（加载该 Skill 执行真实工作的智能体）
* **观察 Agent B 的行为**，并将洞察反馈给 Agent A

1. **在真实工作流中使用 Skill**：给加载了 Skill 的 Agent B 分配实际工作任务，而非人工编造的测试题

2. **观察 Agent B 的行为**：记录它在哪里卡住、哪里成功，或做出了哪些出乎意料的选择

   **观察示例**：「当我让 Agent B 生成区域销售报告时，它写出了查询语句，但忘记过滤测试账号，尽管 Skill 里已经提到了这条规则。」

3. **回到 Agent A 寻求改进**：把当前的 `SKILL.md` 和你观察到的现象分享给 Agent A，并提问：「我注意到让 Agent B 做区域报告时它忘了过滤测试账号。Skill 里虽然提到了过滤规则，是不是写得不够醒目？」

4. **审阅 Agent A 的建议**：Agent A 可能会建议调整结构以突出关键规则、改用更强硬的措辞（如将「总是过滤」改为「必须过滤 / MUST filter」），或重构工作流章节。

5. **应用修改并测试**：采纳 Agent A 的优化建议更新 Skill，然后用 Agent B 在类似请求上再次测试

6. **根据实际使用持续循环**：随着新场景的出现不断重复这一「观察—改进—测试」循环。每次迭代都基于智能体的真实表现，而非主观臆测。

**收集团队反馈：**

1. 将 Skill 分享给团队成员并观察他们的实际使用情况
2. 追问：Skill 是否在预期时机被触发？指令是否清晰？还缺少什么内容？
3. 吸纳反馈，弥补个人使用习惯带来的盲区

**该方法行之有效的原因**：Agent A 理解智能体的需求，你提供领域专业知识，Agent B 通过真实使用暴露缺口，而迭代优化则让 Skill 基于可观测的行为不断演进，而非依赖猜测。

### 观察智能体如何导航 Skill

在迭代 Skill 时，密切留意智能体在实践中的真实使用路径。重点观察：

* **意料之外的探索路径**：智能体是否按你没预料到的顺序读取文件？这可能意味着你的目录结构不如你以为的那么直观
* **被遗漏的关联**：智能体是否未能顺着引用去读取重要文件？你的链接可能需要写得更明确、更醒目
* **对特定章节的过度依赖**：如果智能体反复读取同一个文件，不妨考虑是否应该把这部分内容直接放入主 `SKILL.md`
* **被忽略的内容**：如果智能体从未访问过某个打包文件，它可能是多余的，或者在主指令中缺少清晰指引

请基于这些实际观察而非主观假设来进行迭代。Skill 元数据中的 `name` 和 `description` 尤为关键，智能体会据此判断是否针对当前任务触发该 Skill。务必确保它们清晰准确地描述了 Skill 的功能与适用时机。

## 应避免的反模式

### 避免使用 Windows 风格路径

即使在 Windows 环境下，文件路径中也应始终使用正斜杠：

* ✓ **推荐**：`scripts/helper.py`、`reference/guide.md`
* ✗ **避免**：`scripts\helper.py`、`reference\guide.md`

Unix 风格路径可在所有平台上通用，而 Windows 风格路径会在 Unix 系统上引发错误。

### 避免提供过多选项

除非确实必要，否则不要同时给出多种实现方案：

````markdown  theme={null}
**反面示例：选择过多**（令人困惑）：
「你可以使用 pypdf，或者 pdfplumber，或者 PyMuPDF，或者 pdf2image，或者……」

**正面示例：给出默认方案**（附带兜底替代）：
「使用 pdfplumber 提取文本：
```python
import pdfplumber
```

对于需要 OCR 的扫描版 PDF，则改用 pdf2image 配合 pytesseract。」
````

## 进阶：包含可执行代码的 Skill

以下章节聚焦于包含可执行脚本的 Skill。如果你的 Skill 仅包含 Markdown 指令，可直接跳至[有效 Skill 检查清单](#有效-skill-检查清单)。

### 自行处理，不要甩锅

为 Skill 编写脚本时，应当显式处理各种错误情况，而不是把问题抛给智能体去解决。

**正面示例：显式处理错误**：

```python  theme={null}
def process_file(path):
    """处理文件；若文件不存在则自动创建。"""
    try:
        with open(path) as f:
            return f.read()
    except FileNotFoundError:
        # 创建包含默认内容的文件，而不是直接报错失败
        print(f"未找到文件 {path}，正在创建默认文件")
        with open(path, 'w') as f:
            f.write('')
        return ''
    except PermissionError:
        # 提供替代返回值，而不是直接报错失败
        print(f"无法访问 {path}，使用默认值")
        return ''
```

**反面示例：直接甩锅给智能体**：

```python  theme={null}
def process_file(path):
    # 直接失败，让智能体自己想办法
    return open(path).read()
```

配置参数也应当有理有据并附带清晰注释，避免出现「巫毒常量（voodoo constants）」（Ousterhout 法则）。如果你自己都不知道某个值的合理依据，智能体又该如何确定它？

**正面示例：自文档化配置**：

```python  theme={null}
# HTTP 请求通常在 30 秒内完成
# 较长的超时时间用于兼容慢速网络连接
REQUEST_TIMEOUT = 30

# 3 次重试在可靠性与响应速度之间取得平衡
# 大多数瞬时故障在第二次重试时即可恢复
MAX_RETRIES = 3
```

**反面示例：魔数（Magic numbers）**：

```python  theme={null}
TIMEOUT = 47  # 为什么是 47？
RETRIES = 5   # 为什么是 5？
```

### 提供实用工具脚本

即使智能体有能力自己编写脚本，预置脚本依然具备显著优势：

**工具脚本的优势**：

* 比现场生成的代码更可靠
* 节省 token（无需把代码放进上下文）
* 节省时间（无需等待代码生成）
* 确保跨次使用行为一致

<img src="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=4bbc45f2c2e0bee9f2f0d5da669bad00" alt="将可执行脚本与指令文件打包在一起" data-og-width="2048" width="2048" data-og-height="1154" height="1154" data-path="images/agent-skills-executable-scripts.png" data-optimize="true" data-opv="3" srcset="https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=280&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=9a04e6535a8467bfeea492e517de389f 280w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=560&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=e49333ad90141af17c0d7651cca7216b 560w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=840&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=954265a5df52223d6572b6214168c428 840w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=1100&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=2ff7a2d8f2a83ee8af132b29f10150fd 1100w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=1650&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=48ab96245e04077f4d15e9170e081cfb 1650w, https://mintcdn.com/anthropic-claude-docs/4Bny2bjzuGBK7o00/images/agent-skills-executable-scripts.png?w=2500&fit=max&auto=format&n=4Bny2bjzuGBK7o00&q=85&s=0301a6c8b3ee879497cc5b5483177c90 2500w" />

上图展示了可执行脚本如何与指令文件协同工作。指令文件（`forms.md`）引用了脚本，智能体无需将脚本内容加载到上下文即可直接执行。

**重要区分**：请在指令中明确告诉智能体应当：

* **执行脚本**（最常见）：「运行 `analyze_form.py` 提取字段」
* **作为参考阅读**（适用于复杂逻辑）：「参见 `analyze_form.py` 了解字段提取算法」

对于大多数工具脚本而言，直接执行是首选，因为这样更可靠且更高效。脚本执行机制的详细信息，请参阅下文的[运行环境](#运行环境)一节。

**示例**：

````markdown  theme={null}
## 工具脚本

**analyze_form.py**：从 PDF 中提取所有表单字段

```bash
python scripts/analyze_form.py input.pdf > fields.json
```

输出格式：
```json
{
  "field_name": {"type": "text", "x": 100, "y": 200},
  "signature": {"type": "sig", "x": 150, "y": 500}
}
```

**validate_boxes.py**：检查是否存在重叠的边界框

```bash
python scripts/validate_boxes.py fields.json
# 返回："OK" 或列出冲突项
```

**fill_form.py**：将字段值写入 PDF

```bash
python scripts/fill_form.py input.pdf fields.json output.pdf
```
````

### 善用视觉分析

当输入内容可以渲染为图像时，让智能体直接进行视觉分析：

````markdown  theme={null}
## 表单布局分析

1. 将 PDF 转换为图像：
   ```bash
   python scripts/pdf_to_images.py form.pdf
   ```

2. 分析每一页图像以识别表单字段
3. 智能体可以直观地看到字段的位置和类型
````

<Note>
  在本示例中，你需要自行编写 `pdf_to_images.py` 脚本。
</Note>

智能体的视觉理解能力有助于把握版面布局与结构。

### 生成可校验的中间输出

当智能体执行复杂、开放式的任务时，难免会犯错。「规划—校验—执行（plan-validate-execute）」模式能让智能体先以结构化格式生成执行计划，再用脚本校验该计划，最后再真正执行，从而尽早拦截错误。

**示例**：假设你要求智能体根据电子表格更新 PDF 中的 50 个表单字段。如果不经校验，它可能会引用不存在的字段、写入冲突的值、漏掉必填字段，或者错误地应用更新。

**解决方案**：采用上文展示的工作流模式（PDF 表单填写），并在应用修改前引入一个中间文件 `changes.json` 进行校验。工作流随之变为：分析 → **生成计划文件** → **校验计划** → 执行 → 验证。

**该模式行之有效的原因：**

* **尽早捕获错误**：校验会在修改真正落地前发现问题
* **可机读验证**：脚本提供客观、确定的检查结果
* **可逆规划**：智能体可以在不触碰原始文件的情况下反复打磨计划
* **调试清晰**：错误信息可直接指向具体出错位置

**适用场景**：批量操作、破坏性变更、复杂校验规则、高风险操作。

**实现建议**：让校验脚本输出详尽且具体的报错信息，例如「未找到字段 'signature\_date'。可用字段：customer\_name, order\_total, signature\_date\_signed」，从而帮助智能体快速修复问题。

### 软件包依赖

Skill 运行在具有平台特定限制的代码执行环境中：

* **claude.ai**：可以从 npm 和 PyPI 安装软件包，并从 GitHub 仓库拉取代码
* **Anthropic API**：无网络访问权限，且不支持运行时安装软件包

请在 `SKILL.md` 中列出所需的软件包，并在[代码执行工具文档](https://platform.claude.com/docs/en/agents-and-tools/tool-use/code-execution-tool)中确认它们可用。

### 运行环境

Skill 运行在具备文件系统访问权限、bash 命令以及代码执行能力的环境中。关于该架构的概念说明，请参阅概览中的 [Skills 架构](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#the-skills-architecture)。

**这对你的编写方式有何影响：**

**智能体如何访问 Skill：**

1. **元数据预加载**：启动时，所有 Skill 的 YAML frontmatter 中的名称与描述会被加载进系统提示词
2. **文件按需读取**：智能体仅在需要时通过文件读取工具从文件系统获取 `SKILL.md` 及其他文件
3. **脚本高效执行**：工具脚本可通过 bash 直接运行，无需把完整源码加载进上下文，只有脚本输出会消耗 token
4. **大文件无常驻上下文开销**：参考文件、数据集或文档在真正被读取前不会消耗任何上下文 token

* **文件路径很重要**：智能体像浏览普通文件系统一样导航你的 Skill 目录。请使用正斜杠（`reference/guide.md`），不要使用反斜杠
* **文件命名要见名知意**：使用能表明内容的名称，如 `form_validation_rules.md`，而非 `doc2.md`
* **按可发现性组织目录**：按领域或功能划分目录结构
  * 推荐：`reference/finance.md`、`reference/sales.md`
  * 避免：`docs/file1.md`、`docs/file2.md`
* **打包完备资源**：可放心附带完整的 API 文档、大量示例与大型数据集；只要未被访问，就不会产生上下文负担
* **确定性操作优先使用脚本**：直接编写 `validate_form.py`，而不是让智能体临时生成校验代码
* **明确执行意图**：
  * 「运行 `analyze_form.py` 提取字段」（执行）
  * 「参见 `analyze_form.py` 了解提取算法」（作为参考阅读）
* **测试文件访问模式**：通过真实请求测试，验证智能体能否顺利导航你的目录结构

**示例：**

```
bigquery-skill/
├── SKILL.md（概览，指向各参考文件）
└── reference/
    ├── finance.md（收入指标）
    ├── sales.md（销售漏斗数据）
    └── product.md（用量分析）
```

当用户询问收入问题时，智能体读取 `SKILL.md`，看到指向 `reference/finance.md` 的引用，随后通过 bash 仅读取该文件。`sales.md` 和 `product.md` 仍留在文件系统中，直到被需要时才加载，此前消耗零上下文 token。这种基于文件系统的模型正是实现渐进式披露的基础——智能体能够自主导航并按每次任务的实际需求精准加载内容。

关于技术架构的完整细节，请参阅 Skills 概览中的 [Skill 工作原理](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#how-skills-work)。

### MCP 工具引用

如果你的 Skill 使用了 MCP（Model Context Protocol）工具，请始终使用完全限定名称（fully qualified tool name），以避免「tool not found（未找到工具）」错误。

**格式**：`ServerName:tool_name`

**示例**：

```markdown  theme={null}
使用 BigQuery:bigquery_schema 工具获取表结构。
使用 GitHub:create_issue 工具创建 Issue。
```

其中：

* `BigQuery` 和 `GitHub` 是 MCP 服务器名称
* `bigquery_schema` 和 `create_issue` 是对应服务器下的工具名称

如果不加服务器前缀，智能体可能无法定位到工具，尤其是在同时挂载了多个 MCP 服务器时。

### 不要假设工具已安装

不要理所当然地认为某些软件包已经预先安装：

````markdown  theme={null}
**反面示例：假设已安装**：
「使用 pdf 库处理该文件。」

**正面示例：明确声明依赖**：
「安装所需软件包：`pip install pypdf`

然后使用它：
```python
from pypdf import PdfReader
reader = PdfReader("file.pdf")
```」
````

## 技术说明

### YAML Frontmatter 要求

`SKILL.md` 的 frontmatter 必须包含 `name`（最多 64 个字符）和 `description`（最多 1024 个字符）字段。完整结构说明请参阅 [Skills 概览](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#skill-structure)。

### Token 预算

将 `SKILL.md` 正文控制在 500 行以内以获得最佳性能。如果内容超出该限制，请使用前文介绍的渐进式披露模式将其拆分至独立文件中。架构细节请参阅 [Skills 概览](https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview#how-skills-work)。

## 有效 Skill 检查清单

在分享 Skill 之前，请逐项核对：

### 核心质量

* [ ] 描述具体明确且包含关键触发词
* [ ] 描述同时涵盖了 Skill 的功能与使用时机
* [ ] `SKILL.md` 正文在 500 行以内
* [ ] 附加细节已拆入独立文件（如有需要）
* [ ] 不包含时效性信息（或已放入「旧版模式」区块）
* [ ] 全文术语保持一致
* [ ] 示例具体详实，而非流于抽象
* [ ] 文件引用深度仅为一层
* [ ] 合理运用了渐进式披露模式
* [ ] 工作流具备清晰有序的步骤

### 代码与脚本

* [ ] 脚本直接解决问题，而非甩锅给智能体
* [ ] 错误处理显式且具有可操作提示
* [ ] 不存在「巫毒常量」（所有数值均经过合理说明）
* [ ] 指令中已列出所需软件包并确认可用
* [ ] 脚本具备清晰的使用说明文档
* [ ] 不包含 Windows 风格路径（全部使用正斜杠）
* [ ] 关键操作配有校验/验证步骤
* [ ] 对质量要求高的任务设置了反馈循环

### 测试

* [ ] 至少创建了三个评估用例
* [ ] 已在 Haiku、Sonnet 与 Opus 上完成测试
* [ ] 已在真实使用场景中测试验证
* [ ] 已吸纳团队反馈（如适用）

## 下一步

<CardGroup cols={2}>
  <Card title="开始使用 Agent Skills" icon="rocket" href="https://platform.claude.com/docs/en/agents-and-tools/agent-skills/quickstart">
    创建你的第一个 Skill
  </Card>

  <Card title="在 Claude Code 中使用 Skills" icon="terminal" href="https://code.claude.com/docs/en/skills">
    在 Claude Code 中创建与管理 Skills
  </Card>

  <Card title="通过 API 使用 Skills" icon="code" href="https://platform.claude.com/docs/en/build-with-claude/skills-guide">
    以编程方式上传并调用 Skills
  </Card>
</CardGroup>
