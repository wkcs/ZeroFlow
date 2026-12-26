# Antigravity CLI（`agy`）工具映射

技能通常以动作来表述要求（例如“派发一个子智能体”、“创建待办事项”、“读取文件”）。在 Antigravity CLI（`agy`）中，这些动作对应到下表中的具体工具。

| 技能请求的动作 | Antigravity CLI 等效实现 |
|----------------|--------------------------|
| 派发子智能体（`Subagent (general-purpose):` 模板） | 使用 `invoke_subagent` 并指定内置 `TypeName` —— 全能力工作用 `self`，只读调研用 `research` |
| 任务跟踪（“创建待办”、“标记完成”） | **任务产物（task artifact）** —— 调用 `write_to_file` 并设置 `IsArtifact: true` 及 `ArtifactType: "task"`（详见[任务跟踪](#任务跟踪)）。**切勿**使用 `manage_task`，它用于管理后台进程。 |

## 任务跟踪

Antigravity **没有独立的 todo 工具**（`manage_task` 用于管理后台进程——`list`/`kill`/`status`/`send_input`——它*不是*任务清单）。当技能要求创建待办列表或跟踪任务时，请维护一个**任务产物（task artifact）**：使用 `write_to_file`（设置 `IsArtifact: true`、`ArtifactMetadata.ArtifactType: "task"`）保存一个 Markdown 检查清单，并在推进过程中使用 `replace_file_content` / `multi_replace_file_content` 进行更新。

在任何多步骤任务开始时，创建一个任务产物列出计划中的每一步。每完成一步，就编辑该产物将其标记为已完成（`- [x]`）。如果计划发生变化，同步更新检查清单。请始终保持清单处于最新状态——它是剩余工作量的唯一真相源；当对话变得很长时，在开始每一步之前重新阅读该清单。
