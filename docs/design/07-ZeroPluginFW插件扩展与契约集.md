# 07 ZeroPluginFW 插件扩展与契约集

ZeroFlow 直接以上级目录的 [**ZeroPluginFW (`zpf`)**](../../../ZeroPluginFW/README.md) 作为微内核与插件体系基座。所有生态扩展均严格遵循 `zpf` 的 WIT 契约体系、能力句柄所有权（`own<T>`）、`Metadata.origin` 防混淆代理调用链与 `.zpk` 签名包规范。

---

## 1. 混合加载架构：静态嵌入式核心 + 动态 `.zpk` 生态

参考 `ZeroPluginFW` 第 09 章与 `examples/zero-agent` 的双模装配经验，ZeroFlow 宿主（`zf-host`）同时采用两种插件装载方式：
1. **官方内置核心插件（Static Boot）**：通过 `Boot::new().static_plugin(&...)` 编译期静态链接进 ZeroFlow 桌面二进制与 CLI，确保零外部依赖开箱即用：
   - `zf.runtime.claude`、`zf.runtime.codex`、`zf.runtime.opencode`、`zf.runtime.cursor`、`zf.runtime.zero`
   - `zf.hook.builtin`
   - `zf.vcs.git`
   - `zf.market.local` / `zf.market.git`
2. **第三方 / 用户自定义扩展插件（Dynamic `.zpk`）**：存放在 `$ZF_HOME/plugins/`，通过 `zpf-pack` 验签（Ed25519 + `TrustStore` + `CHECKSUMS.blake3`）与 `zpf-plan`（PubGrub 求解 + `zpf.lock`）动态加载，支持 Wasm（`wasm32-wasip2`）、JS/TS（Deno/Node）、进程外隔离原生插件（`proc` + OS 沙箱）及通用可执行桥接（`exec`），支持运行期热插拔与蓝绿升级。

---

## 2. ZeroFlow 核心 WIT 契约集（`contracts/`）

以下 6 组契约遵循 `ZeroPluginFW` 的 WIT 语法与扩展注解（`/// @open`、`/// @timeout(...)`、`/// @idempotent`、`resource`）。

### 2.1 `zeroflow:runtime@1.0.0`（Agent 运行时适配器契约）

```wit
package zeroflow:runtime@1.0.0;

interface types {
  record runtime-capability {
    supports-resume: bool,
    supports-tool-blacklist: bool,
    supports-hooks: bool,
    supports-mcp: bool,
  }

  record model-descriptor {
    id: string,
    display-name: string,
    context-window: u32,
  }

  record runtime-info {
    id: string,
    display-name: string,
    cli-version: option<string>,
    authenticated: bool,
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

  /// 开放变体（ZPF ADR-015）：未来新增遥测事件类型仅升 minor，旧消费者可平滑忽略未知分支
  /// @open
  variant agent-event {
    session-bound(string),
    thinking-delta(string),
    text-delta(string),
    tool-started(tuple<string, string>),     // (call_id, tool_name_and_args_json)
    tool-finished(tuple<string, bool, string>), // (call_id, is_error, output)
    usage(token-usage),
    warning(string),
    completed(option<string>),               // 可选最终 summary
    failed(string),
  }
}

interface adapter {
  use types.{runtime-info, exec-request, agent-event};

  /// 探测本机运行时可用性、版本与已登录状态
  /// @idempotent
  /// @timeout(10s)
  probe: func() -> runtime-info;

  /// 受控执行会话能力对象：丢弃 own<agent-session> 自动触发 $release 清理子进程
  resource agent-session {
    events: func() -> stream<agent-event>;
    send-followup: func(message: string) -> result<_, string>;
    interrupt: func() -> result<_, string>;
  }

  /// 启动或恢复一次执行会话
  /// @timeout(none)
  execute: func(req: exec-request) -> result<own<agent-session>, string>;
}
```

### 2.2 `zeroflow:hook@1.0.0`（生命周期安全与审计拦截器）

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
    rewrite(string),                         // 重写后的 arguments-json
    require-approval(string),                // 原因说明，转入 Approval Hub
  }
}

interface interceptor {
  use types.{hook-context, tool-invocation, hook-decision};

  /// @timeout(none)
  before-tool: func(ctx: hook-context, call: tool-invocation) -> hook-decision;

  after-tool: func(ctx: hook-context, call: tool-invocation, is-error: bool, output: string);

  /// Step/Node 结束退出前守卫，返回 deny 可阻断 AI 过早退出
  before-stop: func(ctx: hook-context, pending-artifacts: list<string>, has-open-approval: bool) -> hook-decision;
}
```

### 2.3 `zeroflow:checker@1.0.0`（自定义交付件核查器）

```wit
package zeroflow:checker@1.0.0;

interface checker {
  enum artifact-kind {
    markdown,
    code,
    binary,
  }

  enum severity {
    info,
    warning,
    error,
  }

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

  /// 能力对象租约：任务结束丢弃 own<worktree-lease> 时可触发清理检查
  resource worktree-lease {
    path: func() -> string;
    capture-checkpoint: func(ref-path: string, base-ref: option<string>) -> result<checkpoint-result, string>;
    merge-into: func(target-branch: string) -> result<bool, string>; // false 表示存在冲突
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

## 3. ZeroFlow 插件清单与宿主应用配置示例

### 3.1 示例第三方 Wasm Checker 插件清单（`zpf.toml`）

严格遵循 `ZeroPluginFW` 真实清单字段规范：

```toml
schema = 1

[plugin]
name = "community.checker.openapi"
version = "0.2.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"
description = "校验技术方案中的 OpenAPI 区块合法性"
license = "MIT"

[runtime]
loader = "wasm"

[runtime.wasm]
module = "artifacts/wasm/openapi_checker.wasm"

[contracts]
"zeroflow.contracts" = { version = "^1.0", publisher = "zeroflow" }

[[provides]]
interface = "zeroflow.checker/checker@1.0.0"
attributes = { kind = "openapi" }

[permissions]
# 纯静态语法校验，零网络零磁盘写入权限
```

### 3.2 ZeroFlow 宿主应用装配示例（`zpf.app.toml`）

```toml
schema = 1

[app]
name = "zeroflow-desktop"
version = "0.1.0"

[plugins."zf.runtime.claude"]
enabled = true

[plugins."zf.runtime.codex"]
enabled = true

[plugins."zf.hook.builtin"]
enabled = true

[plugins."community.checker.openapi"]
source = "zpk:community.checker.openapi-0.2.0.zpk"
trust = "sandboxed"
```

---

## 4. 利用 ZPF 安全原语加固 ZeroFlow

1. **能力对象防泄漏**：Runtime 子进程会话（`own<agent-session>`）与 Git Worktree（`own<worktree-lease>`）全部封装为 ZPF 资源句柄。无论编排器 panic、用户强关流还是看门狗超时，只要 Rust 端 `Drop` 掉句柄，ZPF 内核自动触发 `$release` 回收资源。
2. **防混淆代理（`Metadata.origin`）**：当第三方 `zeroflow:hook` 或 `zeroflow:checker` 插件被调用时，内核自动注入不可伪造的调用链 `origin`，防止低权限插件诱导高权限 `zeroflow:vcs` 插件越权操作。
3. **运行期最小授权动态收紧**：通过 ZPF `zpf.kernel/lifecycle` 的 `update-grants` 能力，在运行特定敏感节点前可动态收紧插件声明的目录/网络权限上限并输出统一 `audit` 审计流。
