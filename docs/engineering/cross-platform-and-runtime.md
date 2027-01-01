# 跨平台支持（macOS / Windows / Linux）与 Rust 工程纪律

ZeroFlow 将 macOS、Windows 与 Linux 视为同等一等公民，且同时支持本地与远端 SSH / WSL 运行模式。凡改动子进程拉起、文件路径、终端、快捷键、窗口控制、输入法或 Rust 并发代码，必须遵守本规范。

---

## 一、Windows 子进程拉起红线（杜绝黑色命令行弹窗）

Release 版桌面端是无控制台 GUI 进程。Windows 上通过 `Command` 拉起 `git`、`cmd`、`ssh`、`wsl.exe` 或各 Runtime CLI 时，若未设置 `CREATE_NO_WINDOW`（`0x08000000`），系统会为每个子进程弹出黑色控制台窗口并在子进程存活期间一直停留；且该标志**不会自动继承给孙进程**。

该缺陷在 macOS / Linux 及 Windows Debug 构建下**均不可复现**（Debug 进程带控制台），必须靠静态规范与 `scripts/guardrails.mjs` 强制守门：

1. **同步子进程（`std::process::Command`）**：统一使用 `zf_vault::proc::hidden_command(program)` 构造，禁止直接写 `std::process::Command::new`（除非位于 `#[cfg(not(windows))]` 专属分支内，或紧随其后在 `#[cfg(windows)]` 块设置 `CREATE_NO_WINDOW`）。
2. **异步子进程（`tokio::process::Command`）**：构造后必须立即调用 `zf_runtime_kit::proc::configure_isolated_command(&mut cmd)`，或在 `#[cfg(windows)]` 块内显式设置 `cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW)`。
3. **全调用点覆盖**：`.output()`、`.spawn()`、`.status()` 每一处拉起点都必须覆盖；仅 `#[cfg(test)]` 内的测试代码允许豁免。
4. **验证手段**：新增或修改任何子进程拉起后，必须运行 `node scripts/guardrails.mjs --changed`，确保 `rust-windows-no-window` 规则通过。

---

## 二、路径、工作区与环境变量跨平台规范

1. **禁止硬编码路径分隔符**：Rust 侧统一用 `Path` / `PathBuf::join`，JS/TS 侧统一用 `path.join` / 平台无关解析，严禁把 `/` 或 `\` 写死在字符串拼接或正则判定中。
2. **规范化与大小写**：比较工作区或金库路径时须规范化后再比对；Windows 下兼顾盘符大小写、长路径与 8.3 短路径（如 `RUNNER~1`），同时避免将不安全的未清理路径拼接进 shell 命令字符串（优先传 `argv` 数组）。
3. **不假设每个工作区都是 Git 仓库或 Worktree**：用户可添加普通本地/远端目录作为 Workspace；涉及 Git/Worktree 的探测与分支展示必须优雅降级，不得在非 Git 目录下报错或阻断会话启动。
4. **精简 `PATH` 与 Windows `.cmd` / `.exe` 垫片**：从 macOS / Linux 桌面图标启动时进程继承的 `PATH` 极简；Windows 下 Node/CLI 工具常为 `.cmd` 垫片。可执行文件探测复用 `zf-runtime-kit` 既有跨平台查找工具，不各自手写 `which` / `where`。
5. **跨平台进程停止信号**：Windows 不支持 POSIX `SIGTERM` 优雅捕获，停止子进程与清理子进程树须复用 `zf-runtime-kit` 与 `worktree.rs` 的平台分支逻辑。

---

## 三、桌面端三平台交互与远端延迟规范

### 3.1 快捷键与窗口控制

- **单一权威快捷键表**：全部快捷键统一定义在 `apps/desktop/src/platform/shortcuts.ts`（`SHORTCUTS`）并通过 `matchesModKey` / `matchesShortcut` 匹配，**严禁在业务组件中写死 `e.metaKey` 或 `e.ctrlKey`**。
- **键帽展示与真实绑定一致**：macOS 渲染 `⌘` / `⇧` / `⌥`，Windows 与 Linux 渲染 `Ctrl+` / `Shift+` / `Alt+`，且与实际监听一致。
- **窗口顶部控制区避让**：
  - macOS：原生红绿灯位于左上角 `44px` 底座行，控制按钮与其保持 `14px` 呼吸间距，收起侧栏时首张 `<SheetHeader>` 自动左缩进避让；
  - Windows / Linux：右上角放置 `<WindowControls />`，最右侧 `<SheetHeader reserveWindowControls>` 自动预留右侧宽度；
  - 拖拽双保险：侧栏顶行与所有 `<SheetHeader>` 统一挂 `data-tauri-drag-region` 与 `useWindowDragHandlers()`，内部按钮保持不可拖拽状态防止吞掉点击。

### 3.2 输入法（IME）防误发守卫

- 所有支持 `Enter` 发送消息、提交表单或确认内联编辑的输入框，**必须**接入 `apps/desktop/src/utils/ime.ts` 提供的 `useImeCompositionGuard`（同时拦截 `isComposing`、`Process`、`keyCode === 229` 及 macOS WKWebView 中 `compositionend` 之后 50ms 内的残留回车），杜绝中文/日文选词回车误发送。

### 3.3 远端 SSH / WSL 延迟容忍

- 远端工作台常态存在 `50–200ms` 往返延迟：
  - 点击提交后**立即禁用**触发按钮防止连点重复请求；
  - 延迟约 `200ms` 再显现可见加载态，保证本地无闪烁、远端有明确反馈；
  - 切换会话或目标节点时取消/忽略过期请求的回包，避免慢请求晚到覆盖新上下文；
  - 禁止在热路径上串行发多次本可合并的细碎 RPC。

---

## 四、Rust 后端工程纪律

1. **零告警编译**：提交前受影响 crate 须通过 `cargo check` 无告警，核心改动建议自查 `cargo clippy -p <crate> --all-targets -- -D warnings`。
2. **锁作用域最小化**：
   - `std::sync::Mutex` / `RwLock` 绝不跨越 `.await` 持有；
   - 避免在 `if let` / `while let` / `match` 条件表达式头部直接 `.lock()`（其临时守卫会延长至整个分支结束），统一提升为独立 `let` 绑定并尽早释放；
   - 清理大型集合时先在锁内 `std::mem::take` / `swap`，释放锁后再 `drop`。
3. **边界校验与清晰错误**：在 IPC、CLI、插件边界一次性完成参数验证并返回带语义上下文的错误（`thiserror` / `anyhow`），内部核心逻辑传递强类型值，禁止在生产热路径上随意 `.unwrap()` / `.expect()` 导致宿主崩溃。
4. **审慎使用 `unsafe`**：业务逻辑与引擎 crate 不引入 `unsafe`；仅在与 OS API（如 Windows 管道 SID DACL / 句柄、macOS 原生窗口桥接）直接交互的极窄平台模块内使用，并附清晰中文安全不变量注释。
5. **不遗留孤儿进程与未释放句柄**：凡通过 `spawn` 拉起的子进程与后台任务，必须有明确生命周期归属、超时取消与回收路径。
