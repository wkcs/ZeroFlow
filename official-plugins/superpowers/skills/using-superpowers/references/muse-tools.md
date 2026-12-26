# Muse 工具映射

技能通常以动作来表述要求（例如“派发一个子智能体”、“创建待办事项”、“读取文件”）。在 Muse 中，这些动作对应到下表中的具体工具。

| 技能请求的动作 | Muse 等效实现 |
|----------------|---------------|
| 读取文件 | `read_file` |
| 读取多个文件 | `read_file`（多次调用）或 `search` |
| 创建新文件 | `write_file` |
| 编辑文件 | `edit_file` |
| 运行 shell 命令 | `bash` |
| 搜索文件内容 | `search` |
| 按名称查找文件 | 带 `glob` 参数的 `search` |
| 抓取 URL | `web_fetch` |
| 搜索网页 | `web_search` |
| 调用技能 | 对 `skills/<name>/SKILL.md` 调用 `read_file`，或调用 `read_skill` |
| 派发子智能体（`Subagent (general-purpose):` 模板） | 使用填充后的提示词调用 `subagent_spawn` |
| 任务跟踪（“创建待办”、“标记完成”） | `write_todos` 或通过 `bash` 维护任务文件 |
| 向用户提问 | `request_user_input` |

## 指令文件

当技能提到“你的指令文件（your instructions file）”时，在 Muse 中指的是项目根目录下的 **`CLAUDE.md`** 或 **`AGENTS.md`**。若配置了层级加载，Muse 会按层级读取这些文件。

## 技能调用

Muse 使用 `read_skill` 加载技能：传入技能目录中显示的技能 ID 或路径（或直接读取其 `SKILL.md`）。引导技能（`using-superpowers`）已在 `SessionStart` 阶段通过插件钩子自动注入——你当前已经在遵循它，无需重复加载。

## 派发子智能体

使用 `subagent_spawn` 将工作委派给隔离的子智能体。在派发前先填充提示词模板（例如 `implementer-prompt.md`、`task-reviewer-prompt.md`）。如果没有可用的子智能体工具，请在当前会话中内联完成工作，切勿臆造不存在的工具调用。

## 任务跟踪

使用 `write_todos` 进行检查清单跟踪。为技能检查清单中的每一项创建一条 todo，并在推进过程中更新为 `in_progress` / `completed`。如果 `write_todos` 不可用，请通过 `write_file` / `edit_file` 维护一个 Markdown 任务文件。
