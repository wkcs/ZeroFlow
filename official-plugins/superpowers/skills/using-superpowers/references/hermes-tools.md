# Hermes Agent 工具映射

技能通常以动作来表述要求（例如“派发一个子智能体”、“创建待办事项”、“读取文件”）。在 Hermes Agent 中，这些动作对应到下表中的具体工具。

## 工具映射

| 技能请求的动作 | Hermes 工具 |
|---|---|
| 读取文件 | `read_file` |
| 创建新文件 | `write_file` |
| 编辑文件（定点补丁） | `patch` |
| 运行 shell 命令 | `terminal` |
| 搜索文件内容 | `search_files` |
| 按名称查找文件 | 使用 `terminal` 执行 `find` |
| 抓取 URL / 读取网页 | `web_extract(urls=[...])` |
| 搜索网页 | `web_search(query=...)` |
| 派发子智能体 | `delegate_task(goal=..., context=..., role="leaf")` |
| 任务跟踪 | `todo` 工具 |
| 调用技能 | `skill_view("superpowers:skill-name")` |

## 指令文件

当技能提到“你的指令文件（your instructions file）”时，在 Hermes Agent 中指的是项目目录下的 **`AGENTS.md`**，或者是位于 `~/.hermes/SOUL.md` 的全局 **`SOUL.md`**。

## 调用技能

Hermes Agent 提供了 `skills` 工具集，包含 `skill_view` 和 `skills_list` 工具。
要调用某个 superpowers 技能，请使用：

```
skill_view("superpowers:brainstorming")
skill_view("superpowers:test-driven-development")
```

如果 `skill_view` 找不到某个 superpowers 技能（在插件尚未将其完全注册前，它可能未出现在目录中），请回退到直接读取其 `SKILL.md` 文件：

```
read_file(path="~/.hermes/plugins/superpowers/skills/<skill-name>/SKILL.md")
```

该回退机制与其他不具备原生技能加载能力的操作环境一致。

## 派发子智能体

使用 `delegate_task` 启动隔离的子智能体，用于并行或串行的工作流：

```
delegate_task(goal="...", context="...", role="leaf")
```

如果 `delegate_task` 不可用，请在当前会话中内联完成该工作，切勿臆造不存在的工具调用。

## 任务跟踪

使用 `todo` 工具跟踪会话内的任务。对于多智能体任务看板，如果可用则使用 `hermes kanban` CLI。旧文档中提到的 `TodoWrite` 均视为上述任务跟踪动作。
