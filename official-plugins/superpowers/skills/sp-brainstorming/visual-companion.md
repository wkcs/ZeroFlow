# 可视化辅助指南（Visual Companion Guide）

基于浏览器的可视化头脑风暴辅助工具，用于向用户展示界面草图、架构示意图与对比选项。

## 何时使用

针对每一个问题单独判断，而不是整场会话一刀切。判断标准：**用户“看到它”是不是比“读文字”更容易理解？**

当内容本身具有视觉属性时，**使用浏览器**：

- **UI 原型草图** — 线框图、页面布局、导航结构、组件设计
- **架构示意图** — 系统组件、数据流向、关系拓扑图
- **并排视觉对比** — 对比两种布局、两套配色方案、两种设计方向
- **设计打磨** — 当问题聚焦于观感、留白间距、视觉层级时
- **空间与流程关系** — 以图形渲染的状态机、流程图、实体关系图

当内容以文字或表格为主时，**使用终端**：

- **需求与范围界定问题** — “X 是什么意思？”、“哪些功能在范围内？”
- **概念层面的 A/B/C 选择** — 在用文字描述的不同技术/产品方案之间做抉择
- **权衡取舍清单** — 优缺点分析、对比表格
- **技术决策** — API 设计、数据建模、架构路线选择
- **澄清性问题** — 任何回答本身是文字描述而非视觉偏好的问题

一个**关于** UI 话题的问题，并不自动就是视觉问题。“你想要哪种向导流程？”属于概念问题——使用终端。“下面哪种向导布局看着更顺眼？”属于视觉问题——使用浏览器。

## 工作原理

服务器会监听一个目录中的 HTML 文件，并将最新修改的那个文件推送给浏览器展示。你将 HTML 内容写入 `screen_dir`，用户在浏览器中看到页面后即可点击选择选项。用户的点击选择会被记录到 `state_dir/events` 中，供你在下一轮对话中读取。

**内容片段 vs 完整文档：** 如果你的 HTML 文件以 `<!DOCTYPE` 或 `<html` 开头，服务器会原样提供该文件（仅注入辅助脚本）。否则，服务器会自动把你的内容包裹进框架模板中——自动加上页眉、CSS 主题、连接状态以及全部交互基础设施。**默认请只编写内容片段。** 只有在你需要完全掌控整个页面时，才编写完整 HTML 文档。

## 启动会话

```bash
# 在用户同意开启可视化辅助之后再启动。--open 会在首个页面推送时自动打开浏览器；
# --project-dir 会持久化保存原型草图并支持同端口重启。
bash scripts/start-server.sh --project-dir /path/to/project --open

# 返回示例：{"type":"server-started","port":52341,
#           "url":"http://localhost:52341/?key=ab12…",
#           "screen_dir":"/path/to/project/.superpowers/brainstorm/12345-1706000000/content",
#           "state_dir":"/path/to/project/.superpowers/brainstorm/12345-1706000000/state"}
```

保存返回值中的 `screen_dir` 和 `state_dir`。带 `--open` 参数时，当你推送第一个页面，浏览器会自动打开——你无需让用户手动去打开，但仍然应当把 URL 发给他们作为兜底（无头或远程环境无法自动拉起浏览器）。

**该 URL 包含一个会话密钥（`?key=…`）。** 服务器会拒绝任何不带该密钥的请求，因此务必将 `url` 字段中的**完整** URL 提供给用户——绝不要截掉查询字符串，也绝不要只给一个裸的 `http://host:port`。这个密钥用于保护 HTTP 与 WebSocket 访问安全，防止网络中不相干的浏览器标签页或其他机器读取页面或注入事件。首次加载后，浏览器会通过 Cookie 记住该密钥，因此后续刷新页面和访问 `/files/*` 静态资源时无需重复附带。

**查找连接信息：** 服务器会将其启动 JSON 写入 `$STATE_DIR/server-info`。如果你是在后台启动服务器且没有捕获到标准输出，请读取该文件以获取 URL 和端口。使用 `--project-dir` 时，可在 `<project>/.superpowers/brainstorm/` 下查找会话目录。

**注意：** 在 ZeroFlow 环境下，只要设置了 `ZF_STAGE_DIR`，就**省略 `--project-dir`**——`start-server.sh` 会自动将原型草图存放在 `$ZF_STAGE_DIR/brainstorm/` 中，既能在重启后保留，又不会用 `.superpowers/` 污染业务仓库。在 ZeroFlow 之外，传入项目根目录作为 `--project-dir`，使原型草图持久化在 `.superpowers/brainstorm/` 中（并将 `.superpowers/` 加入 `.gitignore`）。如果 `--project-dir` 与 `ZF_STAGE_DIR` 均未设置，文件会存放在 `/tmp` 并在停止时被清理。

**按运行平台启动服务器：**

**Claude Code：**
```bash
# 默认模式即可工作——脚本会自行将服务器转入后台运行。
bash scripts/start-server.sh --project-dir /path/to/project --open
```

在 Windows 上，脚本会自动检测并切换为前台模式（这会阻塞当前工具调用）。请在 Bash 工具调用中设置 `run_in_background: true`，使服务器能够跨对话轮次存活，然后在下一轮读取 `$STATE_DIR/server-info` 获取 URL 和端口。

**Codex：**
```bash
# Codex 会回收后台进程。脚本会自动检测 CODEX_CI 并切换为前台模式。
# 正常执行即可——不需要额外参数。
bash scripts/start-server.sh --project-dir /path/to/project --open
```

**Gemini CLI：**
```bash
# 使用 --foreground，并在 Shell 工具调用中设置 is_background: true，
# 以确保进程能够跨轮次持续运行。
bash scripts/start-server.sh --project-dir /path/to/project --open --foreground
```

**Copilot CLI：**
```bash
# 使用 Copilot CLI 的非阻塞/后台 Shell 机制启动，使服务器跨轮次存活。
# 保持 --foreground，由运行宿主而非脚本自身负责后台托管。
# 启动器是一个 .sh 脚本，因此请通过 bash 调用（在 Windows 上，从 PowerShell 工具中调用 Git Bash 的 bash.exe）。
bash scripts/start-server.sh --project-dir /path/to/project --open --foreground
```

**Cursor：**
```bash
# Cursor 会回收脱离终端的进程。脚本会自动检测 Cursor 并切换为前台模式。
# 在 Shell 工具调用上设置 block_until_ms: 0 使服务器跨轮次存活，
# 然后在下一轮读取 <project>/.superpowers/brainstorm/<session>/state/server-info
# （或捕获已输出的 server-started JSON）以获取 url、screen_dir 和 state_dir。
bash scripts/start-server.sh --project-dir /path/to/project --open
```

**其他环境：** 服务器必须跨对话轮次持续在后台运行。如果你的运行环境会回收脱离进程，请加上 `--foreground`，并使用你所在平台的后台执行机制来启动命令。

如果从你的浏览器无法访问该 URL（在远程或容器化环境中常见），请绑定非回环地址：

```bash
bash scripts/start-server.sh \
  --project-dir /path/to/project \
  --host 0.0.0.0 \
  --url-host localhost
```

使用 `--url-host` 可以控制返回的 JSON 中的 URL 所打印的主机名。

## 交互循环

1. **检查服务器是否存活**，然后**将 HTML 写入** `screen_dir` 中的一个新文件：
   - **必需操作：在发送 URL 或推送页面之前，确认服务器处于存活状态。** 检查 `$STATE_DIR/server-info` 是否存在且 `$STATE_DIR/server-stopped` 不存在。如果服务器已经关闭，使用**相同的 `--project-dir`** 重新运行 `start-server.sh`——它会复用同一端口，因此用户已打开的标签页会自动重连（服务器离线期间页面会显示“已暂停”遮罩层），你无需再发一个新的 URL。服务器在空闲 4 小时后会自动退出（可通过 `--idle-timeout-minutes` 配置）。
   - 使用语义化的文件名：`platform.html`、`visual-style.html`、`layout.html`
   - **绝不要复用文件名**——每次推送新页面都必须使用新文件
   - 使用你的文件创建工具写入——**绝不要用 `cat`/heredoc**（会在终端里倾泻大量噪音）
   - 服务器会自动提供最新修改的文件

2. **告知用户预期内容并结束当前轮次：**
   - 每一步都要再次提醒他们访问的 URL（不只是第一轮）
   - 用简短的文字概括屏幕上显示的内容（例如：“正在展示首页的 3 种布局方案”）
   - 请他们在终端中回复：“请查看一下并告诉我你的想法。如果有喜欢的方案，也可以直接点击选中。”

3. **在你的下一轮对话中**——待用户在终端里回复之后：
   - 如果 `$STATE_DIR/events` 存在，读取它——里面以 JSON Lines 格式记录了用户在浏览器中的交互（点击、选择）
   - 将浏览器事件与用户在终端输入的文字结合起来，以获得完整反馈
   - 终端消息才是主反馈；`state_dir/events` 提供结构化的交互辅助数据

4. **迭代修改或继续推进**——如果用户反馈需要修改当前页面，写一个新文件（例如 `layout-v2.html`）。只有当前这一步确认通过后，才进入下一个问题。

5. **回到终端讨论时清空页面**——当下一步不需要用到浏览器时（例如澄清问题、权衡讨论），推送一个等待页面以清掉过时的选择界面：

   ```html
   <!-- 文件名：waiting.html（或 waiting-2.html 等） -->
   <div style="display:flex;align-items:center;justify-content:center;min-height:60vh">
     <p class="subtitle">继续在终端中对话…</p>
   </div>
   ```

   这能避免对话已经进入后续话题时，用户面前还一直停留在早已拍板的旧选项上。等到下一个视觉问题出现时，照常推送新的内容文件即可。

6. 如此循环，直到完成。

## 编写内容片段

只需编写页面主体内部的内容。服务器会自动用框架模板将其包裹起来（包含页眉、主题 CSS、连接状态以及全部交互基础设施）。

**最小示例：**

```html
<h2>哪种布局更好？</h2>
<p class="subtitle">请重点考虑可读性与视觉层级</p>

<div class="options">
  <div class="option" data-choice="a" onclick="toggleSelect(this)">
    <div class="letter">A</div>
    <div class="content">
      <h3>单栏布局</h3>
      <p>干净、专注的阅读体验</p>
    </div>
  </div>
  <div class="option" data-choice="b" onclick="toggleSelect(this)">
    <div class="letter">B</div>
    <div class="content">
      <h3>双栏布局</h3>
      <p>左侧边栏导航配合右侧主内容区</p>
    </div>
  </div>
</div>
```

就是这样。不需要 `<html>`、不需要 CSS，也不需要 `<script>` 标签。服务器会全部提供。

## 可用 CSS 类名

框架模板为你的内容提供了以下 CSS 类名：

### 选项列表（A/B/C 选择）

```html
<div class="options">
  <div class="option" data-choice="a" onclick="toggleSelect(this)">
    <div class="letter">A</div>
    <div class="content">
      <h3>标题</h3>
      <p>描述</p>
    </div>
  </div>
</div>
```

**多选：** 在容器上添加 `data-multiselect` 即可让用户选择多个选项。每次点击都会切换该项的选中样式。

```html
<div class="options" data-multiselect>
  <!-- 与上面相同的 option 结构——用户可以多选或取消选择 -->
</div>
```

### 卡片组（视觉设计对比）

```html
<div class="cards">
  <div class="card" data-choice="design1" onclick="toggleSelect(this)">
    <div class="card-image"><!-- 原型草图内容 --></div>
    <div class="card-body">
      <h3>名称</h3>
      <p>描述</p>
    </div>
  </div>
</div>
```

`.card-image` 会垂直堆叠子元素（`min-height: 140px`），这样多段式的草图（例如 `.mock-nav` + `.mock-content`）不会在水平方向被裁切，而直接子元素 `img` 与 `svg` 则会保持居中显示。

### 原型展示容器

```html
<div class="mockup">
  <div class="mockup-header">预览：仪表盘布局</div>
  <div class="mockup-body"><!-- 你的原型草图 HTML --></div>
</div>
```

### 分栏视图（并排对比）

```html
<div class="split">
  <div class="mockup"><!-- 左侧 --></div>
  <div class="mockup"><!-- 右侧 --></div>
</div>
```

### 优缺点对比

```html
<div class="pros-cons">
  <div class="pros"><h4>优点</h4><ul><li>收益</li></ul></div>
  <div class="cons"><h4>缺点</h4><ul><li>代价</li></ul></div>
</div>
```

### 拟真线框元素（构建草图的积木）

```html
<div class="mock-nav">Logo | 首页 | 关于 | 联系</div>
<div style="display: flex;">
  <div class="mock-sidebar">导航栏</div>
  <div class="mock-content">主内容区域</div>
</div>
<button class="mock-button">操作按钮</button>
<input class="mock-input" placeholder="输入框">
<div class="placeholder">占位区域</div>
```

### 排版与区块

- `h2` — 页面主标题
- `h3` — 章节小标题
- `.subtitle` — 标题下方的辅助说明文字
- `.section` — 带底部外边距的内容区块
- `.label` — 小号大写标签文本

## 浏览器事件格式

当用户在浏览器中点击选项时，其交互记录会写入 `$STATE_DIR/events`（每行一个 JSON 对象）。每当你推送一个新页面时，该文件会被自动清空。

```jsonl
{"type":"click","choice":"a","text":"Option A - Simple Layout","timestamp":1706000101}
{"type":"click","choice":"c","text":"Option C - Complex Grid","timestamp":1706000108}
{"type":"click","choice":"b","text":"Option B - Hybrid","timestamp":1706000115}
```

完整的事件流展现了用户的探索轨迹——他们在最终定下来之前可能会点击多个选项。最后一个 `choice` 事件通常代表最终选择，但点击的来回模式也能揭示出值得进一步询问的犹豫点或偏好。

如果 `$STATE_DIR/events` 不存在，说明用户没有在浏览器中交互——此时仅依据他们在终端中的文字反馈即可。

## 设计建议

- **根据问题调整精细度** — 讨论布局时用低保真线框图，讨论视觉打磨时再提高精细度
- **在每个页面上说清问题** — 写“哪种布局看起来更专业？”，而不要只写“选一个”
- **先迭代再前进** — 如果反馈要求修改当前界面，请写出一个新版本文件
- **每页最多 2–4 个选项**
- **重要时使用真实内容** — 例如做摄影作品集时，使用真实图片（如 Unsplash）。占位符内容会掩盖真正的设计问题。
- **保持草图简洁** — 聚焦于布局与信息结构，不要追求像素级完美

## 文件命名

- 使用语义化名称：`platform.html`、`visual-style.html`、`layout.html`
- 绝不复用文件名——每个新界面都必须是新文件
- 迭代版本时：追加版本后缀，如 `layout-v2.html`、`layout-v3.html`
- 服务器按文件修改时间自动提供最新的文件

## 清理工作

```bash
# 传入会话目录（即 server-info 中 state_dir 的上一级目录）：
bash scripts/stop-server.sh /path/to/project/.superpowers/brainstorm/12345-1706000000
```

如果启动会话时使用了 `--project-dir`，原型草图文件会保留在 `.superpowers/brainstorm/` 下以供日后参考。只有存放在 `/tmp` 中的会话才会在停止时被删除。

## 参考文件

- 框架模板（CSS 参考）：`scripts/frame-template.html`
- 辅助脚本（客户端）：`scripts/helper.js`
