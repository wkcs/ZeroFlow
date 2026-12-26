---
name: using-git-worktrees
description: 当开始需要与当前工作区隔离的特性开发，或在执行实现计划之前使用
---

# 使用 Git Worktrees

## 概述

确保开发工作在隔离的工作区中进行。优先使用当前平台原生的 worktree 工具；仅当没有原生工具可用时，才回退到手动创建 git worktree。

**核心原则：** 先探测现有隔离环境，再优先用原生工具，最后才回退到 git 命令。切勿与运行环境工具体系对抗。

**开始时声明：** “我正在使用 `using-git-worktrees` 技能来配置隔离工作区。”

## 第 0 步：探测现有隔离环境

**在创建任何东西之前，先检查自己是否已经处于隔离工作区中。**

```bash
GIT_DIR=$(cd "$(git rev-parse --git-dir)" 2>/dev/null && pwd -P)
GIT_COMMON=$(cd "$(git rev-parse --git-common-dir)" 2>/dev/null && pwd -P)
BRANCH=$(git branch --show-current)
START_HEAD=$(git rev-parse --verify HEAD 2>/dev/null || echo unborn)
printf 'GIT_DIR=%s\nGIT_COMMON=%s\nBRANCH=%s\nSTART_HEAD=%s\n' "$GIT_DIR" "$GIT_COMMON" "$BRANCH" "$START_HEAD"
```

把打印出的 `START_HEAD`（`<START_HEAD>`）记在明显位置，以防第 1a 步中原生工具新建了 worktree 时需要核对基线。

**子模块防护检查：** 在得出“已位于 worktree 中”的结论之前，先确认当前并非处于 git submodule（子模块）内：

```bash
# 如果该命令返回了路径，说明你处于 submodule 中，而非 worktree——按普通仓库处理
git rev-parse --show-superproject-working-tree 2>/dev/null
```

**如果 `GIT_DIR != GIT_COMMON`（且不是 submodule）：** 说明你已经处于一个关联工作树（linked worktree）中。直接跳到第 2 步（项目初始化）。**切勿**再套娃创建另一个 worktree。

按分支状态汇报：
- 处于具名分支：“已位于隔离工作区 `<path>`，当前分支为 `<name>`。”
- 处于游离 HEAD：“已位于隔离工作区 `<path>`（游离 HEAD，由外部托管）。收尾时需创建新分支。”

**如果 `GIT_DIR == GIT_COMMON`（或处于 submodule 中）：** 说明你处于普通仓库检出目录中。

用户是否在你的指令文件中已经声明了他们的 worktree 偏好？如果没有，在创建 worktree 前先征询同意：

> “需要我为你创建一个隔离的 worktree 吗？这可以保护你当前分支免受改动影响。”

如果指令中已有明确偏好，直接遵从且无需再问。如果用户拒绝，则在当前目录原地开展工作并跳至第 2 步。

## 第 1 步：创建隔离工作区

**你有两种机制，按以下顺序依次尝试。**

### 1a. 原生 Worktree 工具（首选）

用户已同意使用隔离工作区（第 0 步授权）。检查你当前是否已经拥有创建 worktree 的原生能力——它可能是名为 `EnterWorktree` 或 `create_worktree` 的工具、`/worktree` 命令或 `--worktree` 标志。如果有，请使用它（若该工具支持传入基准 ref 或 revision，传入 `<START_HEAD>`），随后在进入第 2 步前验证基线 commit。

原生工具会自动处理目录放置、分支创建以及后续清理。当平台提供原生工具时却手动执行 `git worktree add`，会制造出运行环境无法感知也无法管理的幽灵状态。

**在新的 worktree 中工作。** 有些工具会自动把你的会话切换进去（例如 `EnterWorktree`）；另一些工具（例如 `create_worktree`）则会把你留在原检出目录并把新路径作为返回值告诉你。下方的基线校验、第 2 步、第 3 步以及后续全部开发工作，都必须在那个新 worktree 路径下运行，而不是在你出发时的旧检出目录里。

**在第 2 步之前验证基线 commit。** 如果 `<START_HEAD>` 为 `unborn` 则跳过此检查。原生工具可能会从远端默认分支而非 `<START_HEAD>` 拉起新 worktree，从而把尚未推送的本地提交（例如刚刚写好的计划）落在了原分支。请在新 worktree 中运行：

```bash
if [ "$(git rev-parse HEAD)" != "<START_HEAD>" ]; then
    if git merge-base --is-ancestor HEAD "<START_HEAD>"; then
        git merge --ff-only "<START_HEAD>"
    elif ! git merge-base --is-ancestor "<START_HEAD>" HEAD; then
        echo "DIVERGED: worktree=$(git rev-parse --short HEAD) start=<START_HEAD>"
    fi
fi
```

如果脚本打印出 `DIVERGED:`（或者 `git merge --ff-only` 失败），立即停下来询问人类协作者应基于哪个 commit 继续，切勿擅自 reset 任何提交。否则继续第 2 步。

仅当没有任何原生 worktree 工具可用时，才进入第 1b 步。

### 1b. Git Worktree 兜底方案

**仅在第 1a 步不适用时使用** —— 即你没有可用的原生 worktree 工具。此时使用 git 手动创建 worktree。

#### 目录选择

严格按以下优先级选择目录。用户的显式偏好始终高于观测到的文件系统状态。

1. **检查你的指令文件中是否声明了偏好的 worktree 目录。** 若用户已有明确指定，直接使用且无需再问。

2. **检查项目中是否已存在本地 worktree 目录：**
   ```bash
   ls -d .worktrees 2>/dev/null     # 首选（隐藏目录）
   ls -d worktrees 2>/dev/null      # 备选
   ```
   若找到则直接使用。若两者同时存在，`.worktrees` 优先。

3. **如果没有任何其他指引**，默认使用项目根目录下的 `.worktrees/`。

#### 安全校验（仅限项目本地目录）

如果所选目录位于仓库外部（例如指令文件中声明了外部路径——在仓库外运行 `git check-ignore` 会返回退出码 128），则跳过本项检查。

**创建 worktree 之前必须验证项目本地目录已被 git 忽略**（将下方路径替换为上一步选定的本地目录，例如 `.worktrees`）：

```bash
git check-ignore -q "<project-local-worktree-dir>/"
```

**如果未被忽略（退出码 1）：** 先将其添加到 `.gitignore` 并提交该改动，然后再继续。

**为何如此关键：** 防止不小心把整个 worktree 目录内容提交进代码仓库。

#### 创建 Worktree

```bash
# 根据所选目录位置拼接工作树路径
worktree_path="$LOCATION/$BRANCH_NAME"

git worktree add "$worktree_path" -b "$BRANCH_NAME"
cd "$worktree_path"
```

**沙盒受限回退：** 如果 `git worktree add` 因权限不足失败（被沙盒策略拒绝），告知用户沙盒阻止了 worktree 创建，你改为在当前目录原地开展工作；随后直接原地执行环境初始化与基线测试。

## 第 2 步：项目初始化

自动探测技术栈并运行对应的依赖安装：

```bash
# Node.js
if [ -f package.json ]; then npm install; fi

# Rust
if [ -f Cargo.toml ]; then cargo build; fi

# Python
if [ -f requirements.txt ]; then pip install -r requirements.txt; fi
if [ -f poetry.lock ] || grep -q '\[tool\.poetry\]' pyproject.toml 2>/dev/null; then poetry install; fi

# Go
if [ -f go.mod ]; then go mod download; fi
```

## 第 3 步：验证干净基线

运行测试以确保工作区起点状态干净：

```bash
# 使用适合当前项目的测试命令
npm test / cargo test / pytest / go test ./...
```

**如果测试失败：** 汇报失败详情，并询问是继续推进还是先排查故障。

**如果测试通过：** 汇报准备就绪。

### 汇报格式

```
Worktree 已就绪：<full-path>
测试通过（<N> 项测试，0 失败）
准备开始实现 <feature-name>
```

## 速查参考

| 情况 | 处理动作 |
|---|---|
| 已处于关联 worktree 中 | 跳过创建（第 0 步） |
| 处于 submodule 中 | 按普通仓库处理（第 0 步防护检查） |
| 原生 worktree 工具可用 | 使用原生工具（第 1a 步） |
| 无原生工具 | 使用 git worktree 兜底方案（第 1b 步） |
| 存在 `.worktrees/` | 使用它（需校验已忽略） |
| 存在 `worktrees/` | 使用它（需校验已忽略） |
| 两者均存在 | 使用 `.worktrees/` |
| 两者均不存在 | 检查指令文件，否则默认 `.worktrees/` |
| 目录未被忽略 | 添加至 `.gitignore` 并提交 |
| 创建时报权限错误 | 沙盒受限回退，改为原地工作 |
| 基线测试期间失败 | 汇报失败详情并询问 |
| 无 `package.json`/`Cargo.toml` | 跳过依赖安装 |
| 计划涉及多个仓库 | 在每个仓库分别创建同名分支的对应 worktree |

## 常见合理化借口

| 借口 | 事实 |
|---|---|
| “我明显不在 worktree 里——没必要查” | 必须运行第 0 步。运行环境自带的隔离机制与 submodule 都会骗过肉眼判断；探测命令才能一锤定音。 |
| “`git worktree add` 比翻找原生工具快多了” | 原生工具（如 `EnterWorktree`）接管了目录放置、分支与清理。绕开它是排名第一的典型错误——会造出运行环境看不见也管不了的幽灵状态。 |
| “这个 worktree 目录肯定早就配进 gitignore 了” | 运行 `git check-ignore`。一个未被忽略的 worktree 目录会把整棵代码树都提交进仓库。 |
| “随便起个目录名都能用” | 显式指令优先于已有的项目本地目录，后者优先于 `.worktrees/` 默认值。 |
| “工作区是全新的——基线测试晚点跑也行” | 脏基线会让后续每一次失败都变得扑朔迷离。现在就跑测试；是否带病继续必须由人类协作者拍板。 |

## ZeroFlow 工作流集成

- 对于 `dynamic: true` 容器节点与 `bugfix-cycle`，ZeroFlow 会通过 `worktree: isolated` 自动提供隔离环境——请核实你当前确实位于分配给你的隔离 worktree 中，而不是处于 `main`/`master` 分支。
- 将所有临时规划产物与草稿存放在 `$ZF_STAGE_DIR` 中，切勿写入仓库内的 `.superpowers/` 或 `docs/superpowers/` 目录。
