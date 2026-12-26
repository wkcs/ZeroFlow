# Gemini CLI 工具映射

技能通常以动作来表述要求（例如“派发一个子智能体”、“创建待办事项”、“读取文件”）。在 Gemini CLI 中，这些动作对应到下表中的具体工具。

| 技能请求的动作 | Gemini CLI 等效实现 |
|----------------|---------------------|
| 读取文件 | `read_file` |
| 一次读取多个文件 | `read_many_files` |
| 创建新文件 | `write_file` |
| 编辑文件 | `replace` |
| 运行 shell 命令 | `run_shell_command` |
| 搜索文件内容 | `grep_search` |
| 按名称查找文件 | `glob` |
| 列出文件与子目录 | `list_directory` |
| 抓取 URL | `web_fetch` |
| 搜索网页 | `google_web_search` |
| 调用技能 | `activate_skill` |
| 派发子智能体（`Subagent (general-purpose):` 模板） | 调用 `invoke_agent` 并设置 `agent_name: "generalist"`（可通过 `@generalist` 对话快捷语法调用——参见[子智能体支持](#子智能体支持)） |
| 多个并行派发 | 在同一条响应中发起多次 `invoke_agent` 调用 |
| 任务跟踪（“创建待办”、“标记完成”） | 当暴露该工具时使用 `write_todos`（状态值：`pending`、`in_progress`、`completed`、`cancelled`、`blocked`） |

## 指令文件

当技能提到“你的指令文件（your instructions file）”时，在 Gemini CLI 中指的就是 **`GEMINI.md`**。Gemini CLI 会按层级加载 `GEMINI.md`：位于 `~/.gemini/GEMINI.md` 的全局文件、工作区目录及其祖先目录中的项目级文件，以及当工具访问某子目录文件时加载该子目录下的 `GEMINI.md` 文件。

## 个人技能目录

用户级技能位于 **`~/.gemini/skills/`**，同时 **`~/.agents/skills/`** 作为跨运行时别名目录（与 Codex 和 Copilot CLI 共享）。当同一作用域下两个目录同时存在时，`.agents/skills/` 优先。每个技能都是一个子目录，内含一个带有 `name` 和 `description` frontmatter 的 `SKILL.md` 文件。

## 子智能体支持

Gemini CLI 通过 `invoke_agent` 工具派发子智能体，该工具接收 `agent_name` 和 `prompt` 参数。同样的派发也提供了对话快捷语法：输入 `@generalist <prompt>` 等价于以 `agent_name: "generalist"` 调用 `invoke_agent`。内置智能体名称包括 `generalist`、`cli_help`、`codebase_investigator`，以及（在启用浏览器工具时）`browser_agent`。

技能在以 `Subagent (general-purpose):` 派发时，要么引用一个提示词模板文件（例如 `superpowers:subagent-driven-development` 的 `./implementer-prompt.md`），要么直接提供内联提示词。在 Gemini CLI 中的对应方式如下：

| 技能派发形式 | Gemini CLI 等效实现 |
|--------------|---------------------|
| 引用 `*-prompt.md` 模板（implementer、task-reviewer、code-reviewer 等） | 先填充模板，然后以 `agent_name: "generalist"` 和填充后的提示词调用 `invoke_agent` |
| 引用 `superpowers:requesting-code-review` 的 `./code-reviewer.md` | 以 `agent_name: "generalist"` 和填充后的评审模板调用 `invoke_agent` |
| 内联提示词（未引用模板） | 以 `agent_name: "generalist"` 和你的内联提示词调用 `invoke_agent` |

### 提示词填充

技能提供的提示词模板中包含类似 `{WHAT_WAS_IMPLEMENTED}` 或 `[FULL TEXT of task]` 的占位符。在将完整提示词传递给 `invoke_agent` 之前，必须填充所有占位符。提示词模板本身包含了该智能体的角色、评审标准以及预期输出格式——子智能体会严格遵循模板。

### 并行派发

Gemini CLI 支持并行派发子智能体。在同一条响应中发起多次 `invoke_agent` 调用（或在一条提示词中多次使用 `@generalist` 调用），即可让彼此独立的子智能体工作并发执行。存在依赖关系的任务应保持顺序执行，但不要仅仅为了让历史记录看起来更简单就把独立的子智能体任务强行串行化。

## 其他 Gemini CLI 工具

以下工具为 Gemini CLI 所特有：

| 工具 | 用途 |
|------|------|
| `get_internal_docs` | 查阅 Gemini CLI 内置文档 |
| `ask_user` | 向用户提出结构化问题（文本 / 单选 / 多选） |
| `enter_plan_mode` / `exit_plan_mode` | 切入与退出只读规划模式 |
| `update_topic` | 更新当前对话的主题 / 战略意图元数据 |
| `complete_task` | 标记 Gemini 子智能体已完成任务，并将结果返回给父级智能体 |
| `tracker_create_task`、`tracker_update_task`、`tracker_get_task`、`tracker_list_tasks`、`tracker_add_dependency`、`tracker_visualize` | 支持依赖关系与可视化展示的增强型任务跟踪器 |
| `read_mcp_resource`、`list_mcp_resources` | 访问 MCP 资源 |
