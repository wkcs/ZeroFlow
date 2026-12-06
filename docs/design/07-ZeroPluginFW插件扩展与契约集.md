# 07 ZeroPluginFW 插件扩展与契约集

ZeroFlow 采用**双层插件扩展体系**：
1. **底层能力插件（基于 [ZeroPluginFW (`zpf`)](../../../ZeroPluginFW/README.md)）**：提供 Runtime 适配器、扩展 Hook 拦截器、自定义交付件 Checker、Git VCS、市场源与桌面通知能力，全部遵循 WIT 强类型契约、`own<T>` 租约句柄与 `.zpk` 签名规范；
2. **上层领域工作流插件包（`.zfw` 归档，见 [第 08 章](08-工作台UI与工作流市场设计.md)）**：提供具体业务工作流（`.zf.yaml`）及其配套的领域 Agent、工程方法论 Skill、Markdown 模板、扩展 MCP 与自定义 Command Hook，彻底与 ZeroFlow Core 解耦（[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)）。

---

## 1. ZPF 混合加载架构：静态嵌入式核心 + 动态 `.zpk` 生态

ZeroFlow 宿主（`zf-host`）同时采用两种 ZPF 插件装载方式：
1. **官方静态内置基础插件（Static Boot）**：编译期静态链接进桌面二进制，零外部依赖开箱即用：
   - Runtime 适配器：`zf.runtime.claude`、`zf.runtime.codex`、`zf.runtime.opencode`、`zf.runtime.cursor`（测试/CI 特性下额外编译 `zf.runtime.zero` 确定性仿真器，生产二进制不含仿真运行时）；
   - 拦截器：`zf.hook.builtin`（作为 `zf hook pre-tool / post-tool / stop` 的核心校验规则库与 ZPF Hook 链首节点）；
   - 交付检查器：`zf.checker.builtin`（Markdown 模板、秘钥脱敏与 PatchSet 合规扫描）；
   - 版本控制：`zf.vcs.git`（真实 Git Worktree 租约与隐藏 Checkpoint Ref）；
   - 市场源与通知：`zf.market.local`、`zf.market.git`、`zf.notifier.desktop`。
2. **第三方 / 用户自定义扩展插件（Dynamic `.zpk`）**：存放在 `$ZF_HOME/plugins/`，通过 `zpf-pack` Ed25519 验签与 `zpf-plan` 动态加载，支持 Wasm（`wasm32-wasip2`）、JS/TS、进程外隔离原生插件（`proc`）与通用桥接（`exec`）。

---

## 2. ZeroFlow 核心 WIT 契约集（对齐 `contracts/zeroflow.wit`）

### 2.1 `zeroflow:runtime@1.0.0`（Agent 运行时适配器契约）

```wit
package zeroflow:runtime@1.0.0;

interface types {
  record runtime-capability {
    supports-resume: bool,
    supports-tool-blacklist: bool,
    supports-hooks: bool,
    supports-mcp: bool,
    supports-reasoning-effort: bool,
  }

  record model-descriptor {
    id: string,
    display-name: string,
    context-window: u32,
    description: option<string>,
    is-default: bool,
    default-reasoning-effort: option<string>,
    supported-reasoning-efforts: list<string>,
  }

  record runtime-info {
    id: string,
    display-name: string,
    cli-version: option<string>,
    binary-path: option<string>,
    online: bool,
    authenticated: bool,
    account-label: option<string>,
    status-message: option<string>,
    capabilities: runtime-capability,
    models: list<model-descriptor>,
  }

  record env-pair {
    key: string,
    value: string,
  }

  record exec-request {
    cwd: string,
    model: string,
    reasoning-effort: option<string>,
    binary-path: option<string>,
    extra-args: list<string>,
    system-prompt: string,
    prompt: string,
    env: list<env-pair>,
    mcp-config-path: option<string>,
    hooks-config-path: option<string>,
    skills-dirs: list<string>,
    disallowed-tools: list<string>,
    resume-session-id: option<string>,
    timeout-ms: u64,
    semantic-inactivity-ms: u64,
  }

  record token-usage {
    input-tokens: u64,
    output-tokens: u64,
    cache-read-tokens: u64,
  }

  /// @open
  variant agent-event {
    session-bound(string),
    thinking-delta(string),
    text-delta(string),
    tool-started(tuple<string, string>),
    tool-finished(tuple<string, bool, string>),
    usage(token-usage),
    warning(string),
    completed(option<string>),
    failed(string),
  }
}

interface adapter {
  use types.{runtime-info, exec-request, agent-event, env-pair};

  /// @idempotent
  /// @timeout(10s)
  probe: func() -> runtime-info;

  /// @idempotent
  /// @timeout(15s)
  probe-with-config: func(binary-path: option<string>, env: list<env-pair>) -> runtime-info;

  resource agent-session {
    events: func() -> stream<agent-event>;
    send-followup: func(message: string) -> result<_, string>;
    interrupt: func() -> result<_, string>;
  }

  /// @timeout(none)
  execute: func(req: exec-request) -> result<own<agent-session>, string>;
}
```

### 2.2 `zeroflow:hook@1.0.0`（实时同步拦截扩展契约）

> **v3 调用路径纠正**：`zeroflow:hook` 插件**严禁在外部子进程退出后再做“事后审计”**！正确实时调用链为：
> `Runtime 原生 PreToolUse/PostToolUse/Stop 钩子` → `zf hook <event>` → **本地 IPC 同步请求 ZeroFlow Core** → **顺序执行内置精准规则 + 所有已启用 `zeroflow:hook` ZPF 插件** → 返回封闭决策 `hook-decision` 当场放行或阻断！

```wit
package zeroflow:hook@1.0.0;

interface types {
  record hook-context {
    flow-id: string,
    node-id: string,
    step-id: option<string>,
    agent-id: string,
    runtime-id: string,
    workspace-root: string,
  }

  record tool-invocation {
    call-id: string,
    tool-name: string,
    arguments-json: string,
  }

  /// 安全决策必须保持封闭（ZPF ADR-015），禁止标注 @open
  variant hook-decision {
    allow,
    deny(string),
    rewrite(string),
    require-approval(string),
  }
}

interface interceptor {
  use types.{hook-context, tool-invocation, hook-decision};

  /// @timeout(none)
  before-tool: func(ctx: hook-context, call: tool-invocation) -> hook-decision;

  after-tool: func(ctx: hook-context, call: tool-invocation, is-error: bool, output: string);

  before-stop: func(ctx: hook-context, pending-artifacts: list<string>, has-open-approval: bool) -> hook-decision;
}
```

### 2.3 `zeroflow:checker@1.0.0`（自定义交付件核查器）

```wit
package zeroflow:checker@1.0.0;

interface checker {
  enum artifact-kind { markdown, code, binary }
  enum severity { info, warning, error }

  record check-finding {
    severity: severity,
    path: string,
    line: option<u32>,
    message: string,
  }

  record check-request {
    flow-id: string,
    node-id: string,
    artifact-name: string,
    kind: artifact-kind,
    file-path: string,
    template-path: option<string>,
    config-json: string,
  }

  record check-result {
    passed: bool,
    findings: list<check-finding>,
  }

  /// @timeout(120s)
  verify: func(req: check-request) -> result<check-result, string>;
}
```

### 2.4 `zeroflow:vcs@1.0.0`（版本控制、Worktree 租约与隐藏 Checkpoint）

```wit
package zeroflow:vcs@1.0.0;

interface vcs {
  record worktree-spec {
    repo-root: string,
    flow-id: string,
    task-key: string,
    base-ref: string,
    target-dir: string,
  }

  record checkpoint-result {
    ref-name: string,
    commit-oid: string,
    unified-diff: string,
    changed-files: list<string>,
  }

  resource worktree-lease {
    path: func() -> string;
    capture-checkpoint: func(ref-path: string, base-ref: option<string>) -> result<checkpoint-result, string>;
    merge-into: func(target-branch: string) -> result<bool, string>;
  }

  acquire-worktree: func(spec: worktree-spec) -> result<own<worktree-lease>, string>;
  capture-direct: func(repo-root: string, ref-path: string, base-ref: option<string>) -> result<checkpoint-result, string>;
}
```

### 2.5 `zeroflow:market@1.0.0` & `zeroflow:notifier@1.0.0`

```wit
package zeroflow:market@1.0.0;

interface registry-source {
  record workflow-summary {
    id: string,
    name: string,
    version: string,
    publisher: string,
    description: string,
    tags: list<string>,
  }

  /// @idempotent
  search: func(query: string) -> result<list<workflow-summary>, string>;
  fetch-package: func(id: string, version: string, dest-dir: string) -> result<string, string>;
  publish-package: func(zfw-archive-path: string) -> result<string, string>;
}

package zeroflow:notifier@1.0.0;

interface notifier {
  /// @open
  variant notify-kind {
    approval-requested,
    review-requested,
    flow-completed,
    flow-failed,
  }

  record notification {
    kind: notify-kind,
    flow-id: string,
    workspace-name: string,
    title: string,
    summary: string,
    action-id: option<string>,
  }

  send: func(msg: notification) -> result<_, string>;
}
```

---

## 3. 利用 ZPF 安全原语加固 ZeroFlow

1. **能力对象防泄漏**：Runtime 子进程会话（`own<agent-session>`）与 Git Worktree（`own<worktree-lease>`）全部封装为 ZPF 资源句柄，Rust 端 `Drop` 即触发 `$release` 自动回收进程树与临时 Worktree。
2. **防混淆代理（`Metadata.origin`）**：第三方 `zeroflow:hook` 或 `zeroflow:checker` 插件调用时，内核自动注入不可伪造调用链 `origin`，防止低权限插件诱导高权限 `zeroflow:vcs` 越权。
3. **第三方插件分级信任**：动态 `.zpk` 扩展遵循 ZPF `TrustStore`（`full` / `isolated` / `sandboxed`）与 Ed25519 验签，与宿主静态核心明确隔离。
