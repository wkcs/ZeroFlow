import yaml from "js-yaml";
import {
  getPlatformOS,
  getSampleHomeDir,
  getSampleProjectsRoot,
  isMacOS,
} from "../platform";
import { isPlainChatFlow, PLAIN_CHAT_WORKFLOW_ID } from "../utils/plainChat";
import type {
  AgentProfile,
  AgentProfileInput,
  AgentSessionRecord,
  ApplyPluginBundleInput,
  ApprovalRecord,
  ApprovalVerdict,
  ArtifactPreview,
  ArtifactVersionRecord,
  AssetMarketCatalog,
  AssetPluginExportResult,
  AssetPluginSummary,
  AssetTemplate,
  AutonomyProfile,
  BundleApplyOutcome,
  BundlePluginApplyStatus,
  BundleSwitchOutcome,
  ChatAttachmentPreview,
  ChatAttachmentUpload,
  EdgeRecord,
  EffectiveNodeConfig,
  EffectiveNodeConfigInput,
  EvalCaseRecord,
  EvalSuiteReport,
  ExecutePluginCommandInput,
  ExecutePluginCommandResult,
  ExportCustomAssetPluginInput,
  ExportFormat,
  ExportPluginBundleInput,
  ExportPluginBundleResult,
  FleetAuditBundle,
  FlowDetail,
  FlowMetricsSummary,
  FlowOverview,
  FlowRecord,
  FlowReplayReport,
  FsDirListing,
  FsFileContent,
  FsSearchHit,
  GraphPatchOutcome,
  GraphPatchTx,
  HostInfo,
  IndexedCommand,
  IndexedUiSlot,
  IndexedWorkflowNode,
  InlineCommentThread,
  InstallPluginRequest,
  InstallPluginResponse,
  InvokePluginUiActionInput,
  InvokePluginUiActionResult,
  SavedBundleRecord,
  SwitchBundleProfileInput,
  ZfBundleManifest,
  MarketEntry,
  McpTestResult,
  MergedConfigPreview,
  NodeOverrideInput,
  NodeRecord,
  NotificationChannel,
  NotificationChannelInput,
  NotificationTestResult,
  OpenRemoteWindow,
  PackageFileContent,
  PackageFileEntry,
  PlaybookExportRequest,
  PlaybookExportResult,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  PromptTemplateItem,
  RemoteConnectionStatus,
  RemoteInventory,
  RemoteProbeResult,
  RemoteProfile,
  RemoteProfileInput,
  RemoteTarget,
  RenderPluginUiInput,
  ResiliencePolicy,
  RsiProposalRecord,
  RuntimeConfigInput,
  RuntimeCommandsResult,
  RuntimeInfo,
  RuntimeView,
  SavePluginConfigInput,
  SaveSharedSkillInput,
  SecurityPolicyStatus,
  SharedMcpInput,
  SharedMcpServer,
  SharedSkill,
  SharedTemplateInput,
  StudioCopilotApprovalEventPayload,
  StudioCopilotChatRequest,
  StudioCopilotChatResponse,
  StudioCopilotDeltaPayload,
  StudioCopilotHistoryRecord,
  StudioCopilotRequest,
  PtyOpenResult,
  StudioCopilotResult,
  StudioCopilotSessionSnapshot,
  StudioCopilotSessionSummary,
  TimeTravelForkOutcome,
  TimeTravelForkRequest,
  TranscriptItemRecord,
  UiSlotKind,
  UsageActivityDay,
  UsageBreakdownItem,
  UsageHeroDayPoint,
  UsageHourBucket,
  UsageKind,
  UsageLogSourceStatus,
  UsageRangePreset,
  UsageSeriesPoint,
  UsageSettings,
  UsageSource,
  UsageStatusPayload,
  UsageSummaryPayload,
  UsageSummaryQuery,
  BatchWorktreeRemoveItem,
  BatchWorktreeRemoveResult,
  SessionWorktreeLaunchOption,
  WatchdogHealthItem,
  WindowContext,
  WorkflowValidationResult,
  WorkspaceBranchSnapshot,
  WorkspaceConfigInput,
  WorktreeBoundSession,
  WorktreeBranchAction,
  WorktreeBranchInfo,
  WorktreeCreateResult,
  WorktreeCreateSpec,
  WorktreeGlobalSettings,
  WorktreeInfo,
  WorktreeInspection,
  WorktreeMergeOutcome,
  WorktreeRecreateMode,
  WorktreeRemoveResult,
  WorktreeSetupState,
  WorktreeState,
  WorkspaceRecord,
  WorkspaceWorktreeConfig,
} from "../types";

let mockPromptTemplatesState: PromptTemplateItem[] | null = null;
let mockRsiProposalsState: RsiProposalRecord[] | null = null;

const SAMPLE_DIFF = `diff --git a/apps/desktop/src/runtime.ts b/apps/desktop/src/runtime.ts
--- a/apps/desktop/src/runtime.ts
+++ b/apps/desktop/src/runtime.ts
@@ -14,9 +14,15 @@ export async function dispatchStepExecution(
   stepKey: string,
   runtimeId: string
 ) {
-  const session = await runtime.spawn(stepKey);
+  const lease = await vault.acquireReadonlyToken(flowId, stepKey);
+  const session = await runtime.spawn(stepKey, {
+    env: { ZEROFLOW_TOKEN: lease.token },
+    disableNativeSubagents: true,
+  });
+  if (!session.ok) {
+    throw new Error(\`Runtime \${runtimeId} failed to spawn step \${stepKey}\`);
+  }
   return session;
 }`;

const SAMPLE_PRD_MD = `---
title: ZeroFlow 桌面工作台交互增强 PRD
status: approved
owner: analyst
---

# ZeroFlow 桌面工作台交互增强 PRD

> 本规格文档由需求澄清节点 \`clarify\` 登记至 \`.zeroflow\` 只读交付金库。

## 1. 背景与目标

为提升多智能体长流程编排的可观测性与审阅效率，需要增强工作流详情页的三大核心交互：

1. **三栏自由拖拽调宽**：支持实时调整节点拓扑、编排会话与右侧面板宽度，并持久化偏好。
2. **交付件即时预览**：支持 Markdown 渲染预览、代码 Diff 着色与二进制图片/PDF 预览，支持弹窗放大。
3. **文档 Markdown 渲染**：\`README.md\` 与 \`RESUME.md\` 默认以排版良好的 Markdown 渲染展示，并保留源码切换。

## 2. 需求范围

| 模块 | 能力要求 | 验收优先级 |
| --- | --- | :---: |
| 布局引擎 | 拖拽分隔条 + 双击重置 + 窄屏自适应 | P0 |
| 交付件预览 | Markdown / Code Diff / Binary 预览 + 放大弹窗 | P0 |
| 文档面板 | GFM 表格、代码块、Frontmatter、注释隐藏 | P0 |

## 3. 验收标准

- [x] 拖拽左/右分隔条过程流畅，不出现文本误选或画布裁剪
- [x] 点击交付件「预览」可直接渲染正文，支持切换源码与版本 Diff
- [ ] 在亮色与暗色 5 套主题下对比度清晰

\`\`\`yaml
schema: zeroflow/v1
id: superpowers
verify_gate: required
\`\`\`
`;

const SAMPLE_YAML_FEATURE = `schema: zeroflow/v1
id: superpowers
name: Superpowers 工程研发交付流
version: 6.0.0
description: 智能分诊 -> 特性开发/系统化调试/小改动快车道三分支 -> 整分支终审与安全交付 -> 7 维度开发复盘与 RSI 进化
inputs:
  user_request:
    type: markdown
    required: true
    label: 请用大白话描述你想做什么、想改什么或遇到了什么问题
  target_branch:
    type: string
    default: main
orchestrator:
  agent: zf.core/orchestrator
  runtime: claude-code
  model: claude-sonnet-4-6
shared:
  runtime: codex
  skills: [zf-core]
security_floor:
  readonly_zeroflow: true
  disallow_native_subagent: false
  disallow_native_ask: true
  allow_orchestrator_patch: false
  protect_secrets: true
  forbidden_write_paths:
    - docs/superpowers
    - .superpowers
session_reminders:
  - title: 托管角色边界纪律（各节点只做本职工作）
    when: always
    content: >-
      在 ZeroFlow 托管节点中，你只加载本节点契约声明的 sp-* 方法论技能与 zf-core，严禁越权扩展加载其他节点技能。所有中间产物写入 \`$ZF_STAGE_DIR\`，正式交付件通过 \`zf submit\` 登记；禁止在业务仓库新建 \`docs/superpowers/\` 或 \`.superpowers/\`。
  - title: 头脑风暴强交互门禁（brainstorm）
    when: always
    roles:
      - executor
    nodes:
      - brainstorm
    content: >-
      当前任务已由工作流显式路由至 \`brainstorm\` 节点，即视为人类明确要求开展头脑风暴。严禁触发原版技能中「信息看似完整或用户未主动要求可直接出设计」的捷径！在起草 \`design-spec\` 并调用 \`zf_review_request\` 之前，必须先通过 \`zf_ask\` 与用户完成至少一轮意图澄清及 2–3 套备选方案选型确认（除非用户在原始需求中显式声明「跳过头脑风暴直接出设计」）。
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        label: 开始分诊
  - id: clarify
    order: 1
    name: 智能分诊与引导
    kind: task
    agent: agents/triage-guide.md
    outputs:
      - id: next
        kind: next
        label: 下一步
      - id: error
        kind: error
        label: 异常返工
    artifacts:
      - name: prd
        type: markdown
        template: templates/triage.md
        path: triage/brief.md
    review_gate:
      artifacts: [prd]
      required: true
  - id: design
    order: 2
    name: 头脑风暴与设计规格
    kind: task
    agent: agents/architect-designer.md
  - id: task-split
    order: 3
    name: 可执行计划拆分
    kind: task
    agent: agents/plan-architect.md
  - id: dev-tasks
    order: 4
    name: 并发隔离研发子工作流
    kind: workflow
    dynamic: true
    outputs:
      - id: next
        kind: next
        label: 收敛通过
      - id: error
        kind: error
        label: 失败回退
    workflow:
      orchestrator:
        agent: zf.core/orchestrator
        runtime: claude-code
      nodes:
        - id: start
          order: 0
          name: 开始
          kind: start
        - id: implement
          order: 1
          name: TDD 编码实现
          kind: task
          agent: agents/tdd-implementer.md
          runtime: codex
        - id: verify
          order: 2
          name: 两阶段独立审查
          kind: task
          agent: agents/code-reviewer.md
          runtime: claude-code
          outputs:
            - id: next
              kind: next
              label: 通过
            - id: error
              kind: error
              label: 修复重试
        - id: end
          order: 99
          name: 结束
          kind: end
      edges:
        - id: e-sub-1
          source: start
          source_output: next
          target: implement
        - id: e-sub-2
          source: implement
          source_output: next
          target: verify
        - id: e-sub-3
          source: verify
          source_output: next
          target: end
        - id: e-sub-err
          source: verify
          source_output: error
          target: implement
          label: 回炉修复
  - id: qa-suite
    order: 5
    name: 动态验收门禁
    kind: task
    dynamic: true
    agent: builtins/agents/tester.md
  - id: end
    order: 99
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: clarify
  - id: e2
    source: clarify
    source_output: next
    target: design
  - id: e3
    source: design
    source_output: next
    target: task-split
  - id: e4
    source: task-split
    source_output: next
    target: dev-tasks
  - id: e5
    source: dev-tasks
    source_output: next
    target: qa-suite
  - id: e6
    source: qa-suite
    source_output: next
    target: end
`;

const SAMPLE_YAML_BUGFIX = `schema: zeroflow/v1
id: superpowers
name: Superpowers 工程研发交付流（调试分支）
version: 6.0.0
description: 四阶段根因复现诊断 -> 修复与两阶段审查子工作流 -> 全量回归验收评审并归档
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: claude-code
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: repro
    order: 1
    name: 根因复现与诊断
    kind: task
    agent: agents/debugger.md
  - id: fix-cycle
    order: 2
    name: 最小化修复与自查子工作流
    kind: workflow
    dynamic: false
    workflow:
      orchestrator:
        agent: zf.core/orchestrator
        runtime: claude-code
      nodes:
        - id: start
          order: 0
          name: 开始
          kind: start
        - id: patch
          order: 1
          name: TDD 最小化修复补丁
          kind: task
          agent: agents/developer.md
          runtime: codex
        - id: self-review
          order: 2
          name: 两阶段代码审查与验证
          kind: task
          agent: agents/reviewer.md
          runtime: claude-code
        - id: end
          order: 3
          name: 结束
          kind: end
      edges:
        - id: fix-e1
          source: start
          source_output: next
          target: patch
        - id: fix-e2
          source: patch
          source_output: next
          target: self-review
        - id: fix-e3
          source: self-review
          source_output: error
          target: patch
        - id: fix-e4
          source: self-review
          source_output: next
          target: end
  - id: regression
    order: 3
    name: 全量回归验收与评审
    kind: task
    agent: builtins/agents/tester.md
  - id: end
    order: 99
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: repro
  - id: e2
    source: repro
    source_output: next
    target: fix-cycle
  - id: e3
    source: fix-cycle
    source_output: next
    target: regression
  - id: e4
    source: regression
    source_output: next
    target: end
`;

const SAMPLE_YAML_AUDIT = `schema: zeroflow/v1
id: security-audit
name: 沙箱安全渗透与合规审计
version: 2.0.0
description: 扫描 .zeroflow 只读防线、WIT 契约边界与依赖签名
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: claude-code
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: static-scan
    order: 1
    name: 静态契约检查
    kind: task
    agent: builtins/agents/reviewer.md
  - id: sandbox-probe
    order: 2
    name: 只读沙箱渗透验证
    kind: task
    agent: builtins/agents/tester.md
  - id: end
    order: 99
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: static-scan
  - id: e2
    source: static-scan
    source_output: next
    target: sandbox-probe
  - id: e3
    source: sandbox-probe
    source_output: next
    target: end
`;

/** 可编辑自定义工作流样例：覆盖共享 Skills/MCP/自定义 Hook、安全底线禁止写路径与会话提醒配置。 */
const SAMPLE_YAML_STANDARD_DELIVERY = `schema: zeroflow/v1
id: standard-delivery
name: 标准特性交付流
version: 1.0.0
description: 可编辑的自定义多阶段交付流样例，演示共享技能/MCP/自定义 Hook、禁止写入路径与会话提醒配置
orchestrator:
  agent: zf.core/orchestrator
shared:
  runtime: codex
  skills:
    - code-review-checklist
  mcp:
    - docs-search
  custom_hooks:
    - id: wf-post-write-check
      kind: command
      event: PostToolUse
      matcher: Write|Edit
      command: "echo '[hook] post-write check ok'"
      timeout_ms: 5000
      enabled: true
security_floor:
  readonly_zeroflow: true
  disallow_native_subagent: false
  disallow_native_ask: true
  allow_orchestrator_patch: false
  require_approval_for_patch: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/tmp-drafts
    - .scratch
session_reminders:
  - title: 交付件归档规范
    when: always
    content: "正式交付文档须先写入 $ZF_STAGE_DIR 并通过 zf artifact register 登记；禁止在 docs/tmp-drafts 或 .scratch 遗留草稿。"
  - title: 压缩恢复核查
    when: recovery_only
    roles:
      - executor
    nodes:
      - implement
    content: "恢复会话后请先运行 zf context 核对当前节点契约与未提交改动，再继续编码。"
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        label: 开始交付
  - id: plan
    order: 1
    name: 方案规划
    kind: task
    agent: worker
    artifacts:
      - name: delivery-plan
        type: markdown
        path: plan/delivery.md
        required: true
        review_required: true
    review_gate:
      artifacts:
        - delivery-plan
      required: true
      title: 请审阅交付方案
    outputs:
      - id: next
        kind: next
        label: 进入实现
  - id: implement
    order: 2
    name: 隔离编码与单测
    kind: task
    agent: worker
    worktree: isolated
    custom_hooks:
      - id: node-pre-bash-audit
        kind: command
        event: PreToolUse
        matcher: Bash
        command: "echo '[hook] implement pre-bash check'"
        timeout_ms: 3000
        enabled: true
    outputs:
      - id: next
        kind: next
        label: 提交验证
  - id: verify
    order: 3
    name: 回归验证与交付
    kind: task
    agent: worker
    artifacts:
      - name: verify-report
        type: markdown
        path: verify/report.md
        required: true
    outputs:
      - id: next
        kind: next
        label: 验证通过
      - id: error
        kind: error
        label: 退回修复
  - id: end
    order: 99
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: plan
  - id: e2
    source: plan
    source_output: next
    target: implement
  - id: e3
    source: implement
    source_output: next
    target: verify
  - id: e4
    source: verify
    source_output: next
    target: end
  - id: e5
    source: verify
    source_output: error
    target: implement
    label: 验证未通过返工
`;

const SAMPLE_OS = getPlatformOS();
const SAMPLE_SEP = SAMPLE_OS === "windows" ? "\\" : "/";
const SAMPLE_ROOT = getSampleProjectsRoot(SAMPLE_OS);
const SAMPLE_HOME = getSampleHomeDir(SAMPLE_OS);

const state: {
  workspaces: WorkspaceRecord[];
  flows: FlowRecord[];
  nodesByFlow: Record<string, NodeRecord[]>;
  edgesByFlow: Record<string, EdgeRecord[]>;
  artifactsByFlow: Record<string, ArtifactVersionRecord[]>;
  approvals: ApprovalRecord[];
  threads: InlineCommentThread[];
  transcripts: TranscriptItemRecord[];
  market: MarketEntry[];
  marketYamls: Record<string, string>;
  marketLayouts: Record<string, string>;
  runtimes: RuntimeInfo[];
  runtimeConfigs: RuntimeView[];
  plugins: PluginDescriptor[];
  pluginExtensions: Record<string, PluginExtensionSnapshot>;
  pluginConfigs: Record<string, Record<string, unknown>>;
  pluginSecrets: Record<string, Record<string, string>>;
  pluginUiState: Record<string, { syncCount: number; lastSyncedAt: string; lastAction: string }>;
  pluginBundles: SavedBundleRecord[];
  agents: AgentProfile[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
} = {
  workspaces: [
    {
      id: "ws-zeroflow",
      name: "ZeroFlow Core",
      root_path: `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroFlow`,
      default_runtime: "codex",
      default_model: "gpt-6.2-sol",
      default_reasoning_effort: "medium",
      max_concurrency: 3,
      skills: ["zf-core"],
      mcps: ["zeroflow-ui"],
      hooks: [],
      cli_tools: ["zf", "cargo"],
      env: {},
      worktree_config: {
        default_base_branch: "main",
        branch_template: "zf/{slug}",
        shared_directories: ["apps/desktop/node_modules", ".cache"],
        copy_paths: [".env.local"],
        setup_command: "pnpm --dir apps/desktop install --frozen-lockfile",
        setup_timeout_secs: 300,
      },
      created_at: "2026-12-04T09:12:00Z",
    },
    {
      id: "ws-zpf",
      name: "ZeroPluginFW",
      root_path: `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroPluginFW`,
      default_runtime: "claude-code",
      default_model: "sonnet",
      default_reasoning_effort: "medium",
      max_concurrency: 2,
      skills: ["zf-core"],
      mcps: ["zeroflow-ui"],
      hooks: [],
      cli_tools: ["zf"],
      env: {},
      worktree_config: {
        default_base_branch: "main",
        branch_template: "zf/{type}/{slug}",
        shared_directories: ["target-cache"],
        copy_paths: [".env"],
        setup_command: null,
        setup_timeout_secs: 300,
      },
      created_at: "2026-12-03T16:40:00Z",
    },
  ],
  flows: [
    {
      flow_id: "20261205-001",
      workspace_id: "ws-zeroflow",
      workflow_id: "superpowers",
      workflow_name: "Superpowers 工程研发交付流",
      workflow_version: "6.0.0",
      status: "running",
      workflow_yaml: SAMPLE_YAML_FEATURE,
      inputs_json: JSON.stringify({ requirement: "重构桌面端主题引擎与工作台 UI 组件库" }),
      session_title: "重构主题引擎与工作台 UI",
      orchestrator_session_id: "orch-sess-001",
      active_node_key: "dev-tasks/auth-token",
      total_reworks: 1,
      total_human_turns: 2,
      worktree_path: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow${SAMPLE_SEP}worktrees${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}refactor-theme-ui`,
      worktree_branch: "zf/refactor-theme-ui",
      worktree_base: "main",
      worktree_state: "ready",
      created_at: "2026-12-05T10:15:00Z",
      updated_at: "2026-12-05T15:40:00Z",
    },
    {
      flow_id: "20261205-002",
      workspace_id: "ws-zeroflow",
      workflow_id: "superpowers",
      workflow_name: "Superpowers 工程研发交付流",
      workflow_version: "6.0.0",
      status: "waiting_approval",
      workflow_yaml: SAMPLE_YAML_BUGFIX,
      inputs_json: JSON.stringify({ requirement: "修复 Windows 命名管道并发读写超时" }),
      session_title: "修复 Windows 命名管道并发超时",
      orchestrator_session_id: "orch-sess-002",
      active_node_key: "patch",
      total_reworks: 0,
      total_human_turns: 1,
      worktree_path: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow${SAMPLE_SEP}worktrees${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}fix-win-pipe-timeout`,
      worktree_branch: "zf/fix-win-pipe-timeout",
      worktree_base: "main",
      worktree_state: "ready",
      created_at: "2026-12-05T11:30:00Z",
      updated_at: "2026-12-05T15:25:00Z",
    },
    {
      flow_id: "20261205-003",
      workspace_id: "ws-zeroflow",
      workflow_id: "security-audit",
      workflow_name: "沙箱安全渗透与合规审计",
      workflow_version: "2.0.0",
      status: "pending",
      workflow_yaml: SAMPLE_YAML_AUDIT,
      inputs_json: JSON.stringify({ requirement: "验证 M6 阶段跨平台只读沙箱策略" }),
      session_title: "验证 M6 跨平台只读沙箱",
      orchestrator_session_id: null,
      active_node_key: "static-scan",
      total_reworks: 0,
      total_human_turns: 0,
      worktree_path: null,
      worktree_branch: null,
      worktree_base: null,
      worktree_state: null,
      created_at: "2026-12-05T14:20:00Z",
      updated_at: "2026-12-05T14:20:00Z",
    },
    {
      flow_id: "20261204-008",
      workspace_id: "ws-zeroflow",
      workflow_id: "superpowers",
      workflow_name: "Gerrit 行级评审台",
      workflow_version: "6.0.0",
      status: "reworking",
      workflow_yaml: SAMPLE_YAML_FEATURE,
      inputs_json: JSON.stringify({ requirement: "补齐 Split Diff 模式行号同步与批注高亮" }),
      session_title: "补齐 Split Diff 行号同步与批注",
      orchestrator_session_id: "orch-sess-008",
      active_node_key: "dev-tasks",
      total_reworks: 2,
      total_human_turns: 3,
      worktree_path: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow${SAMPLE_SEP}worktrees${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}gerrit-split-diff`,
      worktree_branch: "zf/gerrit-split-diff",
      worktree_base: "main",
      worktree_state: "missing",
      created_at: "2026-12-04T15:00:00Z",
      updated_at: "2026-12-05T09:10:00Z",
    },
    {
      flow_id: "20261203-012",
      workspace_id: "ws-zeroflow",
      workflow_id: "superpowers",
      workflow_name: "Delta Coalescer 120Hz 节流",
      workflow_version: "6.0.0",
      status: "completed",
      workflow_yaml: SAMPLE_YAML_BUGFIX,
      inputs_json: JSON.stringify({ requirement: "优化 Rust Core 到 WebView 的流式合并泵" }),
      session_title: "优化核心到 WebView 流式合并泵",
      orchestrator_session_id: "orch-sess-012",
      active_node_key: null,
      total_reworks: 0,
      total_human_turns: 1,
      worktree_path: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow${SAMPLE_SEP}worktrees${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}delta-coalescer-120hz`,
      worktree_branch: "zf/delta-coalescer-120hz",
      worktree_base: "main",
      worktree_state: "ready",
      created_at: "2026-12-03T09:30:00Z",
      updated_at: "2026-12-03T18:45:00Z",
    },
  ],
  nodesByFlow: {
    "20261205-001": [
      {
        flow_id: "20261205-001",
        node_key: "start",
        parent_node_key: null,
        node_id: "start",
        title: "开始",
        dir_rel_path: "00-start",
        kind: "start",
        is_dynamic: false,
        mode: "control",
        status: "completed",
        depends_on: [],
        outputs: [{ id: "next", kind: "next", label: "下一步" }],
        active_output: "next",
        agent_id: null,
        runtime_id: null,
        model_id: null,
        resume_session_id: null,
        last_summary: null,
        attempts: 1,
        rework_count: 0,
        human_turns: 0,
        started_at: "2026-12-05T10:15:00Z",
        finished_at: "2026-12-05T10:15:01Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "clarify",
        parent_node_key: null,
        node_id: "clarify",
        title: "01 · 需求澄清",
        dir_rel_path: "01-clarify",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "completed",
        depends_on: ["start"],
        outputs: [
          { id: "next", kind: "next", label: "下一步" },
          { id: "error", kind: "error", label: "返工" },
        ],
        active_output: "next",
        agent_id: "builtins/agents/analyst.md",
        runtime_id: "claude-code",
        model_id: "claude-sonnet-4-6",
        resume_session_id: "claude-sess-101",
        last_summary: "需求澄清 PRD 已完成并归档",
        attempts: 1,
        rework_count: 0,
        human_turns: 1,
        started_at: "2026-12-05T10:15:10Z",
        finished_at: "2026-12-05T10:21:00Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "design",
        parent_node_key: null,
        node_id: "design",
        title: "02 · 架构与方案设计",
        dir_rel_path: "02-design",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "completed",
        depends_on: ["clarify"],
        outputs: [{ id: "next", kind: "next", label: "下一步" }],
        active_output: "next",
        agent_id: "builtins/agents/architect.md",
        runtime_id: "claude-code",
        model_id: "claude-sonnet-4",
        resume_session_id: "claude-sess-201",
        last_summary: "完成节点与子工作流统一编排架构",
        attempts: 1,
        rework_count: 0,
        human_turns: 0,
        started_at: "2026-12-05T10:22:00Z",
        finished_at: "2026-12-05T10:39:00Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "task-split",
        parent_node_key: null,
        node_id: "task-split",
        title: "03 · 开发任务拆分",
        dir_rel_path: "03-task-split",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "completed",
        depends_on: ["design"],
        outputs: [{ id: "next", kind: "next", label: "下一步" }],
        active_output: "next",
        agent_id: "builtins/agents/planner.md",
        runtime_id: "codex",
        model_id: "gpt-5-codex",
        resume_session_id: "codex-sess-301",
        last_summary: "已产出并行研发裂化计划",
        attempts: 1,
        rework_count: 0,
        human_turns: 1,
        started_at: "2026-12-05T10:40:00Z",
        finished_at: "2026-12-05T10:48:00Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks",
        parent_node_key: null,
        node_id: "dev-tasks",
        title: "04 · 并行研发子工作流",
        dir_rel_path: "04-dev-tasks",
        kind: "workflow",
        is_dynamic: true,
        mode: "workflow",
        status: "running",
        depends_on: ["task-split"],
        outputs: [
          { id: "next", kind: "next", label: "收敛通过" },
          { id: "error", kind: "error", label: "失败回退" },
        ],
        active_output: null,
        agent_id: null,
        runtime_id: "codex",
        model_id: "gpt-5-codex",
        resume_session_id: null,
        last_summary: null,
        attempts: 1,
        rework_count: 1,
        human_turns: 0,
        started_at: "2026-12-05T10:50:00Z",
        finished_at: null,
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks/start",
        parent_node_key: "dev-tasks",
        node_id: "start",
        title: "子流开始",
        dir_rel_path: "04-dev-tasks/00-start",
        kind: "start",
        is_dynamic: false,
        mode: "control",
        status: "completed",
        depends_on: [],
        outputs: [{ id: "next", kind: "next", label: "下一步" }],
        active_output: "next",
        agent_id: null,
        runtime_id: null,
        model_id: null,
        resume_session_id: null,
        last_summary: null,
        attempts: 1,
        rework_count: 0,
        human_turns: 0,
        started_at: "2026-12-05T10:50:05Z",
        finished_at: "2026-12-05T10:50:06Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks/token-layer",
        parent_node_key: "dev-tasks",
        node_id: "token-layer",
        title: "设计 Token 与亮暗切换引擎",
        dir_rel_path: "04-dev-tasks/token-layer",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "completed",
        depends_on: ["dev-tasks/start"],
        outputs: [{ id: "next", kind: "next", label: "下一步" }],
        active_output: "next",
        agent_id: "builtins/agents/developer.md",
        runtime_id: "codex",
        model_id: "gpt-5-codex",
        resume_session_id: "codex-sess-401",
        last_summary: "完成 Theme Token 引擎",
        attempts: 1,
        rework_count: 0,
        human_turns: 0,
        started_at: "2026-12-05T10:51:00Z",
        finished_at: "2026-12-05T11:20:00Z",
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks/auth-token",
        parent_node_key: "dev-tasks",
        node_id: "auth-token",
        title: "UI 原语组件库与工作台视图",
        dir_rel_path: "04-dev-tasks/auth-token",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "running",
        depends_on: ["dev-tasks/token-layer"],
        outputs: [
          { id: "next", kind: "next", label: "通过" },
          { id: "error", kind: "error", label: "异常重试" },
        ],
        active_output: null,
        agent_id: "builtins/agents/developer.md",
        runtime_id: "codex",
        model_id: "gpt-5-codex",
        resume_session_id: "codex-sess-991",
        last_summary: null,
        attempts: 2,
        rework_count: 1,
        human_turns: 0,
        started_at: "2026-12-05T11:22:00Z",
        finished_at: null,
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks/e2e-verify",
        parent_node_key: "dev-tasks",
        node_id: "e2e-verify",
        title: "视觉回归与构建校验",
        dir_rel_path: "04-dev-tasks/e2e-verify",
        kind: "task",
        is_dynamic: false,
        mode: "standard",
        status: "pending",
        depends_on: ["dev-tasks/auth-token"],
        outputs: [
          { id: "next", kind: "next", label: "通过" },
          { id: "error", kind: "error", label: "回炉修改" },
        ],
        active_output: null,
        agent_id: "builtins/agents/tester.md",
        runtime_id: "claude-code",
        model_id: "claude-sonnet-4-6",
        resume_session_id: null,
        last_summary: null,
        attempts: 0,
        rework_count: 0,
        human_turns: 0,
        started_at: null,
        finished_at: null,
      },
      {
        flow_id: "20261205-001",
        node_key: "dev-tasks/end",
        parent_node_key: "dev-tasks",
        node_id: "end",
        title: "子流结束",
        dir_rel_path: "04-dev-tasks/99-end",
        kind: "end",
        is_dynamic: false,
        mode: "control",
        status: "pending",
        depends_on: ["dev-tasks/e2e-verify"],
        outputs: [],
        active_output: null,
        agent_id: null,
        runtime_id: null,
        model_id: null,
        resume_session_id: null,
        last_summary: null,
        attempts: 0,
        rework_count: 0,
        human_turns: 0,
        started_at: null,
        finished_at: null,
      },
      {
        flow_id: "20261205-001",
        node_key: "qa-suite",
        parent_node_key: null,
        node_id: "qa-suite",
        title: "05 · 动态验收门禁",
        dir_rel_path: "05-qa-suite",
        kind: "task",
        is_dynamic: true,
        mode: "dynamic",
        status: "pending",
        depends_on: ["dev-tasks"],
        outputs: [
          { id: "next", kind: "next", label: "验收通过" },
          { id: "error", kind: "error", label: "打回修复" },
        ],
        active_output: null,
        agent_id: null,
        runtime_id: "codex",
        model_id: "gpt-5-codex",
        resume_session_id: null,
        last_summary: null,
        attempts: 0,
        rework_count: 0,
        human_turns: 0,
        started_at: null,
        finished_at: null,
      },
      {
        flow_id: "20261205-001",
        node_key: "end",
        parent_node_key: null,
        node_id: "end",
        title: "结束",
        dir_rel_path: "99-end",
        kind: "end",
        is_dynamic: false,
        mode: "control",
        status: "pending",
        depends_on: ["qa-suite"],
        outputs: [],
        active_output: null,
        agent_id: null,
        runtime_id: null,
        model_id: null,
        resume_session_id: null,
        last_summary: null,
        attempts: 0,
        rework_count: 0,
        human_turns: 0,
        started_at: null,
        finished_at: null,
      },
    ],
  },
  edgesByFlow: {
    "20261205-001": [
      { flow_id: "20261205-001", edge_id: "e0", scope_node_key: null, source_key: "start", source_output: "next", target_key: "clarify", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "e1", scope_node_key: null, source_key: "clarify", source_output: "next", target_key: "design", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "e2", scope_node_key: null, source_key: "design", source_output: "next", target_key: "task-split", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "e3", scope_node_key: null, source_key: "task-split", source_output: "next", target_key: "dev-tasks", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "e4", scope_node_key: null, source_key: "dev-tasks", source_output: "next", target_key: "qa-suite", label: null, active: false },
      { flow_id: "20261205-001", edge_id: "e5", scope_node_key: null, source_key: "qa-suite", source_output: "next", target_key: "end", label: null, active: false },
      { flow_id: "20261205-001", edge_id: "es1", scope_node_key: "dev-tasks", source_key: "dev-tasks/start", source_output: "next", target_key: "dev-tasks/token-layer", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "es2", scope_node_key: "dev-tasks", source_key: "dev-tasks/token-layer", source_output: "next", target_key: "dev-tasks/auth-token", label: null, active: true },
      { flow_id: "20261205-001", edge_id: "es3", scope_node_key: "dev-tasks", source_key: "dev-tasks/auth-token", source_output: "next", target_key: "dev-tasks/e2e-verify", label: null, active: false },
      { flow_id: "20261205-001", edge_id: "es-err", scope_node_key: "dev-tasks", source_key: "dev-tasks/e2e-verify", source_output: "error", target_key: "dev-tasks/auth-token", label: "异常回退", active: false },
      { flow_id: "20261205-001", edge_id: "es4", scope_node_key: "dev-tasks", source_key: "dev-tasks/e2e-verify", source_output: "next", target_key: "dev-tasks/end", label: null, active: false },
    ],
  },
  artifactsByFlow: {
    "20261205-001": [
      {
        flow_id: "20261205-001",
        artifact_key: "clarify.prd",
        version: 1,
        node_key: "clarify",
        name: "prd",
        artifact_type: "markdown",
        relative_path: "review/prd.md",
        blake3: "9f4c7a12e8b24d33c091a7f5d2218c9012f3a6e4",
        size_bytes: 4280,
        mime: "text/markdown",
        git_checkpoint_ref: null,
        changed_files: [],
        registered_by: "analyst",
        created_at: "2026-12-05T10:20:30Z",
      },
      {
        flow_id: "20261205-001",
        artifact_key: "dev-tasks/auth-token.patch",
        version: 2,
        node_key: "dev-tasks/auth-token",
        name: "patch",
        artifact_type: "code",
        relative_path: "patches/ui-redesign-v2.diff",
        blake3: "4d118e3b9f12c7098ab3477c89e1f009a12d7833",
        size_bytes: 18420,
        mime: "text/x-diff",
        git_checkpoint_ref: "refs/zeroflow/checkpoints/20261205-001/v2",
        changed_files: [
          "apps/desktop/src/styles/tokens.css",
          "apps/desktop/src/theme/ThemeProvider.tsx",
        ],
        registered_by: "developer",
        created_at: "2026-12-05T11:44:00Z",
      },
    ],
  },
  approvals: [
    {
      approval_id: "apr-review-105",
      flow_id: "20261205-001",
      node_key: "clarify",
      kind: "artifact_review",
      status: "pending",
      payload: {
        kind: "artifact_review",
        title: "评审需求规格说明书: prd.md (v2)",
        artifact_key: "prd",
        artifact_type: "markdown",
        patchset_version: 2,
        compare_from_version: 1,
      },
      verdict: null,
      resume_session_id: "claude-sess-105",
      created_at: "2026-12-05T15:30:00Z",
      resolved_at: null,
    },
    {
      approval_id: "apr-ask-106",
      flow_id: "20261205-001",
      node_key: "design",
      kind: "question",
      status: "pending",
      payload: {
        kind: "question",
        questions: [
          {
            header: "架构方案",
            question: "内置交互工具（提问 / 产物评审 / 权限审批）采用哪种暴露方式？",
            multi_select: false,
            options: [
              {
                label: "方案 A：CLI-first + 3 工具精简 UI MCP（推荐）",
                description: "常规流转走 zf CLI，3 个高频 UI 阻塞交互通过 zeroflow-ui MCP 提供结构化输入并保留 1:1 CLI 兜底。",
                preview: "zeroflow-ui MCP (3 tools):\n  - zf_ask\n  - zf_review_request\n  - zf_permission_request\n其余 11+ 工具全部收敛为 zf CLI",
              },
              {
                label: "方案 B：纯 CLI（零内置 MCP）",
                description: "所有能力全部走命令行参数或 stdin JSON，彻底移除内置 MCP。",
                preview: "zf ask --stdin <<'EOF'\n{ \"questions\": [...] }\nEOF",
              },
            ],
          },
          {
            header: "验收范围",
            question: "本次评审需要额外开启哪些核验项？",
            multi_select: true,
            options: [
              {
                label: "BLAKE3 完整性校验",
                description: "验证已登记产物未被静默篡改",
              },
              {
                label: "递归子节点交付检查",
                description: "工作流节点收尾前自动检查全部子节点 .zf-completion.md",
              },
              {
                label: "亮暗双模式对比度审计",
                description: "在 石墨 (Graphite) / 靛紫 (Indigo) 的亮暗模式下检查可读性",
              },
            ],
          },
        ],
      },
      verdict: null,
      resume_session_id: "claude-sess-106",
      created_at: "2026-12-05T15:26:00Z",
      resolved_at: null,
    },
    {
      approval_id: "apr-review-104",
      flow_id: "20261205-002",
      node_key: "patch",
      kind: "artifact_review",
      status: "pending",
      payload: {
        kind: "artifact_review",
        title: "审批代码交付件: dispatch-node-sandbox.diff (v2)",
        artifact_key: "dev-tasks/auth-token.patch",
        artifact_type: "code",
        patchset_version: 2,
        compare_from_version: 1,
      },
      verdict: null,
      resume_session_id: "codex-sess-204",
      created_at: "2026-12-05T15:20:00Z",
      resolved_at: null,
    },
    {
      approval_id: "apr-plan-103",
      flow_id: "20261205-001",
      node_key: "dev-tasks",
      kind: "plan_gate",
      status: "pending",
      payload: {
        kind: "plan_gate",
        title: "确认 dynamic 动态任务拆分计划",
        summary: "共拆分为 3 个独立子任务，采用 Git isolated worktree 并行交付并由 verify 门禁校验。",
        tasks: [
          { id: "token-layer", title: "建立 3 层 CSS Token 与亮暗/主题引擎", depends_on: [] },
          { id: "ui-primitives", title: "构建 ZeroFlow UI 原语组件库", depends_on: ["token-layer"] },
          { id: "e2e-verify", title: "TypeScript 与浏览器多主题视觉回归", depends_on: ["ui-primitives"] },
        ],
      },
      verdict: null,
      resume_session_id: null,
      created_at: "2026-12-05T14:55:00Z",
      resolved_at: null,
    },
    {
      approval_id: "apr-perm-102",
      flow_id: "20261205-001",
      node_key: "dev-tasks/auth-token",
      kind: "permission",
      status: "pending",
      payload: {
        kind: "permission",
        title: "请求执行前端生产构建校验命令",
        action: "shell.exec",
        resource: "yarn --cwd apps/desktop build",
        reason: "需要验证所有新 UI 组件与主题 CSS 在 TypeScript strict 模式下的编译输出。",
      },
      verdict: null,
      resume_session_id: "claude-sess-102",
      created_at: "2026-12-05T14:40:00Z",
      resolved_at: null,
    },
    {
      approval_id: "apr-ask-101",
      flow_id: "20261205-001",
      node_key: "clarify",
      kind: "question",
      status: "resolved",
      payload: {
        kind: "question",
        title: "确认默认外观与主题方向",
        prompt: "请选择 ZeroFlow 桌面工作台的默认视觉参考风格与明暗默认设置：",
        fields: [
          {
            key: "default_style",
            label: "默认主风格预设",
            field_type: "single_select",
            required: true,
            options: ["石墨 (Graphite)", "靛紫 (Indigo)", "Zero 信号绿"],
            default_value: "石墨 (Graphite)",
          },
          {
            key: "notes",
            label: "补充设计要求",
            field_type: "text",
            required: false,
            options: [],
          },
        ],
      },
      verdict: {
        verdict: "answered",
        answers: {
          default_style: "石墨 (Graphite)",
          notes: "支持亮暗切换与多主题预设",
        },
      },
      resume_session_id: "claude-sess-101",
      created_at: "2026-12-05T10:18:00Z",
      resolved_at: "2026-12-05T10:19:40Z",
    },
  ],
  threads: [
    {
      thread_id: "thr-prd-001",
      flow_id: "20261205-001",
      artifact_key: "prd",
      patchset_version: 2,
      file_path: "review/prd.md",
      side: "new",
      line_start: 15,
      line_end: 18,
      quoted_snippet: "2. **交付件即时预览**：支持 Markdown 渲染预览、代码 Diff 着色与二进制图片/PDF 预览",
      severity: "suggestion",
      status: "open",
      comments: [
        {
          author: "reviewer",
          created_at: "2026-12-05T15:31:00Z",
          body: "建议补充说明：Markdown 渲染视图支持按块级原文位置直接添加 Gerrit 风格批注，且代码块需支持 highlight.js 语法高亮。",
        },
      ],
    },
    {
      thread_id: "thr-001",
      flow_id: "20261205-002",
      artifact_key: "dev-tasks/auth-token.patch",
      patchset_version: 2,
      file_path: "apps/desktop/src/runtime.ts",
      side: "new",
      line_start: 17,
      line_end: 17,
      quoted_snippet: "+  const lease = await vault.acquireReadonlyToken(flowId, stepKey);",
      severity: "suggestion",
      status: "open",
      comments: [
        {
          author: "reviewer",
          created_at: "2026-12-05T15:22:00Z",
          body: "建议在 spawn 失败分支确保释放 readonly token 租约。",
        },
      ],
    },
  ],
  transcripts: [
    {
      id: 1,
      flow_id: "20261205-001",
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "工作流 `20261205-001` 前置阶段已完成，目前已进入 `dev-tasks` 并行研发子工作流并正在执行 `dev-tasks/auth-token`。\n\n- **已完成**：`start`、`clarify`、`design`、`task-split`、`dev-tasks/token-layer`\n- **运行中**：`dev-tasks/auth-token`\n- **待执行**：`dev-tasks/e2e-verify` → `dev-tasks/end` → `qa-suite`",
      metadata_json: JSON.stringify({
        model_id: "gpt-5-codex",
        duration_ms: 4820,
        thinking: {
          duration_s: 1.6,
          content:
            "检查 SQLite DAG 状态快照：前置阶段节点已归档，`dev-tasks` 子工作流已展开，其中 `token-layer` 完成，`auth-token` 进入第 2 次尝试。下游 `qa-suite` 处于 `pending` 状态，等待子工作流收敛。",
        },
        tool_calls: [
          {
            id: "tc-101",
            kind: "read",
            title: "Read",
            target: ".zeroflow/flows/20261205-001/README.md",
            status: "done",
            duration_ms: 42,
            output: "flow_id: 20261205-001\nactive_node: dev-tasks/auth-token\nreworks: 1",
          },
          {
            id: "tc-102",
            kind: "dispatch",
            title: "Dispatched",
            target: "dev-tasks/auth-token (codex / gpt-5-codex)",
            status: "done",
            duration_ms: 310,
            output: "session_id: codex-sess-991\nworktree: isolated",
          },
        ],
      }),
      created_at: "2026-12-05T10:50:12Z",
    },
    {
      id: 9001,
      flow_id: "20261205-001",
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "system",
      runtime_id: "codex",
      model_id: "gpt-6.2-sol",
      content: "已从 claude-code 切换至 codex",
      metadata_json: JSON.stringify({
        runtime_switch: {
          from_runtime: "claude-code",
          from_model: "sonnet",
          to_runtime: "codex",
          to_model: "gpt-6.2-sol",
          reason: "manual_switch",
          carried_context: true,
          handoff_mode: "fresh_full",
          turns_carried: 6,
          total_turns: 6,
          tool_evidence_count: 4,
          stale_files_count: 0,
          truncated: false,
          handoff_preview:
            "### 当前状态摘要\n- 已修改文件：crates/zf-orchestrator/src/session_handoff.rs\n\n### 历史对话与工具证据\n[用户]\n请继续完善跨运行时上下文交接。",
        },
      }),
      created_at: "2026-12-05T11:24:30Z",
    },
    {
      id: 2,
      flow_id: "20261205-001",
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "human",
      runtime_id: null,
      model_id: null,
      content: "把拓扑图改成带流动箭头的流程图，对话区域重构并支持打断、退回和追加。",
      metadata_json: JSON.stringify({
        attachments: [
          {
            id: "att-seed-1",
            name: "chat-ui-spec.md",
            size: 3840,
            mime: "text/markdown",
          },
        ],
        prompt_trace: {
          user_prompt:
            "工作流 `ZeroFlow 桌面工作台升级` (20261205-001) 状态：`running`；本编排会话：`zfa-orch-001`；就绪节点：[\"dev-tasks/auth-token\"]；待审批：[]。\n请先在终端执行 `zf flow status` 核对状态，按 `zf-orchestrator` 规范通过 `zf dispatch run` / `zf node accept` / `zf node rework` / `zf flow archive` 推进；需向人类提问时调用 `zf_ask`（或 `zf ask`）。\n\n用户消息：\n把拓扑图改成带流动箭头的流程图，对话区域重构并支持打断、退回和追加。\n\n[上传附件]\n- chat-ui-spec.md (3.8 KB, text/markdown) -> .zeroflow/flows/20261205-001/attachments/chat-ui-spec.md",
          user_prompt_bytes: 582,
        },
      }),
      created_at: "2026-12-05T11:25:00Z",
    },
    {
      id: 3,
      flow_id: "20261205-001",
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "已将需求同步到当前执行上下文：\n\n1. **统一节点拓扑**：移除 Step 层，子工作流进入即展开、退出自动折叠。\n2. **对话流**：工作过程收敛为 `Worked for` 可折叠工作区，支持流式 Markdown 渲染。\n3. **会话管控**：支持停止/打断（级联停止子节点）、轮次退回及队列追加/即时插入。",
      metadata_json: JSON.stringify({
        model_id: "gpt-5-codex",
        duration_ms: 6150,
        thinking: {
          duration_s: 2.3,
          content:
            "优化 MessagesTimeline 工作折叠逻辑：将 thinking、tool_call、child_node 收敛进可折叠工作轨迹，默认已完成轮次折叠、运行中及最近打断轮次展开。",
        },
        tool_calls: [
          {
            id: "tc-201",
            kind: "read",
            title: "Read",
            target: "apps/desktop/src/views/FlowDetailView.tsx",
            input: JSON.stringify({
              file_path: "apps/desktop/src/views/FlowDetailView.tsx",
              offset: 48,
              limit: 6,
            }),
            status: "done",
            duration_ms: 28,
            output: [
              "    48→import {",
              "    49→  MessagesTimeline,",
              "    50→  type UndoAssistantPayload,",
              "    51→} from \"../components/chat/MessagesTimeline\";",
              "    52→import { FlowTopologyGraph } from \"../components/flow/FlowTopologyGraph\";",
              "    53→export const FLOW_DEFAULT_TAB = \"canvas\";",
            ].join("\n"),
          },
          {
            id: "tc-201b",
            kind: "search",
            title: "Grep",
            target: "expandSubflowNodes",
            input: JSON.stringify({
              pattern: "expandSubflowNodes",
              path: "apps/desktop/src/components/flow",
              glob: "*.{ts,tsx}",
            }),
            status: "done",
            duration_ms: 41,
            output: [
              "apps/desktop/src/components/flow/FlowTopologyGraph.tsx:6:    nodes={expanded ? expandSubflowNodes(nodes, activeSubflowId) : nodes}",
              "apps/desktop/src/components/flow/subflowLayout.ts:2:export function expandSubflowNodes<T extends { id: string }>(nodes: T[], subflowId?: string): T[] {",
            ].join("\n"),
          },
          {
            id: "tc-201c",
            kind: "command",
            title: "Bash",
            target: "npm run typecheck && npm run build",
            input: JSON.stringify({
              command: "cd apps/desktop && ./node_modules/.bin/tsc --noEmit && ./node_modules/.bin/vite build",
              cwd: "apps/desktop",
            }),
            status: "done",
            duration_ms: 1580,
            output: [
              "vite v6.4.6 building for production...",
              "✓ 1828 modules transformed.",
              "dist/index.html   2.03 kB │ gzip: 0.79 kB",
              "✓ built in 1.58s",
            ].join("\n"),
          },
          {
            id: "tc-201d",
            kind: "command",
            title: "mcp__zeroflow-core__zf_flow_status",
            target: JSON.stringify({ flow_id: "20261205-001", include_nodes: true }),
            input: JSON.stringify({ flow_id: "20261205-001", include_nodes: true }),
            status: "done",
            duration_ms: 19,
            output: JSON.stringify([
              {
                type: "text",
                text: JSON.stringify({
                  flow_id: "20261205-001",
                  status: "running",
                  active_node: "dev-tasks",
                }),
              },
            ]),
          },
          {
            id: "tc-202",
            kind: "edit",
            title: "Edit",
            target: "apps/desktop/src/components/flow/FlowTopologyGraph.tsx",
            input: JSON.stringify({
              file_path: "apps/desktop/src/components/flow/FlowTopologyGraph.tsx",
              old_string:
                "export function FlowTopologyGraph({ nodes, edges }: Props) {\n  const expanded = false;\n  return (\n    <ReactFlow\n      nodes={nodes}\n      edges={edges}\n      fitView={false}\n    />\n  );\n}",
              new_string:
                "export function FlowTopologyGraph({ nodes, edges, activeSubflowId }: Props) {\n  const expanded = Boolean(activeSubflowId);\n  return (\n    <ReactFlow\n      nodes={expanded ? expandSubflowNodes(nodes, activeSubflowId) : nodes}\n      edges={edges}\n      fitView\n    />\n  );\n}",
            }),
            status: "done",
            duration_ms: 190,
            output: "The file apps/desktop/src/components/flow/FlowTopologyGraph.tsx has been updated successfully.",
          },
          {
            id: "tc-203",
            kind: "edit",
            title: "Write",
            target: "apps/desktop/src/components/flow/subflowLayout.ts",
            input: JSON.stringify({
              file_path: "apps/desktop/src/components/flow/subflowLayout.ts",
              content:
                "/** 根据当前活跃子工作流动态展开节点坐标 */\nexport function expandSubflowNodes<T extends { id: string }>(nodes: T[], subflowId?: string): T[] {\n  if (!subflowId) return nodes;\n  return nodes.map((node) => ({ ...node }));\n}\n",
            }),
            status: "done",
            duration_ms: 92,
            output: "File created successfully",
          },
        ],
      }),
      created_at: "2026-12-05T11:25:04Z",
    },
    {
      id: 4,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "system",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "**子工作流编排派发（来自 `总编排 Agent` · 会话 `zfa-001-4`）**\n\n请负责 `dev-tasks` 并行研发子工作流内部节点编排，依次完成设计 Token 引擎、UI 原语组件库与视觉回归校验，并向总编排汇报。",
      metadata_json: JSON.stringify({
        is_dispatch_brief: true,
        dispatch_header: "子工作流编排派发（来自 总编排 Agent · 会话 zfa-001-4）",
        raw_brief:
          "请负责 `dev-tasks` 并行研发子工作流内部节点编排，依次完成设计 Token 引擎、UI 原语组件库与视觉回归校验，并向总编排汇报。",
        dispatch_run_id: "zfa-001-4",
        role: "sub_orchestrator",
        dispatched_by_node_key: "_orchestrator",
        prompt_trace: {
          user_prompt:
            "请负责 `dev-tasks` 并行研发子工作流内部节点编排，依次完成设计 Token 引擎、UI 原语组件库与视觉回归校验，并向总编排汇报。\n\n---\n### ZeroFlow 子工作流编排上下文\n- **负责工作流节点**：`dev-tasks` (并行研发子工作流)\n- **本子编排会话 ID (`run_id`)**：`zfa-001-4`\n- **上一级编排 Agent（唯一回报对象）**：`_orchestrator`（会话 ID：`zfa-orch-001`）\n- **动态拆分模式**：`true`（上游计划来源：`task-split.plan`）\n- **用户原始任务要求**：\n  完成 ZeroFlow 桌面工作台 Modern UI 重构与全链路透明化。\n- **内部子节点列表**：\n  - `dev-tasks/token-layer` (设计 Token 引擎, kind=`task`, status=`completed`)\n  - `dev-tasks/auth-token` (UI 原语与令牌接入, kind=`task`, status=`running`)\n  - `dev-tasks/e2e-verify` (视觉回归校验, kind=`task`, status=`pending`)\n- **内部路由边**：\n  - `dev-tasks/start`:[next] -> `dev-tasks/token-layer`\n  - `dev-tasks/token-layer`:[done] -> `dev-tasks/auth-token`\n  - `dev-tasks/auth-token`:[done] -> `dev-tasks/e2e-verify`\n- **子工作流作用域与收口提示**：仅编排 `dev-tasks` 内部子节点；仅当内部 `dev-tasks/end` 全部完成时，执行 `zf node finish --output done --summary \"...\"` 向直接上级 `_orchestrator` 回报。",
          user_prompt_bytes: 1126,
        },
      }),
      created_at: "2026-12-05T10:50:02Z",
    },
    {
      id: 5,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "thinking",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "检查 `dev-tasks` 子工作流拓扑与上游任务拆分计划：`token-layer` 无前置依赖，先初始化 `dev-tasks/start` 并异步派发 `dev-tasks/token-layer`。",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T10:50:04Z",
    },
    {
      id: 6,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "tool_call",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "tc-sub-1: Bash: zf dispatch run --target dev-tasks/token-layer --brief \"实现三层设计 Token 与亮暗切换引擎\"",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T10:50:06Z",
    },
    {
      id: 7,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "tool_result",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content: "tc-sub-1 (err=false): {\"async\":true,\"run_id\":\"zfa-001-5\",\"node_key\":\"dev-tasks/token-layer\"}",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T10:50:07Z",
    },
    {
      id: 8,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "已初始化 `dev-tasks` 子工作流并异步派发 `dev-tasks/token-layer`，等待子节点完成回报后继续路由至 `dev-tasks/auth-token`。",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T10:50:09Z",
    },
    {
      id: 9,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "system",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "节点 `dev-tasks/token-layer` 已主动上报完成（出口：`next`）：完成 Theme Token 引擎与 5 套双模态主题。\n- 交付件齐全性：`complete=true`",
      metadata_json: JSON.stringify({
        agent_message_id: "msg-sub-401",
        from_node_key: "dev-tasks/token-layer",
        kind: "agent_message",
      }),
      created_at: "2026-12-05T11:20:05Z",
    },
    {
      id: 10,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "tool_call",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "tc-sub-2: Bash: zf dispatch run --target dev-tasks/auth-token --brief \"构建 UI 原语组件库与工作台视图\"",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T11:21:00Z",
    },
    {
      id: 11,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks",
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content:
        "已核查 `dev-tasks/token-layer` 交付件齐全并提交完成，现已派发下游节点 `dev-tasks/auth-token` 继续执行。",
      metadata_json: JSON.stringify({ session_id: "suborch-sess-400" }),
      created_at: "2026-12-05T11:21:05Z",
    },
    {
      id: 12,
      flow_id: "20261205-001",
      channel: "subagent",
      node_key: "dev-tasks/auth-token",
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      content: "已完成 UI 原语组件库、5 套双模态主题与工作台重构。",
      metadata_json: JSON.stringify({}),
      created_at: "2026-12-05T11:40:00Z",
    },
  ],
  market: [
    {
      id: "superpowers",
      name: "Superpowers 工程研发交付流",
      version: "6.0.0",
      publisher: "zeroflow:official",
      description: "超越原版 Superpowers 插件的完整工程研发交付流：智能分诊、三分支、并发隔离 TDD/两阶段审查、终审交付与 RSI 自我进化。",
      tags: ["official", "builtin", "superpowers", "sdlc", "rsi"],
      archive_rel_path: "builtins/workflows/superpowers.zfw",
      blake3: "8b31e9f0c4128a7d6f552194a0bcde8177204f9a",
    },
    {
      id: "security-audit",
      name: "沙箱安全渗透与合规审计",
      version: "2.0.0",
      publisher: "zeroflow.security",
      description: "自动化验证 .zeroflow 只读金库、ZPF WIT 契约边界及签名校验。",
      tags: ["security", "audit", "zpf"],
      archive_rel_path: "builtins/workflows/security-audit.zfw",
      blake3: "c7910f2e84d3b661a904e552c871904b331fa20e",
    },
    {
      id: "standard-delivery",
      name: "标准特性交付流",
      version: "1.0.0",
      publisher: "local.studio",
      description: "可编辑的自定义多阶段交付流样例：演示工作流级共享 Skills/MCP/Hook、禁止写入路径与会话提醒配置。",
      tags: ["custom", "sdlc"],
      archive_rel_path: "local/standard-delivery-1.0.0.zfw",
      blake3: "d42a7e19b0c53f8a6e14290b7c3d8e5f1a209c41",
    },
  ],
  marketYamls: {
    superpowers: SAMPLE_YAML_FEATURE,
    "security-audit": SAMPLE_YAML_AUDIT,
    "standard-delivery": SAMPLE_YAML_STANDARD_DELIVERY,
  },
  marketLayouts: {},
  runtimes: [
    {
      id: "codex",
      display_name: "OpenAI Codex CLI",
      cli_version: "0.172.0",
      binary_path:
        SAMPLE_OS === "windows"
          ? "D:\\Users\\nick\\AppData\\Local\\Programs\\OpenAI\\Codex\\bin\\codex.exe"
          : "/opt/homebrew/bin/codex",
      online: true,
      authenticated: true,
      account_label: "huqihan@live.com (chatgpt · plus)",
      status_message: "在线就绪 · 已发现 2 个真实模型（预览模式）",
      capabilities: {
        transport: "app-server",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: true,
        skill_delivery: "native-roots",
        instructions_each_start: false,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: true,
        },
      },
      slash_commands: [
        {
          name: "compact",
          description: "压缩当前 Codex 会话上下文（thread/compact/start）",
          argument_hint: null,
          kind: "command",
          source: "builtin",
        },
        {
          name: "review",
          description: "发起 Codex 原生代码审查（review/start）",
          argument_hint: "[自定义审查要求，留空则审查未提交变更]",
          kind: "command",
          source: "builtin",
        },
      ],
      models: [
        {
          id: "gpt-6.2-sol",
          display_name: "GPT-6.2-Sol",
          context_window: 272000,
          description: "Fast, go-to model for coding",
          is_default: true,
          default_reasoning_effort: "low",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max", "ultra"],
        },
        {
          id: "gpt-6.2-astra",
          display_name: "GPT-6.2-Astra",
          context_window: 272000,
          description: "Deep reasoning model",
          is_default: false,
          default_reasoning_effort: "low",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max", "ultra"],
        },
      ],
    },
    {
      id: "claude-code",
      display_name: "Claude Code CLI",
      cli_version: "2.1.336",
      binary_path:
        SAMPLE_OS === "windows"
          ? "D:\\Users\\nick\\.vscode\\extensions\\anthropic.claude-code-2.1.336-win32-x64\\resources\\native-binary\\claude.exe"
          : "/usr/local/bin/claude",
      online: true,
      authenticated: true,
      account_label: "firstParty · oauth_token",
      status_message: "在线就绪 · 已发现 2 个真实模型（预览模式）",
      capabilities: {
        transport: "native-stream",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: true,
        skill_delivery: "native-roots",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: true,
        },
      },
      slash_commands: [
        {
          name: "compact",
          description: "压缩当前 Claude Code 会话上下文，释放 Token 空间",
          argument_hint: "[可选压缩聚焦说明]",
          kind: "command",
          source: "builtin",
        },
        {
          name: "context",
          description: "查看当前会话上下文窗口占用详情",
          argument_hint: null,
          kind: "command",
          source: "builtin",
        },
        {
          name: "code-review",
          description: "对当前改动执行 Claude Code 代码评审",
          argument_hint: "[low|medium|high|xhigh|max]",
          kind: "command",
          source: "builtin",
        },
      ],
      models: [
        {
          id: "sonnet",
          display_name: "Sonnet",
          context_window: 1000000,
          description: "Custom Sonnet model",
          is_default: true,
          default_reasoning_effort: "medium",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max"],
        },
        {
          id: "opus",
          display_name: "Opus",
          context_window: 1000000,
          description: "Custom Opus model",
          is_default: false,
          default_reasoning_effort: "medium",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max"],
        },
      ],
    },
    {
      id: "opencode",
      display_name: "OpenCode CLI",
      cli_version: null,
      binary_path: null,
      online: false,
      authenticated: false,
      account_label: null,
      status_message: "未检测到 opencode CLI",
      capabilities: {
        transport: "acp",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: false,
        supports_compact: false,
        skill_delivery: "prompt-index-only",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [],
    },
    {
      id: "agy",
      display_name: "Antigravity CLI",
      cli_version: "1.6.3",
      binary_path: "/usr/local/bin/agy",
      online: true,
      authenticated: true,
      account_label: null,
      status_message: "在线就绪（ACP）· 已发现 2 个模型",
      capabilities: {
        transport: "acp",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: false,
        skill_delivery: "native-roots",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [
        {
          id: "auto/gemini-4-neon:high",
          display_name: "Gemini 4 Neon · routing group (High)",
          context_window: 1048576,
          description: null,
          is_default: true,
          default_reasoning_effort: "high",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh", "max"],
        },
      ],
    },
    {
      id: "qoder",
      display_name: "Qoder CLI",
      cli_version: null,
      binary_path: null,
      online: false,
      authenticated: false,
      account_label: null,
      status_message: "未检测到 qodercli / qoderclicn CLI",
      capabilities: {
        transport: "acp",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: false,
        supports_compact: false,
        skill_delivery: "prompt-index-only",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [],
    },
    {
      id: "codebuddy",
      display_name: "CodeBuddy CLI",
      cli_version: null,
      binary_path: null,
      online: false,
      authenticated: false,
      account_label: null,
      status_message: "未检测到 codebuddy CLI",
      capabilities: {
        transport: "native-stream",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: false,
        skill_delivery: "native-roots",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [],
    },
    {
      id: "pi",
      display_name: "Pi CLI",
      cli_version: "1.12.0",
      binary_path: "/usr/local/bin/pi",
      online: true,
      authenticated: true,
      account_label: null,
      status_message: "在线就绪（RPC）· 已发现 1 个模型",
      capabilities: {
        transport: "app-server",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: true,
        skill_delivery: "native-roots",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: true,
        },
      },
      models: [
        {
          id: "magpie/auto/gemini-4-neon",
          display_name: "Gemini 4 Neon · routing group",
          context_window: 1048576,
          description: "Provider: magpie",
          is_default: true,
          default_reasoning_effort: "high",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh"],
        },
      ],
    },
    {
      id: "grok-build",
      display_name: "Grok Build CLI",
      cli_version: "1.0.116",
      binary_path: "/usr/local/bin/grok",
      online: true,
      authenticated: true,
      account_label: null,
      status_message: "在线就绪（ACP）· 已发现 2 个模型",
      capabilities: {
        transport: "acp",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: false,
        skill_delivery: "prompt-index-only",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: true,
        },
      },
      models: [
        {
          id: "grok-4.6",
          display_name: "Grok 4.6",
          context_window: 500000,
          description: "SpaceXSI's latest frontier model",
          is_default: true,
          default_reasoning_effort: "high",
          supported_reasoning_efforts: ["low", "medium", "high", "xhigh"],
        },
      ],
    },
    {
      id: "dsh",
      display_name: "DeepSeek Harness (dsh)",
      cli_version: "0.3.0-rc.1",
      binary_path: "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh",
      online: true,
      authenticated: true,
      account_label: null,
      status_message: "在线就绪（ACP）· 已发现 1 个模型",
      capabilities: {
        transport: "acp",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: false,
        supports_compact: false,
        skill_delivery: "prompt-index-only",
        instructions_each_start: true,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [
        {
          id: '["deepseek-official","deepseek-v4-flash"]',
          display_name: "deepseek-v4-flash",
          context_window: 0,
          description: null,
          is_default: true,
          default_reasoning_effort: null,
          supported_reasoning_efforts: [],
        },
      ],
    },
  ],
  runtimeConfigs: [],
  plugins: [
    {
      name: "zf.hook.builtin",
      version: "0.1.0",
      state: "Active",
      tier: "core",
      removable: false,
      loaded: true,
      category: "hook",
      description: "核心安全拦截器：强制保护 .zeroflow 只读金库、禁用原生交互提问与交付守卫",
      interfaces: ["zeroflow.hook/interceptor@1.0.0"],
      attributes: { display_name: "安全底线 Hook" },
      loader: "native",
      trust_level: "core",
      origin: "builtin://core/zf.hook.builtin",
    },
    {
      name: "zf.vcs.git",
      version: "0.1.0",
      state: "Active",
      tier: "core",
      removable: false,
      loaded: true,
      category: "vcs",
      description: "核心版本控制：Git Worktree 隔离租约与隐藏 Checkpoint Ref 版本管理",
      interfaces: ["zeroflow.vcs/vcs@1.0.0"],
      attributes: { display_name: "Git VCS 引擎" },
      loader: "native",
      trust_level: "core",
      origin: "builtin://core/zf.vcs.git",
    },
    {
      name: "zf.checker.builtin",
      version: "0.1.0",
      state: "Active",
      tier: "core",
      removable: false,
      loaded: true,
      category: "checker",
      description: "核心合规检查器：Markdown 结构校验、秘钥脱敏扫描与 PatchSet 合规核查",
      interfaces: ["zeroflow.checker/checker@1.0.0"],
      attributes: { display_name: "内置合规检查器" },
      loader: "native",
      trust_level: "core",
      origin: "builtin://core/zf.checker.builtin",
    },
    {
      name: "zf.runtime.claude",
      version: "0.1.0",
      state: "Active",
      tier: "normal",
      removable: true,
      loaded: true,
      source_dir: "~/.zeroflow/plugins/zf.runtime.claude",
      category: "runtime_adapter",
      description: "提供 Claude Code CLI 协议适配能力（需本机安装 claude CLI）",
      interfaces: ["zeroflow.runtime/adapter@2.0.0"],
      attributes: { runtime: "claude-code", display_name: "Claude Code CLI" },
      loader: "native",
      trust_level: "verified",
      origin: "official://plugins/zf.runtime.claude@0.1.0",
    },
    {
      name: "zf.runtime.codex",
      version: "0.1.0",
      state: "Active",
      tier: "normal",
      removable: true,
      loaded: true,
      source_dir: "~/.zeroflow/plugins/zf.runtime.codex",
      category: "runtime_adapter",
      description: "提供 OpenAI Codex App-Server JSON-RPC 适配能力（需本机安装 codex CLI）",
      interfaces: ["zeroflow.runtime/adapter@2.0.0"],
      attributes: { runtime: "codex", display_name: "OpenAI Codex CLI" },
      loader: "native",
      trust_level: "verified",
      origin: "official://plugins/zf.runtime.codex@0.1.0",
    },
    {
      name: "zf.ext.pr-summary",
      version: "0.2.0",
      state: "Active",
      tier: "normal",
      removable: true,
      loaded: true,
      source_dir: "~/.zeroflow/plugins/zf.ext.pr-summary",
      category: "extension",
      description: "基于 JS 沙箱运行的社区示例扩展，用于生成结构化 PR 变更摘要",
      interfaces: ["zeroflow.extension/command@1.0.0"],
      attributes: { display_name: "PR 摘要扩展" },
      loader: "js",
      trust_level: "community",
      origin: "npm:@zeroflow-community/pr-summary@0.2.0",
      spec: "npm:@zeroflow-community/pr-summary@0.2.0",
    },
  ],
  pluginExtensions: {
    "zf.ext.pr-summary": {
      plugin_name: "zf.ext.pr-summary",
      tools: [
        {
          qualified_name: "zf_ext_pr_summary__generate_summary",
          plugin_name: "zf.ext.pr-summary",
          plugin_slug: "zf_ext_pr_summary",
          raw_name: "generate_summary",
          description: "根据工作区 Diff 与提交记录生成结构化 PR 摘要",
          input_schema_json: JSON.stringify({
            type: "object",
            properties: { base_branch: { type: "string" } },
          }),
        },
      ],
      commands: [
        {
          command: "/pr-summary",
          plugin_name: "zf.ext.pr-summary",
          description: "按指定基线分支生成结构化 PR 变更摘要",
          argument_hint: "<base-branch>",
        },
        {
          command: "/pr-stats",
          plugin_name: "zf.ext.pr-summary",
          description: "快速统计当前会话关联 PR 的变更规模与风险提示",
          argument_hint: null,
        },
      ],
      hooks: [
        {
          point: "prompt:transform",
          priority: 20,
          plugin_name: "zf.ext.pr-summary",
        },
      ],
      workflow_nodes: [
        {
          node_type: "plugin:pr-summary-gate",
          plugin_name: "zf.ext.pr-summary",
          display_name: "PR 摘要生成节点",
          description: "在交付门禁前自动汇总变更说明与风险清单",
          input_schema_json: JSON.stringify({ type: "object" }),
          output_schema_json: JSON.stringify({ type: "object" }),
        },
      ],
      ui_slots: [
        {
          plugin_name: "zf.ext.pr-summary",
          plugin_slug: "zf_ext_pr_summary",
          slot_id: "pr-overview",
          kind: "sidebar",
          layer: "declarative",
          title: "PR 洞察",
          icon: "git-pull-request",
          entry_rel_path: null,
          order: 10,
        },
        {
          plugin_name: "zf.ext.pr-summary",
          plugin_slug: "zf_ext_pr_summary",
          slot_id: "pr-status",
          kind: "statusbar-item",
          layer: "declarative",
          title: "PR 检查",
          icon: "activity",
          entry_rel_path: null,
          order: 10,
        },
        {
          plugin_name: "zf.ext.pr-summary",
          plugin_slug: "zf_ext_pr_summary",
          slot_id: "pr-drawer",
          kind: "drawer-tab",
          layer: "declarative",
          title: "PR 审查清单",
          icon: "list-checks",
          entry_rel_path: null,
          order: 20,
        },
      ],
      settings_schema_json: JSON.stringify({
        type: "object",
        required: ["default_base_branch"],
        properties: {
          default_base_branch: {
            type: "string",
            title: "默认基线分支",
            description: "生成 PR 摘要时默认对比的 Git 分支名称",
          },
          summary_style: {
            type: "string",
            title: "摘要风格",
            description: "控制输出详略程度与结构模板",
            enum: ["concise", "detailed", "release-notes"],
          },
          max_files: {
            type: "integer",
            title: "最大分析文件数",
            description: "单次摘要扫描的变更文件上限",
          },
          include_risk_checklist: {
            type: "boolean",
            title: "附带风险核对清单",
            description: "在摘要末尾追加自动化回归与回滚检查建议",
          },
          github_token: {
            type: "string",
            title: "GitHub 访问令牌",
            description: "用于拉取远端 PR 上下文（加密存放于 SecretVault）",
            "x-secret": true,
          },
        },
      }),
    },
  },
  pluginConfigs: {
    "zf.ext.pr-summary": {
      default_base_branch: "main",
      summary_style: "detailed",
      max_files: 50,
      include_risk_checklist: true,
    },
  },
  pluginSecrets: {
    "zf.ext.pr-summary": {
      github_token: "ghp_mock_encrypted_secret_token",
    },
  },
  pluginUiState: {
    "zf.ext.pr-summary": {
      syncCount: 1,
      lastSyncedAt: "刚刚",
      lastAction: "初始化检查完成",
    },
  },
  pluginBundles: [
    {
      manifest: {
        schema: 1,
        id: "fullstack-review",
        name: "全栈代码评审套件",
        version: "1.0.0",
        description: "内置 PR 摘要扩展与标准配置叠加层，支持在日常评审与极简模式间一键切换",
        author: "ZeroFlow",
        plugins: [
          {
            spec: "dir:./plugins/zf.ext.pr-summary",
            name: "zf.ext.pr-summary",
            enabled: true,
            config_overlay: {
              default_base_branch: "main",
              summary_style: "detailed",
              max_files: 50,
            },
          },
        ],
        asset_packages: [
          {
            id: "zeroflow-official-core",
            version: "1.0.0",
            enabled: true,
          },
        ],
        profiles: {
          "lightweight": {
            description: "轻量模式：临时卸载 PR 摘要扩展释放资源",
            enable_plugins: [],
            disable_plugins: ["zf.ext.pr-summary"],
            config_overrides: {},
          },
          "strict-review": {
            description: "严格评审：开启详细风险核对并扫描更多变更文件",
            enable_plugins: ["zf.ext.pr-summary"],
            disable_plugins: [],
            config_overrides: {
              "zf.ext.pr-summary": {
                summary_style: "detailed",
                max_files: 120,
                include_risk_checklist: true,
              },
            },
          },
        },
      },
      active_profile: null,
      updated_at: "2026-12-31T08:00:00Z",
    },
  ],
  agents: [
    {
      id: "orchestrator",
      name: "ZeroFlow 通用编排 Agent",
      description: "ZeroFlow Core 内置唯一通用编排 Agent（支持顶层与子工作流作用域编排）",
      role_kind: "orchestrator",
      source: "builtin",
      runtime_id: null,
      model_id: null,
      reasoning_effort: null,
      skills: ["zf-core", "zf-orchestrator"],
      mcps: ["zeroflow-ui"],
      hooks: [
        {
          id: "zf-hook-pre-tool",
          kind: "builtin",
          event: "PreToolUse",
          matcher: "*",
          command: "zf hook pre-tool",
          enabled: true,
        },
        {
          id: "zf-hook-session-start",
          kind: "builtin",
          event: "SessionStart",
          matcher: "startup|resume|compact",
          command: "zf hook session-start",
          enabled: true,
        },
      ],
      cli_tools: ["zf"],
      tools_policy: {
        allow_shell: true,
        allow_file_write: true,
        worktree_isolation: null,
        disallowed_tools: [],
      },
      env: {},
      system_prompt: "你是 ZeroFlow Core 内置编排 Agent，严格按 zf-orchestrator 规范监督派发与验收。",
      created_at: "2026-12-05T00:00:00Z",
      updated_at: "2026-12-05T00:00:00Z",
    },
    {
      id: "worker",
      name: "ZeroFlow 通用执行 Agent",
      description: "ZeroFlow Core 内置通用任务执行 Agent，遵循 zf-core 协议交付",
      role_kind: "executor",
      source: "builtin",
      runtime_id: null,
      model_id: null,
      reasoning_effort: null,
      skills: ["zf-core"],
      mcps: ["zeroflow-ui"],
      hooks: [
        {
          id: "zf-hook-pre-tool",
          kind: "builtin",
          event: "PreToolUse",
          matcher: "*",
          command: "zf hook pre-tool",
          enabled: true,
        },
      ],
      cli_tools: ["zf"],
      tools_policy: {
        allow_shell: true,
        allow_file_write: true,
        worktree_isolation: "isolated",
        disallowed_tools: [],
      },
      env: {},
      system_prompt: "你是 ZeroFlow Core 内置通用执行 Agent。",
      created_at: "2026-12-05T00:00:00Z",
      updated_at: "2026-12-05T00:00:00Z",
    },
  ],
  sharedSkills: [
    {
      id: "zf-core",
      name: "ZeroFlow Core 核心执行协议",
      description: "Use on every ZeroFlow agent session to enforce context lookup, artifact registration, human approval escalation, and node reporting",
      source: "builtin",
      source_path: null,
      content_md: "# ZeroFlow Core\nUse `zf context`, `zf artifact register`, `zf_ask`, `zf_review_request`, `zf node finish`.",
      tags: ["builtin", "core"],
      enabled: true,
      created_at: "2026-12-05T00:00:00Z",
      updated_at: "2026-12-05T00:00:00Z",
    },
    {
      id: "zf-orchestrator",
      name: "ZeroFlow 编排监督协议",
      description: "Use on every ZeroFlow orchestrator session to manage DAG dispatch, exit_status gating, deliverable verification, and scope boundaries",
      source: "builtin",
      source_path: null,
      content_md: "# ZeroFlow Orchestrator\nUse `zf flow status`, `zf dispatch run`, `zf node accept`, `zf flow archive`.",
      tags: ["builtin", "core"],
      enabled: true,
      created_at: "2026-12-05T00:00:00Z",
      updated_at: "2026-12-05T00:00:00Z",
    },
    {
      id: "code-review-checklist",
      name: "代码审查清单",
      description: "通用代码审查与变更边界核查清单，覆盖接口契约、并发安全、错误处理与测试充分性",
      source: "custom",
      source_path: null,
      content_md: "# 代码审查清单\n\n- 核对变更范围与接口契约一致性\n- 核查边界条件、错误处理与资源释放\n- 验证单测与回归测试覆盖充分",
      tags: ["custom", "review"],
      enabled: true,
      created_at: "2026-12-10T00:00:00Z",
      updated_at: "2026-12-10T00:00:00Z",
    },
    {
      id: "release-verification",
      name: "发布前验证协议",
      description: "发布前构建、类型检查、集成测试与回滚预案核验流程",
      source: "custom",
      source_path: null,
      content_md: "# 发布前验证协议\n\n- 完成全量编译、类型检查与自动化测试\n- 校验版本号、变更说明与回滚步骤",
      tags: ["custom", "qa"],
      enabled: true,
      created_at: "2026-12-10T00:00:00Z",
      updated_at: "2026-12-10T00:00:00Z",
    },
  ],
  sharedMcps: [
    {
      id: "zeroflow-ui",
      name: "ZeroFlow UI MCP",
      description: "ZeroFlow 极简 UI 交互 MCP（仅 zf_ask / zf_review_request / zf_permission_request；编排与交付走 zf CLI）",
      transport: "stdio",
      command: "zf",
      args: ["ui-mcp"],
      url: null,
      headers: {},
      env: {},
      source: "builtin",
      enabled: true,
      tags: ["builtin", "ui"],
      created_at: "2026-12-05T00:00:00Z",
      updated_at: "2026-12-05T00:00:00Z",
    },
    {
      id: "docs-search",
      name: "技术文档检索 MCP",
      description: "通过本地 stdio 进程检索项目技术规格、API 文档与架构决策记录",
      transport: "stdio",
      command: "npx",
      args: ["-y", "@example/docs-search-mcp"],
      url: null,
      headers: {},
      env: {},
      source: "custom",
      enabled: true,
      tags: ["custom", "docs"],
      created_at: "2026-12-10T00:00:00Z",
      updated_at: "2026-12-10T00:00:00Z",
    },
    {
      id: "issue-tracker",
      name: "缺陷与需求追踪 MCP",
      description: "通过 HTTP 接口查询需求单、缺陷状态与关联提交记录",
      transport: "http",
      command: null,
      args: [],
      url: "http://127.0.0.1:8787/mcp",
      headers: {},
      env: {},
      source: "custom",
      enabled: true,
      tags: ["custom", "tracker"],
      created_at: "2026-12-10T00:00:00Z",
      updated_at: "2026-12-10T00:00:00Z",
    },
  ],
};

/** 基于市场元数据与命名空间判断工作流是否为只读内置/官方/插件工作流。 */
function isMockReadonlyWorkflow(id: string): boolean {
  const clean = id.trim();
  if (!clean) return false;
  if (clean.includes(":")) return true;
  if (
    state.market.some(
      (m) =>
        m.id === clean &&
        (m.tags.includes("builtin") ||
          m.tags.includes("official") ||
          m.archive_rel_path.startsWith("builtins/") ||
          m.source_kind === "official" ||
          m.source_kind === "official_plugin" ||
          m.source_kind === "imported_plugin")
    )
  ) {
    return true;
  }
  return false;
}

function ensureNodesForFlow(flowId: string): NodeRecord[] {
  if (state.nodesByFlow[flowId]) return state.nodesByFlow[flowId];
  const flow = state.flows.find((f) => f.flow_id === flowId);
  return [
    {
      flow_id: flowId,
      node_key: "start",
      parent_node_key: null,
      node_id: "start",
      title: "开始",
      dir_rel_path: "00-start",
      kind: "start",
      is_dynamic: false,
      mode: "control",
      status: "completed",
      depends_on: [],
      outputs: [{ id: "next", kind: "next", label: "下一步" }],
      active_output: "next",
      agent_id: null,
      runtime_id: null,
      model_id: null,
      resume_session_id: null,
      last_summary: null,
      attempts: 1,
      rework_count: 0,
      human_turns: 0,
      started_at: flow?.created_at ?? new Date().toISOString(),
      finished_at: flow?.created_at ?? new Date().toISOString(),
    },
    {
      flow_id: flowId,
      node_key: "stage-1",
      parent_node_key: null,
      node_id: "stage-1",
      title: `01 · ${flow?.workflow_name ?? "初始化执行"}`,
      dir_rel_path: "01-stage-1",
      kind: "task",
      is_dynamic: false,
      mode: "standard",
      status: flow?.status === "completed" ? "completed" : "ready",
      depends_on: ["start"],
      outputs: [{ id: "next", kind: "next", label: "下一步" }],
      active_output: null,
      agent_id: "builtins/agents/developer.md",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      resume_session_id: null,
      last_summary: null,
      attempts: 1,
      rework_count: 0,
      human_turns: 0,
      started_at: flow?.created_at ?? new Date().toISOString(),
      finished_at: null,
    },
    {
      flow_id: flowId,
      node_key: "end",
      parent_node_key: null,
      node_id: "end",
      title: "结束",
      dir_rel_path: "99-end",
      kind: "end",
      is_dynamic: false,
      mode: "control",
      status: flow?.status === "completed" ? "completed" : "pending",
      depends_on: ["stage-1"],
      outputs: [],
      active_output: null,
      agent_id: null,
      runtime_id: null,
      model_id: null,
      resume_session_id: null,
      last_summary: null,
      attempts: 0,
      rework_count: 0,
      human_turns: 0,
      started_at: null,
      finished_at: null,
    },
  ];
}

function ensureEdgesForFlow(flowId: string): EdgeRecord[] {
  if (state.edgesByFlow[flowId]) return state.edgesByFlow[flowId];
  return [
    {
      flow_id: flowId,
      edge_id: "e-start",
      scope_node_key: null,
      source_key: "start",
      source_output: "next",
      target_key: "stage-1",
      label: null,
      active: true,
    },
    {
      flow_id: flowId,
      edge_id: "e-end",
      scope_node_key: null,
      source_key: "stage-1",
      source_output: "next",
      target_key: "end",
      label: null,
      active: false,
    },
  ];
}

const mockChatAttachmentStore = new Map<string, ChatAttachmentPreview>();
// 模拟编排助手历史记录与元数据，支持预览模式下验证多会话切换、重命名、删除与刷新恢复
const mockStudioCopilotHistory = new Map<string, StudioCopilotHistoryRecord[]>();
const mockStudioCopilotMeta = new Map<string, StudioCopilotSessionSummary>();

function mockDeriveSessionTitle(raw: string): string {
  const firstLine = raw.split(/\r?\n/).map((s) => s.trim()).find(Boolean) ?? "";
  if (!firstLine) return "新对话";
  return firstLine.length <= 36 ? firstLine : `${firstLine.slice(0, 36)}…`;
}

function decodeMockBase64Utf8(b64: string): string | null {
  try {
    const clean = b64.includes(";base64,") ? b64.slice(b64.indexOf(";base64,") + 8) : b64;
    const bin = atob(clean);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) {
      bytes[i] = bin.charCodeAt(i);
    }
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}

function storeMockChatAttachments(flowId: string, uploaded: ChatAttachmentUpload[]) {
  return uploaded.map((att, idx) => {
    const isImage = att.mime.startsWith("image/");
    const safeName = (att.name || (isImage ? `image-${idx + 1}.png` : `file-${idx + 1}.bin`))
      .replace(/[\\/:*?"<>|]/g, "_");
    const relativePath = `attachments/mock-${Date.now()}-${idx}_${safeName}`;
    const rawB64 = att.data_base64.includes(";base64,")
      ? att.data_base64.slice(att.data_base64.indexOf(";base64,") + 8)
      : att.data_base64;
    const decodedText = !isImage ? decodeMockBase64Utf8(rawB64) : null;
    const encoding: ChatAttachmentPreview["encoding"] = isImage
      ? "base64"
      : decodedText !== null
      ? "utf8"
      : "unsupported";
    mockChatAttachmentStore.set(`${flowId}:${relativePath}`, {
      name: att.name,
      relative_path: relativePath,
      mime: att.mime || "application/octet-stream",
      size_bytes: att.size,
      encoding,
      content: isImage ? rawB64 : decodedText ?? "",
      truncated: false,
    });
    return {
      id: att.id || `att-${Date.now()}-${idx}`,
      name: att.name,
      size: att.size,
      mime: att.mime || "application/octet-stream",
      kind: isImage ? ("image" as const) : decodedText !== null ? ("text" as const) : ("file" as const),
      relative_path: relativePath,
      width: att.width,
      height: att.height,
      thumbnail_data_url: isImage ? att.thumbnail_data_url : undefined,
    };
  });
}

const mockCustomTemplates: AssetTemplate[] = [
  {
    id: "prd",
    local_id: "prd",
    name: "产品需求规格说明书 (PRD)",
    description: "标准特性研发的需求背景、用户场景与验收标准模板",
    category: "planning",
    rel_path: "templates/prd.md",
    source_kind: "custom",
    plugin_id: null,
    plugin_name: null,
    namespace: null,
    readonly: false,
    content_md: `---
title: 产品需求规格说明书 (PRD)
description: 标准特性研发的需求背景、用户场景与验收标准模板
zf_template:
  required_frontmatter: [title, status]
  required_sections:
    - "## 1. 背景与目标"
    - "## 2. 验收标准"
---

# 产品需求规格说明书

## 1. 背景与目标

## 2. 验收标准
- [ ] 核心主路径通过端到端验收
`,
    required_frontmatter: ["title", "status"],
    required_sections: ["## 1. 背景与目标", "## 2. 验收标准"],
    source_path: "~/.zeroflow/templates/prd.md",
    updated_at: new Date().toISOString(),
  },
];

const MOCK_PLUGIN_TEMPLATES: AssetTemplate[] = [
  {
    id: "superpowers:design-spec",
    local_id: "design-spec",
    name: "设计规格说明书",
    description: "背景意图、非目标、方案对比、架构设计与 WHEN/THEN 场景",
    category: "design",
    rel_path: "templates/design-spec.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 设计规格说明书
status: draft
---
# 设计规格说明书

## 1. 背景意图与目标（Why & Goals）

## 2. 非目标与反目标（Non-Goals & Anti-Goals）

## 3. 约束与现状勘查

## 4. 方案对比与推荐决策（Approaches）
| 方案 | 做法摘要 | 优势 | 代价/风险 | 结论 |
| --- | --- | --- | --- | --- |

## 5. 架构与接口设计

## 6. 关键行为场景（WHEN / THEN）
- **WHEN** ... **THEN** ...
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/design-spec.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:impl-plan",
    local_id: "impl-plan",
    name: "实施计划书",
    description: "拆解原子任务、依赖关系、验证命令与回滚策略",
    category: "planning",
    rel_path: "templates/impl-plan.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 实施计划书
status: draft
---
# 实施计划书

## 1. 任务清单与执行顺序

## 2. 关键文件改动范围

## 3. 自动化测试与验证命令
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/impl-plan.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:review-report",
    local_id: "review-report",
    name: "代码审查报告",
    description: "按阻塞/建议/提示分级的结构化代码审查结论",
    category: "verification",
    rel_path: "templates/review-report.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 代码审查报告
status: draft
---
# 代码审查报告

## 1. 总体结论

## 2. 阻塞项（Blocker）

## 3. 优化建议
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/review-report.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:root-cause",
    local_id: "root-cause",
    name: "根因分析报告",
    description: "故障现象、复现路径、根因证据链与最小修复方案",
    category: "retrospect",
    rel_path: "templates/root-cause.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 根因分析报告
status: draft
---
# 根因分析报告

## 1. 问题现象与复现条件

## 2. 根因定位证据链

## 3. 修复方案与防回归措施
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/root-cause.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:verify-finish",
    local_id: "verify-finish",
    name: "交付验收报告",
    description: "最终验证命令输出、回归检查清单与交付结论",
    category: "verification",
    rel_path: "templates/verify-finish.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 交付验收报告
status: draft
---
# 交付验收报告

## 1. 验收命令与执行结果

## 2. 已知限制与后续建议
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/verify-finish.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:triage",
    local_id: "triage",
    name: "需求与问题分诊单",
    description: "任务类型判定、复杂度评估与推荐执行路径",
    category: "planning",
    rel_path: "templates/triage.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: 需求与问题分诊单
status: draft
---
# 需求与问题分诊单

## 1. 任务分类与优先级

## 2. 影响面与推荐路由
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/triage.md",
    updated_at: new Date().toISOString(),
  },
  {
    id: "superpowers:rsi-retrospect",
    local_id: "rsi-retrospect",
    name: "RSI 复盘进化单",
    description: "提炼本次交付中的失败模式、可沉淀规则与流程改进点",
    category: "retrospect",
    rel_path: "templates/rsi-retrospect.md",
    source_kind: "official_plugin",
    plugin_id: "superpowers",
    plugin_name: "Superpowers 工程研发交付流",
    namespace: "superpowers",
    readonly: true,
    content_md: `---
title: RSI 复盘进化单
status: draft
---
# RSI 复盘进化单

## 1. 执行摩擦与瓶颈

## 2. 可沉淀的规则 / 技能 / 模板建议
`,
    required_frontmatter: [],
    required_sections: [],
    source_path: "~/.zeroflow/workflows/superpowers/6.0.0/templates/rsi-retrospect.md",
    updated_at: new Date().toISOString(),
  },
];

function getMockAssetTemplates(): AssetTemplate[] {
  return [...mockCustomTemplates, ...MOCK_PLUGIN_TEMPLATES];
}

const mockProjectHarnessChecks: Record<string, Record<string, string>> = {
  "ws-zeroflow": {
    test: "cargo test --offline",
    lint: "cargo clippy --workspace --all-targets",
  },
};

const mockNotificationChannels: NotificationChannel[] = [
  {
    id: "ch-im-ops-demo",
    name: "研发值守飞书告警群",
    kind: "im_channel",
    channel_account_id: "feishu-ops-app",
    target_id: "oc_demo_ops_alert",
    target_label: "研发值守飞书群",
    webhook_url: "",
    secret: null,
    enabled: true,
    events: ["failed", "conflict", "watchdog"],
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
  },
];

// ============================================================================
// 高仿真 Worktree 生命周期模拟引擎（支持多项目、分支切换、体检、安全删除与异步 Setup）
// ============================================================================

const MOCK_DEFAULT_WT_ROOT = `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow${SAMPLE_SEP}worktrees`;

function emitMockBackendEvent(event: string, payload: unknown): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent("zf:mock-event", { detail: { event, payload } }));
}

function defaultWorkspaceWorktreeConfig(): WorkspaceWorktreeConfig {
  return {
    default_base_branch: "main",
    branch_template: "zf/{slug}",
    shared_directories: [],
    copy_paths: [],
    setup_command: null,
    setup_timeout_secs: 300,
  };
}

function slugifyMockSegment(raw: string, fallback = "task"): string {
  const ascii = raw
    .toLowerCase()
    .replace(/[^a-z0-9/_-]+/g, "-")
    .replace(/\/+/g, "/")
    .replace(/-+/g, "-")
    .replace(/^[-/]+|[-/]+$/g, "");
  return ascii || fallback;
}

function mockShortOid(): string {
  return Math.random().toString(16).slice(2, 10).padEnd(8, "0");
}

function renderMockBranchTemplate(template: string, hintText?: string | null): string {
  const cleanTemplate = (template || "zf/{slug}").trim() || "zf/{slug}";
  const rawHint = (hintText || "").trim();
  const slug = slugifyMockSegment(rawHint, `task-${Date.now().toString(36).slice(-4)}`);
  return cleanTemplate
    .replace(/\{slug\}/g, slug.replace(/\//g, "-").slice(0, 36))
    .replace(/\{type\}/g, rawHint.toLowerCase().includes("fix") ? "fix" : "feat")
    .replace(/\{issue\}/g, "0101");
}

interface MockWorktreeEntry {
  workspace_id: string;
  path: string;
  branch: string;
  base_branch: string;
  head_oid: string;
  exists: boolean;
  is_main: boolean;
  is_zeroflow: boolean;
  flow_id: string | null;
  task_key: string | null;
  dirty_files_count: number;
  dirty_preview: string[];
  ahead_commits: number;
  unpushed_commits: number;
  merged_into_base: boolean;
  has_conflict: boolean;
  open_terminals_count: number;
  setup_state: WorktreeState | null;
}

let mockWorktreeGlobalSettings: WorktreeGlobalSettings = {
  root_dir: null,
  effective_root_dir: MOCK_DEFAULT_WT_ROOT,
  show_external_worktrees: true,
};

const mockBranchesByWorkspace: Record<
  string,
  {
    is_git_repo: boolean;
    current_branch: string | null;
    default_base: string;
    local: Array<{ name: string; oid: string }>;
    remote: Array<{ name: string; oid: string }>;
  }
> = {
  "ws-zeroflow": {
    is_git_repo: true,
    current_branch: "main",
    default_base: "main",
    local: [
      { name: "main", oid: "9f8e7d6c" },
      { name: "develop", oid: "8c7b6a5d" },
      { name: "release/v2.4", oid: "51a4e90c" },
      { name: "zf/refactor-theme-ui", oid: "4b21a9e3" },
      { name: "zf/fix-win-pipe-timeout", oid: "7c40d21f" },
      { name: "zf/delta-coalescer-120hz", oid: "3a91c08b" },
      { name: "perf/sqlite-wal-bench", oid: "e61b5a02" },
    ],
    remote: [
      { name: "origin/main", oid: "9f8e7d6c" },
      { name: "origin/develop", oid: "8c7b6a5d" },
      { name: "origin/release/v2.4", oid: "51a4e90c" },
    ],
  },
  "ws-zpf": {
    is_git_repo: true,
    current_branch: "main",
    default_base: "main",
    local: [
      { name: "main", oid: "2d4f8a10" },
      { name: "feat/host-bridge", oid: "6b910e4a" },
      { name: "zf/feat/wasm-abi-v2", oid: "88f12c9a" },
    ],
    remote: [
      { name: "origin/main", oid: "2d4f8a10" },
      { name: "origin/feat/host-bridge", oid: "6b910e4a" },
    ],
  },
};

let mockWorktreeEntries: MockWorktreeEntry[] = [
  {
    workspace_id: "ws-zeroflow",
    path: `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroFlow`,
    branch: "main",
    base_branch: "main",
    head_oid: "9f8e7d6c",
    exists: true,
    is_main: true,
    is_zeroflow: false,
    flow_id: null,
    task_key: null,
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 0,
    unpushed_commits: 0,
    merged_into_base: true,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zeroflow",
    path: `${MOCK_DEFAULT_WT_ROOT}${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}refactor-theme-ui`,
    branch: "zf/refactor-theme-ui",
    base_branch: "main",
    head_oid: "4b21a9e3",
    exists: true,
    is_main: false,
    is_zeroflow: true,
    flow_id: "20261205-001",
    task_key: "dev-tasks/auth-token",
    dirty_files_count: 3,
    dirty_preview: [
      " M apps/desktop/src/styles/tokens.css",
      " M apps/desktop/src/components/ui/Card.tsx",
      "?? apps/desktop/src/components/worktree/RemoveWorktreeDialog.tsx",
    ],
    ahead_commits: 4,
    unpushed_commits: 2,
    merged_into_base: false,
    has_conflict: false,
    open_terminals_count: 1,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zeroflow",
    path: `${MOCK_DEFAULT_WT_ROOT}${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}fix-win-pipe-timeout`,
    branch: "zf/fix-win-pipe-timeout",
    base_branch: "main",
    head_oid: "7c40d21f",
    exists: true,
    is_main: false,
    is_zeroflow: true,
    flow_id: "20261205-002",
    task_key: "patch",
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 1,
    unpushed_commits: 1,
    merged_into_base: false,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zeroflow",
    path: `${MOCK_DEFAULT_WT_ROOT}${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}delta-coalescer-120hz`,
    branch: "zf/delta-coalescer-120hz",
    base_branch: "main",
    head_oid: "3a91c08b",
    exists: true,
    is_main: false,
    is_zeroflow: true,
    flow_id: "20261203-012",
    task_key: null,
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 0,
    unpushed_commits: 0,
    merged_into_base: true,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zeroflow",
    path: `${MOCK_DEFAULT_WT_ROOT}${SAMPLE_SEP}zeroflow-core${SAMPLE_SEP}gerrit-split-diff`,
    branch: "zf/gerrit-split-diff",
    base_branch: "main",
    head_oid: "c05e12aa",
    exists: false,
    is_main: false,
    is_zeroflow: true,
    flow_id: "20261204-008",
    task_key: "dev-tasks",
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 2,
    unpushed_commits: 2,
    merged_into_base: false,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "missing",
  },
  {
    workspace_id: "ws-zeroflow",
    path: `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroFlow-bench`,
    branch: "perf/sqlite-wal-bench",
    base_branch: "main",
    head_oid: "e61b5a02",
    exists: true,
    is_main: false,
    is_zeroflow: false,
    flow_id: null,
    task_key: null,
    dirty_files_count: 1,
    dirty_preview: [" M crates/zf-store/benches/wal.rs"],
    ahead_commits: 2,
    unpushed_commits: 2,
    merged_into_base: false,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zpf",
    path: `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroPluginFW`,
    branch: "main",
    base_branch: "main",
    head_oid: "2d4f8a10",
    exists: true,
    is_main: true,
    is_zeroflow: false,
    flow_id: null,
    task_key: null,
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 0,
    unpushed_commits: 0,
    merged_into_base: true,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
  {
    workspace_id: "ws-zpf",
    path: `${MOCK_DEFAULT_WT_ROOT}${SAMPLE_SEP}zeropluginfw${SAMPLE_SEP}feat-wasm-abi-v2`,
    branch: "zf/feat/wasm-abi-v2",
    base_branch: "main",
    head_oid: "88f12c9a",
    exists: true,
    is_main: false,
    is_zeroflow: true,
    flow_id: null,
    task_key: null,
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 0,
    unpushed_commits: 0,
    merged_into_base: true,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: "ready",
  },
];

const mockSetupStates = new Map<string, WorktreeSetupState>();

function ensureMockBranchRepo(workspaceId: string) {
  let repo = mockBranchesByWorkspace[workspaceId];
  if (!repo) {
    repo = {
      is_git_repo: true,
      current_branch: "main",
      default_base: "main",
      local: [{ name: "main", oid: mockShortOid() }],
      remote: [{ name: "origin/main", oid: mockShortOid() }],
    };
    mockBranchesByWorkspace[workspaceId] = repo;
  }
  return repo;
}

function getBoundSessionsForPath(worktreePath: string): WorktreeBoundSession[] {
  return state.flows
    .filter((f) => f.worktree_path === worktreePath && f.worktree_state !== "removed")
    .map((f) => ({
      flow_id: f.flow_id,
      workspace_id: f.workspace_id,
      title: f.session_title?.trim() || f.workflow_name || f.flow_id,
      status: f.status,
      is_running: ["running", "reworking", "waiting_approval", "waiting_for_approval"].includes(
        f.status
      ),
      is_plain_chat: isPlainChatFlow(f),
    }));
}

function toWorktreeInfo(entry: MockWorktreeEntry): WorktreeInfo {
  const ws = state.workspaces.find((w) => w.id === entry.workspace_id);
  const bound = getBoundSessionsForPath(entry.path);
  return {
    workspace_id: entry.workspace_id,
    workspace_name: ws?.name ?? entry.workspace_id,
    path: entry.path,
    branch: entry.branch,
    base_branch: entry.base_branch,
    head_oid: entry.head_oid,
    is_main: entry.is_main,
    is_zeroflow: entry.is_zeroflow,
    flow_id: bound[0]?.flow_id ?? entry.flow_id,
    task_key: entry.task_key,
    dirty_files_count: entry.dirty_files_count,
    dirty_preview: [...entry.dirty_preview],
    ahead_commits: entry.ahead_commits,
    unpushed_commits: entry.unpushed_commits,
    merged_into_base: entry.merged_into_base,
    has_conflict: entry.has_conflict,
    bound_sessions: bound,
    setup_state: entry.setup_state,
  };
}

function runMockWorktreeSetupAsync(
  workspaceId: string,
  worktreePath: string,
  command: string,
  shouldFail = false
): WorktreeSetupState {
  const startedAt = Date.now();
  const initial: WorktreeSetupState = {
    worktree_path: worktreePath,
    state: "preparing",
    command,
    log_tail: `$ ${command}\n[zeroflow] 正在初始化工作树依赖环境...\n`,
    error: null,
    started_at_ms: startedAt,
    finished_at_ms: null,
  };
  mockSetupStates.set(worktreePath, initial);

  const entry = mockWorktreeEntries.find((e) => e.path === worktreePath);
  if (entry) entry.setup_state = "preparing";
  for (const f of state.flows) {
    if (f.worktree_path === worktreePath) {
      f.worktree_state = "preparing";
      f.updated_at = new Date().toISOString();
    }
  }
  emitMockBackendEvent("zeroflow://worktree-setup-updated", { ...initial });

  if (typeof window !== "undefined") {
    window.setTimeout(() => {
      const cur = mockSetupStates.get(worktreePath);
      if (!cur || cur.started_at_ms !== startedAt) return;
      const mid: WorktreeSetupState = {
        ...cur,
        log_tail: `${cur.log_tail}[zeroflow] 已复用共享目录并校验本地配置...\n`,
      };
      mockSetupStates.set(worktreePath, mid);
      emitMockBackendEvent("zeroflow://worktree-setup-updated", { ...mid });
    }, 550);

    window.setTimeout(() => {
      const cur = mockSetupStates.get(worktreePath);
      if (!cur || cur.started_at_ms !== startedAt) return;
      const nextState: WorktreeState = shouldFail ? "setup_failed" : "ready";
      const finished: WorktreeSetupState = shouldFail
        ? {
            ...cur,
            state: "setup_failed",
            log_tail: `${cur.log_tail}ERR! 初始化命令退出码 1（预览模式模拟失败，可点击重试恢复）\n`,
            error: "初始化脚本退出码 1",
            finished_at_ms: Date.now(),
          }
        : {
            ...cur,
            state: "ready",
            log_tail: `${cur.log_tail}[zeroflow] Setup 执行完成，工作树已就绪。\n`,
            error: null,
            finished_at_ms: Date.now(),
          };
      mockSetupStates.set(worktreePath, finished);
      const targetEntry = mockWorktreeEntries.find((e) => e.path === worktreePath);
      if (targetEntry) targetEntry.setup_state = nextState;
      for (const f of state.flows) {
        if (f.worktree_path === worktreePath) {
          f.worktree_state = nextState;
          f.updated_at = new Date().toISOString();
        }
      }
      emitMockBackendEvent("zeroflow://worktree-setup-updated", { ...finished });
      emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
      emitMockBackendEvent("zeroflow://flow-updated", { workspace_id: workspaceId });
    }, 1250);
  }

  return { ...initial };
}

function createMockWorktreeSync(
  workspaceId: string,
  spec: WorktreeCreateSpec
): WorktreeCreateResult {
  const ws = state.workspaces.find((w) => w.id === workspaceId);
  const cfg = ws?.worktree_config ?? defaultWorkspaceWorktreeConfig();
  const repo = ensureMockBranchRepo(workspaceId);
  const baseRef = (spec.base_ref || cfg.default_base_branch || repo.default_base || "main").trim();

  // 生成不与现有本地分支碰撞的分支名
  const candidateBase = spec.branch_name?.trim()
    ? spec.branch_name.trim()
    : renderMockBranchTemplate(cfg.branch_template, spec.hint_text);
  let branchName = candidateBase;
  let suffix = 2;
  const existingBranches = new Set([
    ...repo.local.map((b) => b.name),
    ...mockWorktreeEntries.filter((e) => e.workspace_id === workspaceId).map((e) => e.branch),
  ]);
  while (existingBranches.has(branchName)) {
    branchName = `${candidateBase}-${suffix++}`;
  }

  const wsSlug = slugifyMockSegment(ws?.name ?? workspaceId, "project");
  const dirSlug = slugifyMockSegment(branchName.replace(/^zf\//, ""), "wt").replace(/\//g, "-");
  const rootBase = mockWorktreeGlobalSettings.effective_root_dir || MOCK_DEFAULT_WT_ROOT;
  const wtPath = `${rootBase}${SAMPLE_SEP}${wsSlug}${SAMPLE_SEP}${dirSlug}`;
  const oid = mockShortOid();

  repo.local.push({ name: branchName, oid });

  const willRunSetup = Boolean(spec.run_setup !== false && cfg.setup_command?.trim());
  const entry: MockWorktreeEntry = {
    workspace_id: workspaceId,
    path: wtPath,
    branch: branchName,
    base_branch: baseRef.replace(/^origin\//, ""),
    head_oid: oid,
    exists: true,
    is_main: false,
    is_zeroflow: true,
    flow_id: null,
    task_key: null,
    dirty_files_count: 0,
    dirty_preview: [],
    ahead_commits: 0,
    unpushed_commits: 0,
    merged_into_base: true,
    has_conflict: false,
    open_terminals_count: 0,
    setup_state: willRunSetup ? "preparing" : "ready",
  };
  mockWorktreeEntries = [entry, ...mockWorktreeEntries];

  if (willRunSetup && cfg.setup_command) {
    runMockWorktreeSetupAsync(
      workspaceId,
      wtPath,
      cfg.setup_command,
      branchName.includes("fail-setup")
    );
  }

  emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
  return {
    worktree: toWorktreeInfo(entry),
    copied_files: cfg.copy_paths.length > 0 ? [...cfg.copy_paths] : [".env.local"],
    shared_dirs: [...cfg.shared_directories],
    warnings: [],
    setup_started: willRunSetup,
  };
}

function removeMockWorktreeSync(
  workspaceId: string,
  worktreePath: string,
  branchAction: WorktreeBranchAction,
  forceRemoveDir: boolean
): WorktreeRemoveResult {
  const idx = mockWorktreeEntries.findIndex(
    (e) => e.workspace_id === workspaceId && e.path === worktreePath
  );
  const entry = idx >= 0 ? mockWorktreeEntries[idx] : null;
  if (entry?.is_main) {
    throw new Error("主工作区不可移除");
  }
  if (entry && entry.exists && (entry.dirty_files_count > 0 || entry.has_conflict) && !forceRemoveDir) {
    throw new Error("该工作树存在未提交改动或冲突，请勾选强制移除或先处理本地改动");
  }

  const branch = entry?.branch ?? "";
  const headOid = entry?.head_oid ?? "00000000";
  const merged = entry ? entry.merged_into_base && entry.ahead_commits === 0 : true;
  const closedTerminals = entry?.open_terminals_count ?? 0;
  const ws = state.workspaces.find((w) => w.id === workspaceId);
  const repo = ensureMockBranchRepo(workspaceId);

  let deletedBranch = false;
  let branchPreserved = false;
  let savedRef: string | null = null;
  let recoverCommand: string | null = null;

  if (branchAction === "keep") {
    deletedBranch = false;
    branchPreserved = Boolean(branch);
  } else if (branchAction === "delete_if_merged") {
    if (merged && branch) {
      deletedBranch = true;
      branchPreserved = false;
      repo.local = repo.local.filter((b) => b.name !== branch);
    } else {
      deletedBranch = false;
      branchPreserved = Boolean(branch);
    }
  } else if (branchAction === "force_delete") {
    if (branch) {
      deletedBranch = true;
      branchPreserved = false;
      repo.local = repo.local.filter((b) => b.name !== branch);
      if (!merged) {
        const safeSlug = slugifyMockSegment(branch, "branch").replace(/\//g, "-");
        const ts = Math.floor(Date.now() / 1000);
        savedRef = `refs/zeroflow/saved/${ts}-${safeSlug}`;
        const repoPath = ws?.root_path ?? ".";
        recoverCommand = `git -C "${repoPath}" branch recovered-${safeSlug} ${headOid}`;
      }
    }
  }

  if (idx >= 0) {
    mockWorktreeEntries.splice(idx, 1);
  }
  mockSetupStates.delete(worktreePath);

  for (const f of state.flows) {
    if (f.worktree_path === worktreePath) {
      f.worktree_state = "removed";
      f.updated_at = new Date().toISOString();
    }
  }

  emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
  emitMockBackendEvent("zeroflow://flow-updated", { workspace_id: workspaceId });

  const branchNote = deletedBranch
    ? savedRef
      ? `已删除未合并分支 ${branch}（已保存恢复快照）`
      : `已删除分支 ${branch}`
    : branchPreserved
    ? `已保留分支 ${branch}`
    : "";
  const termNote = closedTerminals > 0 ? `，已关闭 ${closedTerminals} 个占用终端` : "";

  return {
    removed_dir: true,
    deleted_branch: deletedBranch,
    branch_preserved: branchPreserved,
    closed_terminals: closedTerminals,
    saved_ref: savedRef,
    recover_command: recoverCommand,
    message: `已移除 Worktree${branchNote ? `，${branchNote}` : ""}${termNote}`,
  };
}

export const mockBackend = {
  listWorkspaces: async (): Promise<WorkspaceRecord[]> => [...state.workspaces],

  registerWorkspace: async (name: string, rootPath: string): Promise<WorkspaceRecord> => {
    const ws: WorkspaceRecord = {
      id: `ws-${Date.now()}`,
      name,
      root_path: rootPath,
      default_runtime: "codex",
      default_model: null,
      default_reasoning_effort: null,
      max_concurrency: 3,
      skills: [],
      mcps: ["zeroflow-ui"],
      hooks: [],
      cli_tools: ["zf"],
      env: {},
      worktree_config: defaultWorkspaceWorktreeConfig(),
      created_at: new Date().toISOString(),
    };
    state.workspaces = [ws, ...state.workspaces];
    ensureMockBranchRepo(ws.id);
    mockWorktreeEntries.push({
      workspace_id: ws.id,
      path: rootPath,
      branch: "main",
      base_branch: "main",
      head_oid: mockShortOid(),
      exists: true,
      is_main: true,
      is_zeroflow: false,
      flow_id: null,
      task_key: null,
      dirty_files_count: 0,
      dirty_preview: [],
      ahead_commits: 0,
      unpushed_commits: 0,
      merged_into_base: true,
      has_conflict: false,
      open_terminals_count: 0,
      setup_state: "ready",
    });
    return ws;
  },

  deleteWorkspace: async (workspaceId: string): Promise<void> => {
    const removedFlowIds = state.flows
      .filter((f) => f.workspace_id === workspaceId)
      .map((f) => f.flow_id);
    const removedSet = new Set(removedFlowIds);
    state.workspaces = state.workspaces.filter((w) => w.id !== workspaceId);
    state.flows = state.flows.filter((f) => f.workspace_id !== workspaceId);
    for (const fid of removedFlowIds) {
      delete state.nodesByFlow[fid];
      delete state.edgesByFlow[fid];
      delete state.artifactsByFlow[fid];
    }
    state.approvals = state.approvals.filter((a) => !removedSet.has(a.flow_id));
    state.transcripts = state.transcripts.filter((t) => !removedSet.has(t.flow_id));
  },

  listFlows: async (workspaceId: string): Promise<FlowRecord[]> =>
    state.flows.filter((f) => f.workspace_id === workspaceId || workspaceId === "ws-zeroflow"),

  startFlow: async (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ): Promise<FlowRecord> => {
    const newId = flowId || `20261205-${String(state.flows.length + 10).padStart(3, "0")}`;
    let wtPath: string | null = null;
    let wtBranch: string | null = null;
    let wtBase: string | null = null;
    let wtState: WorktreeState | null = null;

    if (worktree?.mode === "new") {
      const createdWt = createMockWorktreeSync(workspaceId, {
        base_ref: worktree.base_ref ?? null,
        branch_name: worktree.branch_name ?? null,
        hint_text: worktree.hint_text ?? (typeof inputs.user_request === "string" ? inputs.user_request : null),
        run_setup: true,
      });
      wtPath = createdWt.worktree.path;
      wtBranch = createdWt.worktree.branch;
      wtBase = createdWt.worktree.base_branch ?? worktree.base_ref ?? "main";
      wtState = createdWt.setup_started ? "preparing" : "ready";
    } else if (worktree?.mode === "existing" && worktree.existing_path) {
      const hit = mockWorktreeEntries.find((e) => e.path === worktree.existing_path);
      wtPath = hit?.path ?? worktree.existing_path;
      wtBranch = hit?.branch ?? worktree.branch_name ?? "main";
      wtBase = hit?.base_branch ?? worktree.base_ref ?? "main";
      wtState = hit?.setup_state ?? "ready";
    }

    const created: FlowRecord = {
      flow_id: newId,
      workspace_id: workspaceId,
      workflow_id: "custom-flow",
      workflow_name: "新建工作流实例",
      workflow_version: "1.0.0",
      status: "running",
      workflow_yaml: workflowYaml,
      inputs_json: JSON.stringify(inputs),
      session_title: null,
      orchestrator_session_id: `orch-${newId}`,
      active_node_key: "stage-1",
      total_reworks: 0,
      total_human_turns: 0,
      worktree_path: wtPath,
      worktree_branch: wtBranch,
      worktree_base: wtBase,
      worktree_state: wtState,
      created_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
    };
    state.flows = [created, ...state.flows];
    if (wtPath) {
      emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
    }
    return created;
  },

  startPlainChat: async (
    workspaceId: string,
    runtimeId?: string,
    modelId?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ): Promise<FlowRecord> => {
    const newId = `20261205-${String(state.flows.length + 10).padStart(3, "0")}`;
    const now = new Date().toISOString();
    const inputs: Record<string, unknown> = {};
    if (runtimeId) inputs.runtime_id = runtimeId;
    if (modelId) inputs.model_id = modelId;

    let wtPath: string | null = null;
    let wtBranch: string | null = null;
    let wtBase: string | null = null;
    let wtState: WorktreeState | null = null;

    if (worktree?.mode === "new") {
      const createdWt = createMockWorktreeSync(workspaceId, {
        base_ref: worktree.base_ref ?? null,
        branch_name: worktree.branch_name ?? null,
        hint_text: worktree.hint_text ?? "chat",
        run_setup: true,
      });
      wtPath = createdWt.worktree.path;
      wtBranch = createdWt.worktree.branch;
      wtBase = createdWt.worktree.base_branch ?? worktree.base_ref ?? "main";
      wtState = createdWt.setup_started ? "preparing" : "ready";
    } else if (worktree?.mode === "existing" && worktree.existing_path) {
      const hit = mockWorktreeEntries.find((e) => e.path === worktree.existing_path);
      wtPath = hit?.path ?? worktree.existing_path;
      wtBranch = hit?.branch ?? worktree.branch_name ?? "main";
      wtBase = hit?.base_branch ?? worktree.base_ref ?? "main";
      wtState = hit?.setup_state ?? "ready";
    }

    const created: FlowRecord = {
      flow_id: newId,
      workspace_id: workspaceId,
      workflow_id: PLAIN_CHAT_WORKFLOW_ID,
      workflow_name: "普通对话",
      workflow_version: "0.0.1",
      status: "running",
      workflow_yaml: "schema: zeroflow/v1\nid: zeroflow:plain-chat\nname: 普通对话\nversion: 0.0.1\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: start:next->end\n    source: start\n    target: end\n",
      inputs_json: JSON.stringify(inputs),
      session_title: null,
      orchestrator_session_id: null,
      active_node_key: null,
      total_reworks: 0,
      total_human_turns: 0,
      worktree_path: wtPath,
      worktree_branch: wtBranch,
      worktree_base: wtBase,
      worktree_state: wtState,
      created_at: now,
      updated_at: now,
    };
    state.flows = [created, ...state.flows];
    if (wtPath) {
      emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
    }
    return created;
  },

  getFlowDetail: async (_workspaceId: string, flowId: string): Promise<FlowDetail> => {
    const flow = state.flows.find((f) => f.flow_id === flowId) ?? state.flows[0];
    const nodes = ensureNodesForFlow(flow.flow_id);
    const activeNodes = nodes.filter((n) => n.kind === "task" && n.status === "running").map((n) => n.node_key);
    const agentSessions: AgentSessionRecord[] = nodes
      .filter((n) => n.kind !== "start" && n.kind !== "end" && n.status !== "pending")
      .map((n, idx) => ({
        run_id: `zfa-${flow.flow_id.slice(-4)}-${idx + 1}`,
        flow_id: flow.flow_id,
        node_key: n.node_key,
        role: n.kind === "workflow" ? "sub_orchestrator" : "executor",
        title: n.title,
        agent_id: n.agent_id,
        runtime_id: n.runtime_id ?? "claude-code",
        model_id: n.model_id,
        dispatched_by_run_id: "zfa-orch-root",
        dispatched_by_node_key: n.parent_node_key ?? "_orchestrator",
        dispatched_by_session_id: flow.orchestrator_session_id,
        vendor_session_id: n.resume_session_id ?? `sess-${n.node_id}`,
        status: n.status,
        brief: `执行节点 ${n.title}`,
        last_summary: n.last_summary,
        parent_notified: n.status === "completed",
        attempt: Math.max(1, n.attempts),
        created_at: n.started_at ?? flow.created_at,
        updated_at: flow.updated_at,
        finished_at: n.finished_at,
      }));
    return {
      flow,
      nodes,
      edges: ensureEdgesForFlow(flow.flow_id),
      artifacts: state.artifactsByFlow[flow.flow_id] ?? [],
      approvals: state.approvals.filter((a) => a.flow_id === flow.flow_id),
      agent_sessions: agentSessions,
      package_agents: [],
      readme_md: `<!-- ZEROFLOW:AUTO-GENERATED:HEADER -->\n# 工作流运行报告：${flow.workflow_name} (\`${flow.flow_id}\`)\n\n> 本文件由 ZeroFlow Core (\`zf\` CLI) 自动维护并受只读基线保护，禁止任何 Agent 直接编辑。\n\n- **模板**：\`${flow.workflow_id}@${flow.workflow_version}\`\n- **当前状态**：\`${flow.status}\`（当前活跃：\`${flow.active_node_key ?? "无"}\`）\n- **累计指标**：返工次数 \`${flow.total_reworks}\` | 人工参与次数 \`${flow.total_human_turns}\`\n\n## 1. 节点执行总览\n\n| 节点 | 类型 | 状态 | Runtime |\n| --- | --- | --- | --- |\n${nodes
        .slice(0, 6)
        .map((n) => `| \`${n.node_key}\` (${n.title}) | \`${n.kind}\` | \`${n.status}\` | ${n.runtime_id ?? "-"} |`)
        .join("\n")}\n<!-- /ZEROFLOW:AUTO-GENERATED:HEADER -->\n\n<!-- ZEROFLOW:ORCHESTRATOR-NOTES:START -->\n## 2. 编排决策备注\n- 已展开并行研发子工作流 \`dev-tasks\`。\n<!-- ZEROFLOW:ORCHESTRATOR-NOTES:END -->\n`,
      resume_md: `# ZeroFlow 会话恢复指南 (\`${flow.flow_id}\`)\n\n> 新会话接管本工作流时，请优先读取本文件与 \`README.md\`。\n\n## 1. 当前执行快照\n- **Flow 状态**：\`${flow.status}\`\n- **恢复指针**：\`${flow.active_node_key ?? "无活跃节点"}\`\n\n## 2. 快速恢复命令\n\n\`\`\`bash\nzf flow resume ${flow.flow_id}\n\`\`\`\n`,
      orchestrator_busy: false,
      active_nodes: activeNodes,
    };
  },

  listAgentSessions: async (flowId: string): Promise<AgentSessionRecord[]> => {
    const detail = await mockBackend.getFlowDetail("ws-preview", flowId);
    return detail.agent_sessions;
  },

  updateNodeAgent: async (
    _ws: string,
    flowId: string,
    nodeKey: string,
    agentId: string | null
  ): Promise<NodeRecord> => {
    const flow = state.flows.find((f) => f.flow_id === flowId) ?? state.flows[0];
    if (flow.status === "archived") {
      throw new Error("已归档的工作流不允许修改节点 Agent");
    }
    const cleanAgent = agentId?.trim() ? agentId.trim() : null;
    const matchedAgent = cleanAgent
      ? state.agents.find((a) => a.id === cleanAgent) ?? null
      : null;

    const list = ensureNodesForFlow(flow.flow_id);
    const byKey = new Map(list.map((n) => [n.node_key, n]));
    const target = byKey.get(nodeKey);

    const mutateYamlSpec = () => {
      if (!flow.workflow_yaml?.trim()) return null;
      try {
        const doc = yaml.load(flow.workflow_yaml) as {
          nodes?: Array<{
            id: string;
            name?: string;
            order?: number;
            kind?: string;
            dynamic?: boolean;
            agent?: string;
            workflow?: { orchestrator?: { agent: string }; nodes?: unknown[] };
          }>;
        } | null;
        if (!doc || !Array.isArray(doc.nodes)) return null;
        const segs = nodeKey.split("/").filter(Boolean);
        let curList = doc.nodes;
        let found: (typeof doc.nodes)[number] | null = null;
        for (let i = 0; i < segs.length; i++) {
          const hit = curList.find((n) => n.id === segs[i]);
          if (!hit) return null;
          if (i === segs.length - 1) {
            found = hit;
          } else if (hit.workflow && Array.isArray(hit.workflow.nodes)) {
            curList = hit.workflow.nodes as typeof doc.nodes;
          } else {
            return null;
          }
        }
        if (!found) return null;
        const kind = found.kind ?? (found.workflow ? "workflow" : "task");
        if (kind === "start" || kind === "end") {
          throw new Error("开始/结束控制节点不支持指定 Agent");
        }
        if (kind === "workflow") {
          if (!cleanAgent) throw new Error("工作流节点必须指定一个编排 Agent");
          found.workflow = found.workflow ?? { nodes: [] };
          found.workflow.orchestrator = {
            ...(found.workflow.orchestrator ?? { agent: cleanAgent }),
            agent: cleanAgent,
          };
          found.agent = cleanAgent;
        } else if (cleanAgent) {
          found.agent = cleanAgent;
        } else {
          delete found.agent;
        }
        flow.workflow_yaml = yaml.dump(doc, { lineWidth: -1, noRefs: true });
        flow.updated_at = new Date().toISOString();
        return found;
      } catch (e) {
        if (e instanceof Error && e.message.includes("节点")) throw e;
        return null;
      }
    };

    if (target) {
      if (target.kind === "start" || target.kind === "end") {
        throw new Error("开始/结束控制节点不支持指定 Agent");
      }
      if (target.kind === "workflow" && !cleanAgent) {
        throw new Error("工作流节点必须指定一个编排 Agent");
      }
      if (
        ["running", "expanding", "verifying", "waiting_for_approval", "waiting_approval"].includes(
          target.status
        )
      ) {
        throw new Error(`节点 ${nodeKey} 当前处于运行中状态，请先停止该节点后再更改 Agent`);
      }
      if (target.agent_id !== cleanAgent) {
        target.resume_session_id = null;
      }
      target.agent_id = cleanAgent;
      target.runtime_id = matchedAgent?.runtime_id ?? null;
      target.model_id = matchedAgent?.model_id ?? null;
      let hasDynamicAncestor = false;
      let curParent = target.parent_node_key;
      while (curParent) {
        const p = byKey.get(curParent);
        if (!p) break;
        if (p.is_dynamic) {
          hasDynamicAncestor = true;
          break;
        }
        curParent = p.parent_node_key;
      }
      if (!hasDynamicAncestor) {
        mutateYamlSpec();
      }
      return { ...target };
    }

    const updatedSpec = mutateYamlSpec();
    if (!updatedSpec) {
      throw new Error(`节点 ${flowId}/${nodeKey} 不存在`);
    }
    const parentKey = nodeKey.includes("/") ? nodeKey.slice(0, nodeKey.lastIndexOf("/")) : null;
    return {
      flow_id: flow.flow_id,
      node_key: nodeKey,
      parent_node_key: parentKey,
      node_id: updatedSpec.id,
      title: updatedSpec.name ?? updatedSpec.id,
      dir_rel_path: `${String(updatedSpec.order ?? 1).padStart(2, "0")}-${updatedSpec.id}`,
      kind: updatedSpec.kind ?? (updatedSpec.workflow ? "workflow" : "task"),
      is_dynamic: Boolean(updatedSpec.dynamic),
      mode: "template_preview",
      status: "pending",
      depends_on: [],
      outputs: [{ id: "next", kind: "next", label: "下一步" }],
      active_output: null,
      agent_id: cleanAgent,
      runtime_id: matchedAgent?.runtime_id ?? null,
      model_id: matchedAgent?.model_id ?? null,
      resume_session_id: null,
      last_summary: null,
      attempts: 0,
      rework_count: 0,
      human_turns: 0,
      started_at: null,
      finished_at: null,
    };
  },

  interruptNode: async (_ws: string, flowId: string, nodeKey: string): Promise<NodeRecord> => {
    const list = ensureNodesForFlow(flowId);
    const targetKeys = new Set<string>([nodeKey]);
    const prefix = `${nodeKey}/`;
    for (const n of list) {
      if (n.node_key.startsWith(prefix)) {
        targetKeys.add(n.node_key);
      }
    }
    let changed = true;
    while (changed) {
      changed = false;
      for (const n of list) {
        if (n.parent_node_key && targetKeys.has(n.parent_node_key) && !targetKeys.has(n.node_key)) {
          targetKeys.add(n.node_key);
          changed = true;
        }
      }
    }
    for (const n of list) {
      if (
        targetKeys.has(n.node_key) &&
        (n.status === "running" || n.status === "waiting_for_approval")
      ) {
        n.status = "interrupted";
      }
    }
    const target = list.find((n) => n.node_key === nodeKey) ?? list[0];
    target.status = "interrupted";
    return { ...target };
  },

  sendAgentMessage: async (
    _ws: string,
    _flowId: string,
    toSession: string,
    message: string
  ): Promise<unknown> => ({
    message_id: `msg-${Date.now()}`,
    to_run_id: toSession,
    delivery_status: "delivered_resumed",
    message,
  }),

  dispatchNode: async (_ws: string, flowId: string, nodeKey: string): Promise<NodeRecord> => {
    const list = ensureNodesForFlow(flowId);
    const target = list.find((n) => n.node_key === nodeKey) ?? list[0];
    target.status = "running";
    return { ...target };
  },

  expandDynamicNode: async (_ws: string, flowId: string, containerKey: string): Promise<NodeRecord> => {
    const list = ensureNodesForFlow(flowId);
    state.nodesByFlow[flowId] = list;
    const edges = ensureEdgesForFlow(flowId);
    state.edgesByFlow[flowId] = edges;
    const target = list.find((n) => n.node_key === containerKey) ?? list[0];
    target.status = "running";

    const existingChildren = list.filter((n) => n.parent_node_key === containerKey);
    if (existingChildren.length === 0) {
      const now = new Date().toISOString();
      const startKey = `${containerKey}/start`;
      const child1Key = `${containerKey}/unit`;
      const child2Key = `${containerKey}/visual`;
      const child3Key = `${containerKey}/report`;
      const endKey = `${containerKey}/end`;
      list.push(
        {
          flow_id: flowId,
          node_key: startKey,
          parent_node_key: containerKey,
          node_id: "start",
          title: "子流开始",
          dir_rel_path: `${target.dir_rel_path}/00-start`,
          kind: "start",
          is_dynamic: false,
          mode: "control",
          status: "completed",
          depends_on: [],
          outputs: [{ id: "next", kind: "next", label: "下一步" }],
          active_output: "next",
          agent_id: null,
          runtime_id: null,
          model_id: null,
          resume_session_id: null,
          last_summary: null,
          attempts: 1,
          rework_count: 0,
          human_turns: 0,
          started_at: now,
          finished_at: now,
        },
        {
          flow_id: flowId,
          node_key: child1Key,
          parent_node_key: containerKey,
          node_id: "unit",
          title: "单测与类型校验",
          dir_rel_path: `${target.dir_rel_path}/unit`,
          kind: "task",
          is_dynamic: false,
          mode: "standard",
          status: "running",
          depends_on: [startKey],
          outputs: [{ id: "next", kind: "next", label: "下一步" }],
          active_output: null,
          agent_id: "builtins/agents/tester.md",
          runtime_id: "claude-code",
          model_id: "claude-sonnet-4-6",
          resume_session_id: null,
          last_summary: null,
          attempts: 1,
          rework_count: 0,
          human_turns: 0,
          started_at: now,
          finished_at: null,
        },
        {
          flow_id: flowId,
          node_key: child2Key,
          parent_node_key: containerKey,
          node_id: "visual",
          title: "多主题视觉回归",
          dir_rel_path: `${target.dir_rel_path}/visual`,
          kind: "task",
          is_dynamic: false,
          mode: "standard",
          status: "ready",
          depends_on: [startKey],
          outputs: [{ id: "next", kind: "next", label: "下一步" }],
          active_output: null,
          agent_id: "builtins/agents/tester.md",
          runtime_id: "codex",
          model_id: "gpt-5-codex",
          resume_session_id: null,
          last_summary: null,
          attempts: 0,
          rework_count: 0,
          human_turns: 0,
          started_at: null,
          finished_at: null,
        },
        {
          flow_id: flowId,
          node_key: child3Key,
          parent_node_key: containerKey,
          node_id: "report",
          title: "生成验收报告",
          dir_rel_path: `${target.dir_rel_path}/report`,
          kind: "task",
          is_dynamic: false,
          mode: "standard",
          status: "pending",
          depends_on: [child1Key, child2Key],
          outputs: [{ id: "next", kind: "next", label: "下一步" }],
          active_output: null,
          agent_id: "builtins/agents/reviewer.md",
          runtime_id: "claude-code",
          model_id: "claude-sonnet-4",
          resume_session_id: null,
          last_summary: null,
          attempts: 0,
          rework_count: 0,
          human_turns: 0,
          started_at: null,
          finished_at: null,
        },
        {
          flow_id: flowId,
          node_key: endKey,
          parent_node_key: containerKey,
          node_id: "end",
          title: "子流结束",
          dir_rel_path: `${target.dir_rel_path}/99-end`,
          kind: "end",
          is_dynamic: false,
          mode: "control",
          status: "pending",
          depends_on: [child3Key],
          outputs: [],
          active_output: null,
          agent_id: null,
          runtime_id: null,
          model_id: null,
          resume_session_id: null,
          last_summary: null,
          attempts: 0,
          rework_count: 0,
          human_turns: 0,
          started_at: null,
          finished_at: null,
        }
      );
      edges.push(
        { flow_id: flowId, edge_id: `ed-${containerKey}-1`, scope_node_key: containerKey, source_key: startKey, source_output: "next", target_key: child1Key, label: null, active: true },
        { flow_id: flowId, edge_id: `ed-${containerKey}-2`, scope_node_key: containerKey, source_key: startKey, source_output: "next", target_key: child2Key, label: null, active: true },
        { flow_id: flowId, edge_id: `ed-${containerKey}-3`, scope_node_key: containerKey, source_key: child1Key, source_output: "next", target_key: child3Key, label: null, active: false },
        { flow_id: flowId, edge_id: `ed-${containerKey}-4`, scope_node_key: containerKey, source_key: child2Key, source_output: "next", target_key: child3Key, label: null, active: false },
        { flow_id: flowId, edge_id: `ed-${containerKey}-5`, scope_node_key: containerKey, source_key: child3Key, source_output: "next", target_key: endKey, label: null, active: false }
      );
    }

    const flow = state.flows.find((f) => f.flow_id === flowId);
    if (flow) flow.updated_at = new Date().toISOString();
    return { ...target };
  },

  executeNodeWithRuntime: async (_ws: string, flowId: string, nodeKey: string) => {
    const list = ensureNodesForFlow(flowId);
    const target = list.find((n) => n.node_key === nodeKey);
    if (target) {
      target.status = "completed";
      target.attempts += 1;
    }
    return { session_id: "preview-sess", final_summary: `节点 ${nodeKey} 预览执行完成` };
  },

  triggerRework: async (_ws: string, flowId: string, targetNodeKey: string): Promise<NodeRecord> => {
    const list = ensureNodesForFlow(flowId);
    const target = list.find((n) => n.node_key === targetNodeKey) ?? list[0];
    target.status = "reworking";
    target.rework_count += 1;
    return { ...target };
  },

  recoverFlow: async (_ws: string, flowId: string) => ({
    flow_id: flowId,
    interrupted_nodes: [],
    pending_approvals: state.approvals
      .filter((a) => a.flow_id === flowId && a.status === "pending")
      .map((a) => a.approval_id),
  }),

  archiveFlow: async (_ws: string, flowId: string): Promise<FlowRecord> => {
    const target = state.flows.find((f) => f.flow_id === flowId);
    if (!target) throw new Error(`Flow not found: ${flowId}`);
    target.status = "archived";
    target.updated_at = new Date().toISOString();
    return { ...target };
  },

  unarchiveFlow: async (_ws: string, flowId: string): Promise<FlowRecord> => {
    const target = state.flows.find((f) => f.flow_id === flowId);
    if (!target) throw new Error(`Flow not found: ${flowId}`);
    target.status = "paused";
    target.updated_at = new Date().toISOString();
    return { ...target };
  },

  deleteFlow: async (_ws: string, flowId: string): Promise<void> => {
    state.flows = state.flows.filter((f) => f.flow_id !== flowId);
    delete state.nodesByFlow[flowId];
    delete state.edgesByFlow[flowId];
    delete state.artifactsByFlow[flowId];
    state.approvals = state.approvals.filter((a) => a.flow_id !== flowId);
    state.transcripts = state.transcripts.filter((t) => t.flow_id !== flowId);
  },

  interruptOrchestrator: async (_ws: string, flowId: string): Promise<string[]> => {
    const nodes = ensureNodesForFlow(flowId);
    const interrupted: string[] = [];
    for (const n of nodes) {
      if (n.kind === "start" || n.kind === "end") continue;
      if (n.status === "running" || n.status === "waiting_for_approval") {
        n.status = "interrupted";
        interrupted.push(n.node_key);
      }
    }
    const flow = state.flows.find((f) => f.flow_id === flowId);
    if (flow && (flow.status === "running" || flow.status === "waiting_approval")) {
      flow.status = "paused";
      flow.updated_at = new Date().toISOString();
    }
    return interrupted;
  },

  revertOrchestratorTurn: async (_ws: string, flowId: string, transcriptItemId: number): Promise<number> => {
    const isRuntimeSwitchItem = (t: TranscriptItemRecord): boolean => {
      if (!t.metadata_json || t.metadata_json === "{}") return false;
      try {
        const meta = JSON.parse(t.metadata_json) as { runtime_switch?: unknown };
        return meta.runtime_switch !== null && meta.runtime_switch !== undefined;
      } catch {
        return false;
      }
    };
    const prior = state.transcripts
      .filter((t) => t.flow_id === flowId && t.channel === "orchestrator" && t.id < transcriptItemId)
      .sort((a, b) => a.id - b.id);
    // 紧邻回退目标之前的连续运行时切换分割线属于被回退的回合，随之一并移除
    let deleteFromId = transcriptItemId;
    for (let i = prior.length - 1; i >= 0; i--) {
      if (!isRuntimeSwitchItem(prior[i])) break;
      deleteFromId = prior[i].id;
    }
    const before = state.transcripts.length;
    state.transcripts = state.transcripts.filter(
      (t) => !(t.flow_id === flowId && t.channel === "orchestrator" && t.id >= deleteFromId)
    );
    return before - state.transcripts.length;
  },

  forkOrchestratorTurn: async (
    ws: string,
    flowId: string,
    transcriptItemId: number
  ): Promise<FlowRecord> => {
    const src = state.flows.find((f) => f.flow_id === flowId);
    if (!src) throw new Error(`工作流 ${flowId} 不存在`);
    const now = new Date().toISOString();
    const newFlowId = `${new Date().toISOString().slice(0, 10).replace(/-/g, "")}-br-${Math.random()
      .toString(36)
      .slice(2, 6)}`;
    let inputs: Record<string, unknown> = {};
    try {
      const parsed = JSON.parse(src.inputs_json);
      if (parsed && typeof parsed === "object") inputs = { ...parsed };
    } catch {
      inputs = {};
    }
    inputs.forked_from_flow_id = flowId;
    inputs.forked_from_turn_id = transcriptItemId;
    let labeled = false;
    for (const k of ["user_request", "requirement", "bug_report"]) {
      const v = inputs[k];
      if (typeof v === "string" && v.trim()) {
        inputs[k] = v.trim().endsWith("(分支)") ? v.trim() : `${v.trim()} (分支)`;
        labeled = true;
        break;
      }
    }
    if (!labeled) {
      inputs.user_request = `${src.workflow_name} (分支)`;
    }

    const forked: FlowRecord = {
      ...src,
      flow_id: newFlowId,
      workspace_id: ws || src.workspace_id,
      status: "running",
      inputs_json: JSON.stringify(inputs),
      session_title: null,
      orchestrator_session_id: null,
      created_at: now,
      updated_at: now,
    };
    state.flows.unshift(forked);

    const srcMsgs = state.transcripts.filter(
      (t) => t.flow_id === flowId && t.channel === "orchestrator" && t.id <= transcriptItemId
    );
    let nextId = state.transcripts.reduce((m, t) => Math.max(m, t.id), 0) + 1;
    for (const item of srcMsgs) {
      try {
        const meta = JSON.parse(item.metadata_json) as {
          attachments?: Array<{ relative_path?: string }>;
        };
        for (const att of meta.attachments ?? []) {
          if (att.relative_path) {
            const orig = mockChatAttachmentStore.get(`${flowId}:${att.relative_path}`);
            if (orig) {
              mockChatAttachmentStore.set(`${newFlowId}:${att.relative_path}`, { ...orig });
            }
          }
        }
      } catch {
        // ignore invalid metadata
      }
      state.transcripts.push({
        ...item,
        id: nextId++,
        flow_id: newFlowId,
      });
    }
    return { ...forked };
  },

  sendOrchestratorFollowup: async (
    _ws: string,
    flowId: string,
    message: string,
    attachments: ChatAttachmentUpload[] = []
  ): Promise<boolean> => {
    const storedAtts = storeMockChatAttachments(flowId, attachments);
    state.transcripts.push({
      id: Date.now(),
      flow_id: flowId,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "human",
      runtime_id: null,
      model_id: null,
      content: message.trim(),
      metadata_json: JSON.stringify({ steered: true, attachments: storedAtts }),
      created_at: new Date().toISOString(),
    });
    return true;
  },

  getChatAttachment: async (
    _ws: string,
    flowId: string,
    relativePath: string
  ): Promise<ChatAttachmentPreview> => {
    const hit = mockChatAttachmentStore.get(`${flowId}:${relativePath}`);
    if (!hit) {
      throw new Error(`附件 ${relativePath} 不存在`);
    }
    return hit;
  },

  chatOrchestrator: async (
    _ws: string,
    flowId: string,
    message: string,
    uploadedAttachments: ChatAttachmentUpload[] = [],
    _handoffMode?: string
  ): Promise<TranscriptItemRecord> => {
    const now = new Date().toISOString();
    const flowRec = state.flows.find((f) => f.flow_id === flowId);
    if (flowRec && (flowRec.status === "pending" || flowRec.status === "paused")) {
      flowRec.status = "running";
      flowRec.updated_at = now;
    }
    const flowNodes = ensureNodesForFlow(flowId);
    const activeNodes = flowNodes.filter((n) => n.status === "running").map((n) => n.node_key);
    const readyNodes = flowNodes.filter((n) => n.status === "ready").map((n) => n.node_key);

    let cleanMsg = message.trim();
    let modelId = "gpt-5-codex";
    let slashCommand: string | undefined;
    const attachments = storeMockChatAttachments(flowId, uploadedAttachments);

    const modelMatch = /\[model:([^\]]+)\]\s*/.exec(cleanMsg);
    if (modelMatch) {
      modelId = modelMatch[1];
      cleanMsg = cleanMsg.replace(modelMatch[0], "");
    }
    if (cleanMsg.trim().startsWith("/")) {
      slashCommand = cleanMsg.trim().split(/\s+/)[0];
    }

    const humanMsg: TranscriptItemRecord = {
      id: state.transcripts.length + 1,
      flow_id: flowId,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "human",
      runtime_id: null,
      model_id: null,
      content: cleanMsg.trim(),
      metadata_json: JSON.stringify({ attachments, slash_command: slashCommand }),
      created_at: now,
    };

    const replyMsg: TranscriptItemRecord = {
      id: state.transcripts.length + 2,
      flow_id: flowId,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "codex",
      model_id: modelId,
      content: isPlainChatFlow(flowRec)
        ? `已使用 \`${modelId}\` 以纯原生模式回复${attachments.length > 0 ? `（附带 ${attachments.map((a) => `\`${a.name}\``).join("、")}）` : ""}。\n\n这是浏览器预览模式下的模拟回复；在桌面端，消息会直接发送给所选运行时，不附加任何 Agent、Skill、Hook 或 MCP。`
        : slashCommand === "/status"
          ? `**工作流状态快照 (${flowId})**\n\n- 总节点数：\`${flowNodes.length}\`\n- 运行中：${activeNodes.map((k) => `\`${k}\``).join("、") || "无"}\n- 就绪待派发：${readyNodes.map((k) => `\`${k}\``).join("、") || "无"}`
          : `已使用 \`${modelId}\` 处理你的指令${attachments.length > 0 ? `（附带 ${attachments.map((a) => `\`${a.name}\``).join("、")}）` : ""}。\n\n当前活跃节点：${activeNodes.map((k) => `\`${k}\``).join("、") || "无"}。`,
      metadata_json: JSON.stringify({
        model_id: modelId,
        duration_ms: 1420,
        thinking: {
          duration_s: 0.9,
          content: `解析指令上下文并读取 flow ${flowId} 最新状态投影，共 ${flowNodes.length} 个拓扑节点。`,
        },
        tool_calls: [
          {
            id: `tc-${Date.now()}`,
            kind: "read",
            title: "Read",
            target: `.zeroflow/flows/${flowId}/state.json`,
            status: "done",
            duration_ms: 19,
            output: `nodes=${flowNodes.length}, active=[${activeNodes.join(", ")}]`,
          },
        ],
      }),
      created_at: now,
    };
    state.transcripts.push(humanMsg, replyMsg);
    return replyMsg;
  },

  clearOrchestratorSession: async (
    _ws: string,
    flowId: string
  ): Promise<TranscriptItemRecord> => {
    const now = new Date().toISOString();
    const boundary: TranscriptItemRecord = {
      id: state.transcripts.length + 1,
      flow_id: flowId,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "system",
      runtime_id: null,
      model_id: null,
      content: "新会话",
      metadata_json: JSON.stringify({
        session_boundary: true,
        slash_command: "/clear",
      }),
      created_at: now,
    };
    state.transcripts.push(boundary);
    return boundary;
  },

  probeRuntimeCommands: async (
    _ws: string,
    runtimeId: string,
    _forceRefresh?: boolean
  ): Promise<RuntimeCommandsResult> => {
    const rt = state.runtimes.find((r) => r.id === runtimeId);
    return {
      runtime_id: runtimeId,
      supports_compact: Boolean(rt?.capabilities.supports_compact),
      commands: rt?.slash_commands ?? [],
      scanned_at: new Date().toISOString(),
    };
  },

  listTranscripts: async (
    flowId: string,
    channel?: string,
    nodeKey?: string
  ): Promise<TranscriptItemRecord[]> =>
    state.transcripts.filter(
      (t) =>
        t.flow_id === flowId &&
        (!channel || t.channel === channel) &&
        (!nodeKey || t.node_key === nodeKey)
    ),

  listArtifacts: async (flowId: string): Promise<ArtifactVersionRecord[]> =>
    state.artifactsByFlow[flowId] ?? [],

  getArtifactDiff: async (): Promise<string> => SAMPLE_DIFF,

  getArtifactContent: async (
    _ws?: string,
    flowId?: string,
    artifactKey?: string,
    _version?: number
  ): Promise<string> => {
    const list = flowId ? state.artifactsByFlow[flowId] ?? [] : [];
    const found = artifactKey ? list.find((a) => a.artifact_key === artifactKey) : undefined;
    if (found?.artifact_type === "markdown" || artifactKey?.includes("prd")) {
      return SAMPLE_PRD_MD;
    }
    return SAMPLE_DIFF;
  },

  getArtifactPreview: async (
    _ws: string,
    flowId: string,
    artifactKey: string,
    version?: number
  ): Promise<ArtifactPreview> => {
    const list = state.artifactsByFlow[flowId] ?? [];
    const matching = list.filter((a) => a.artifact_key === artifactKey);
    const rec =
      (version !== undefined ? matching.find((a) => a.version === version) : matching[matching.length - 1]) ??
      matching[0];
    const isMd = rec?.artifact_type === "markdown" || artifactKey.includes("prd");
    const content = isMd ? SAMPLE_PRD_MD : SAMPLE_DIFF;
    return {
      artifact_key: rec?.artifact_key ?? artifactKey,
      version: rec?.version ?? version ?? 1,
      artifact_type: rec?.artifact_type ?? (isMd ? "markdown" : "code"),
      relative_path: rec?.relative_path ?? (isMd ? "review/prd.md" : "patches/changes.diff"),
      mime: rec?.mime ?? (isMd ? "text/markdown" : "text/x-diff"),
      size_bytes: rec?.size_bytes ?? content.length,
      encoding: "utf8",
      content,
      truncated: false,
    };
  },

  listApprovals: async (flowId?: string): Promise<ApprovalRecord[]> =>
    flowId ? state.approvals.filter((a) => a.flow_id === flowId) : [...state.approvals],

  submitApproval: async (
    _ws: string,
    approvalId: string,
    verdict: ApprovalVerdict
  ): Promise<ApprovalRecord> => {
    const target = state.approvals.find((a) => a.approval_id === approvalId);
    if (!target) throw new Error(`Approval not found: ${approvalId}`);
    target.status = "resolved";
    target.verdict = verdict;
    target.resolved_at = new Date().toISOString();
    return { ...target };
  },

  listReviewThreads: async (
    flowId: string,
    artifactKey?: string
  ): Promise<InlineCommentThread[]> =>
    state.threads.filter(
      (t) => t.flow_id === flowId && (!artifactKey || t.artifact_key === artifactKey)
    ),

  resolveReviewThread: async (
    _ws: string,
    _flowId: string,
    threadId: string
  ): Promise<InlineCommentThread> => {
    const target = state.threads.find((t) => t.thread_id === threadId);
    if (!target) throw new Error(`Thread not found: ${threadId}`);
    target.status = "resolved";
    return { ...target };
  },

  reopenReviewThread: async (
    _ws: string,
    _flowId: string,
    threadId: string
  ): Promise<InlineCommentThread> => {
    const target = state.threads.find((t) => t.thread_id === threadId);
    if (!target) throw new Error(`Thread not found: ${threadId}`);
    target.status = "open";
    return { ...target };
  },

  replyReviewThread: async (
    _ws: string,
    _flowId: string,
    threadId: string,
    body: string,
    author = "human"
  ): Promise<InlineCommentThread> => {
    const target = state.threads.find((t) => t.thread_id === threadId);
    if (!target) throw new Error(`Thread not found: ${threadId}`);
    target.comments = [
      ...target.comments,
      {
        author,
        created_at: new Date().toISOString(),
        body: body.trim(),
      },
    ];
    return { ...target, comments: [...target.comments] };
  },

  validateWorkflowYaml: async (yamlStr: string): Promise<WorkflowValidationResult> => {
    try {
      const doc = yaml.load(yamlStr) as {
        schema?: string;
        id?: string;
        version?: string;
        nodes?: Array<{ id?: string }>;
      } | null;
      if (!doc || typeof doc !== "object") {
        return { valid: false, error: "YAML 根节点必须为对象" };
      }
      if (doc.schema !== "zeroflow/v1") {
        return { valid: false, error: `不支持的 schema: ${doc.schema ?? "空"}` };
      }
      if (!doc.id || !/^[a-z][a-z0-9_-]{0,63}$/.test(doc.id)) {
        return { valid: false, error: `工作流 ID 非法: ${doc.id ?? "空"}` };
      }
      if (!Array.isArray(doc.nodes) || doc.nodes.length === 0) {
        return { valid: false, error: "缺少顶层 nodes 定义" };
      }
      return {
        valid: true,
        id: doc.id,
        version: doc.version || "1.0.0",
        node_count: doc.nodes.length,
      };
    } catch (e) {
      return { valid: false, error: `YAML 解析失败: ${String(e)}` };
    }
  },

  marketSearch: async (query: string): Promise<MarketEntry[]> => {
    const q = query.trim().toLowerCase();
    if (!q) return [...state.market];
    return state.market.filter(
      (m) =>
        m.name.toLowerCase().includes(q) ||
        m.id.toLowerCase().includes(q) ||
        m.description.toLowerCase().includes(q) ||
        m.tags.some((t) => t.toLowerCase().includes(q))
    );
  },

  marketGetYaml: async (id: string, version?: string): Promise<string> =>
    (version ? state.marketYamls[`${id}@${version}`] : undefined) ??
    state.marketYamls[id] ??
    SAMPLE_YAML_FEATURE,

  marketGetLayout: async (id: string, version?: string): Promise<string | null> =>
    (version ? state.marketLayouts[`${id}@${version}`] : undefined) ??
    state.marketLayouts[id] ??
    null,

  marketPublishFromYaml: async (
    id: string,
    name: string,
    version: string,
    description: string,
    tags: string[],
    workflowYaml: string,
    layoutJson?: string
  ): Promise<MarketEntry> => {
    if (isMockReadonlyWorkflow(id)) {
      throw new Error(`内置工作流 \`${id}\` 不可直接修改，请重命名 ID 后再发布`);
    }
    const safeTags = tags.filter((t) => t !== "builtin" && t !== "official");
    const entry: MarketEntry = {
      id,
      name,
      version,
      publisher: "local.studio",
      description: description || "通过图形编排器发布",
      tags: safeTags,
      archive_rel_path: `local/${id}-${version}.zfw`,
      blake3: "f1049c8e33a27b4d551098a3f7d224110b9e5601",
    };
    state.marketYamls[`${id}@${version}`] = workflowYaml;
    state.marketYamls[id] = workflowYaml;
    if (layoutJson) {
      state.marketLayouts[`${id}@${version}`] = layoutJson;
      state.marketLayouts[id] = layoutJson;
    }
    state.market = [entry, ...state.market.filter((m) => !(m.id === id && m.version === version))];
    return entry;
  },

  marketDeleteWorkflow: async (id: string, version: string): Promise<void> => {
    if (isMockReadonlyWorkflow(id)) {
      throw new Error(`内置工作流 \`${id}\` 不可删除`);
    }
    state.market = state.market.filter((m) => !(m.id === id && m.version === version));
  },

  probeRuntimes: async (): Promise<RuntimeInfo[]> => state.runtimes,

  listPlugins: async (): Promise<PluginDescriptor[]> => [...state.plugins],

  loadPlugin: async (name: string): Promise<PluginDescriptor[]> => {
    const target = state.plugins.find((p) => p.name === name);
    if (!target) throw new Error(`未找到插件 \`${name}\``);
    if (target.tier === "core") throw new Error(`核心必须插件 \`${name}\` 已内置加载`);
    target.loaded = true;
    target.state = "Active";
    target.error = null;
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://plugins-changed", payload: { action: "loaded", plugin: name } },
        })
      );
    }
    return [...state.plugins];
  },

  unloadPlugin: async (name: string): Promise<PluginDescriptor[]> => {
    const target = state.plugins.find((p) => p.name === name);
    if (!target) throw new Error(`未找到插件 \`${name}\``);
    if (target.tier === "core" || !target.removable) {
      throw new Error(`核心必须插件 \`${name}\` 禁止卸载`);
    }
    target.loaded = false;
    target.state = "Unloaded";
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://plugins-changed", payload: { action: "unloaded", plugin: name } },
        })
      );
    }
    return [...state.plugins];
  },

  installPlugin: async (sourceDir: string): Promise<PluginDescriptor[]> => {
    const trimmed = sourceDir.trim();
    if (!trimmed) throw new Error("插件目录路径不能为空");
    const seg = trimmed.split(/[\\/]/).filter(Boolean).pop() || "zf.custom.plugin";
    if (!state.plugins.some((p) => p.name === seg)) {
      state.plugins.push({
        name: seg,
        version: "0.1.0",
        state: "Active",
        tier: "normal",
        removable: true,
        loaded: true,
        source_dir: trimmed,
        category: "extension",
        description: `从本地目录安装的动态插件 (${trimmed})`,
        interfaces: [],
        attributes: {},
      });
    }
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://plugins-changed", payload: { action: "installed", plugin: seg } },
        })
      );
    }
    return [...state.plugins];
  },

  uninstallPlugin: async (name: string): Promise<PluginDescriptor[]> => {
    const target = state.plugins.find((p) => p.name === name);
    if (target && (target.tier === "core" || !target.removable)) {
      throw new Error(`核心必须插件 \`${name}\` 禁止卸载或移除`);
    }
    state.plugins = state.plugins.filter((p) => p.name !== name);
    delete state.pluginExtensions[name];
    delete state.pluginConfigs[name];
    delete state.pluginSecrets[name];
    delete state.pluginUiState[name];
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://plugins-changed", payload: { action: "uninstalled", plugin: name } },
        })
      );
    }
    return [...state.plugins];
  },

  getSecurityPolicyStatus: async (): Promise<SecurityPolicyStatus> => ({
    mode: "permissive",
    locked_by_policy: false,
    lock_reason: null,
    allowed_sources: [],
    require_locked: false,
    require_auditor: false,
    allow_unsigned_native: true,
    allow_cargo_source_build: false,
    npm_ignore_scripts: true,
    warnings: [],
  }),

  installPluginSpec: async (
    req: InstallPluginRequest
  ): Promise<InstallPluginResponse> => {
    const spec = req.spec.trim();
    if (!spec) {
      throw new Error("插件安装 Spec 不能为空");
    }

    const isCargo = spec.startsWith("cargo:") || spec.startsWith("cargo+");
    const isZpkUrl = /^https?:\/\/.+\.zpk(?:[?#].*)?$/i.test(spec);
    const isRemoteJs =
      spec.startsWith("npm:") ||
      spec.startsWith("npm+") ||
      spec.startsWith("github:") ||
      spec.startsWith("zpk:") ||
      isZpkUrl;

    const rawName =
      spec
        .replace(/^(npm:|npm\+|cargo:|cargo\+|github:|zpk:|dir:|https?:\/\/)/i, "")
        .replace(/[?#].*$/, "")
        .replace(/\.zpk$/i, "")
        .split(/[\\/@]/)
        .filter(Boolean)
        .pop() || "zf.custom.plugin";
    const isCargoDemoPerm = isCargo && rawName === "demo-perm";

    if (isCargo && !req.confirm_cargo_build) {
      return {
        status: "cargo_build_confirmation_required",
        crate_name: rawName,
        reasons: [
          "将在本机执行 Cargo 编译流程并运行 crate 的 build.rs 脚本",
          "编译产物为未签名原生动态库，拥有当前进程权限",
        ],
      };
    }

    if ((isRemoteJs || isCargoDemoPerm) && !req.approve_permissions) {
      return {
        status: "permission_approval_required",
        plugin_name: rawName,
        origin:
          spec.startsWith("zpk:") || isZpkUrl
            ? spec
            : spec.startsWith("github:")
            ? `https://github.com/${spec.slice("github:".length)}`
            : isCargoDemoPerm
            ? `cargo:${rawName}`
            : `${spec.replace(/^npm\+/, "npm:")}@latest`,
        permissions: {
          fs_read: ["workspace:/src"],
          network_hosts: ["api.github.com"],
          env_keys: ["GITHUB_TOKEN"],
        },
      };
    }

    const pluginName = isRemoteJs ? `zf.ext.${rawName}` : rawName;
    const loader = isRemoteJs ? "js" : "native";
    const trustLevel = isRemoteJs ? "community" : "dev";
    const origin = spec;

    const existing = state.plugins.find((p) => p.name === pluginName);
    const plugin: PluginDescriptor = existing ?? {
      name: pluginName,
      version: "0.1.0",
      state: "Active",
      tier: "normal",
      removable: true,
      loaded: true,
      source_dir: spec.startsWith("dir:")
        ? spec.slice("dir:".length)
        : `~/.zeroflow/plugins/${pluginName}`,
      category: "extension",
      description: `通过统一 Spec 安装的示例插件 (${spec})`,
      interfaces: ["zeroflow.extension/command@1.0.0"],
      attributes: { display_name: rawName },
      loader,
      trust_level: trustLevel,
      origin,
      spec,
    };

    if (!existing) {
      state.plugins.push(plugin);
    } else {
      existing.loaded = true;
      existing.state = "Active";
      existing.origin = origin;
      existing.spec = spec;
      existing.loader = loader;
      existing.trust_level = trustLevel;
      existing.error = null;
    }

    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: {
            event: "zeroflow://plugins-changed",
            payload: { action: "installed", plugin: plugin.name, origin },
          },
        })
      );
    }

    return {
      status: "installed",
      plugin,
      locked_origin: origin,
      plugins: [...state.plugins],
    };
  },

  verifyPluginsLock: async (): Promise<void> => {
    // 浏览器预览模式下默认模拟校验通过
  },

  listPluginExtensions: async (pluginName?: string): Promise<PluginExtensionSnapshot[]> => {
    const activeNames = new Set(
      state.plugins.filter((p) => p.loaded && p.state === "Active").map((p) => p.name)
    );
    const trimmed = pluginName?.trim();
    if (trimmed) {
      if (!activeNames.has(trimmed)) return [];
      const snap = state.pluginExtensions[trimmed];
      return snap ? [structuredClone(snap)] : [];
    }
    return Object.values(state.pluginExtensions)
      .filter((snap) => activeNames.has(snap.plugin_name))
      .sort((a, b) => a.plugin_name.localeCompare(b.plugin_name))
      .map((snap) => structuredClone(snap));
  },

  getPluginConfig: async (pluginName: string): Promise<PluginConfigView> => {
    const trimmed = pluginName.trim();
    if (!trimmed) throw new Error("插件名称不能为空");
    const snap = state.pluginExtensions[trimmed];
    let settingsSchema: Record<string, unknown> | null = null;
    if (snap?.settings_schema_json) {
      try {
        settingsSchema = JSON.parse(snap.settings_schema_json) as Record<string, unknown>;
      } catch {
        settingsSchema = null;
      }
    }
    const storedValues = { ...(state.pluginConfigs[trimmed] ?? {}) };
    const secrets = state.pluginSecrets[trimmed] ?? {};
    const secretFieldsSet = Object.keys(secrets).filter((k) => Boolean(secrets[k])).sort();
    for (const key of secretFieldsSet) {
      storedValues[key] = "********";
    }
    return {
      plugin_name: trimmed,
      settings_schema: settingsSchema,
      values: storedValues,
      secret_fields_set: secretFieldsSet,
      warning: null,
    };
  },

  savePluginConfig: async (input: SavePluginConfigInput): Promise<PluginConfigView> => {
    const trimmed = input.plugin_name.trim();
    if (!trimmed) throw new Error("插件名称不能为空");
    const snap = state.pluginExtensions[trimmed];
    let settingsSchema: Record<string, unknown> | null = null;
    if (snap?.settings_schema_json) {
      try {
        settingsSchema = JSON.parse(snap.settings_schema_json) as Record<string, unknown>;
      } catch {
        settingsSchema = null;
      }
    }
    const secretFieldNames = new Set<string>();
    const props =
      settingsSchema && typeof settingsSchema.properties === "object" && settingsSchema.properties !== null
        ? (settingsSchema.properties as Record<string, Record<string, unknown>>)
        : {};
    for (const [k, def] of Object.entries(props)) {
      if (def && def["x-secret"] === true) {
        secretFieldNames.add(k);
      }
    }
    const existingSecrets = { ...(state.pluginSecrets[trimmed] ?? {}) };
    for (const k of Object.keys(existingSecrets)) {
      secretFieldNames.add(k);
    }

    const nextPlain: Record<string, unknown> = {};
    const nextMasked: Record<string, unknown> = {};
    const secretFieldsSet: string[] = [];

    for (const field of secretFieldNames) {
      const incoming = input.values[field];
      if (
        incoming === undefined ||
        incoming === null ||
        incoming === "" ||
        incoming === "********"
      ) {
        if (existingSecrets[field]) {
          nextMasked[field] = "********";
          secretFieldsSet.push(field);
        }
      } else if (typeof incoming === "string") {
        existingSecrets[field] = incoming;
        nextMasked[field] = "********";
        secretFieldsSet.push(field);
      } else {
        throw new Error(`插件敏感字段 \`${field}\` 必须为字符串、null 或掩码`);
      }
    }
    for (const [k, v] of Object.entries(input.values)) {
      if (secretFieldNames.has(k)) continue;
      nextPlain[k] = v;
      nextMasked[k] = v;
    }

    state.pluginConfigs[trimmed] = nextPlain;
    state.pluginSecrets[trimmed] = existingSecrets;
    secretFieldsSet.sort();

    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: {
            event: "zeroflow://plugins-changed",
            payload: { action: "config_saved", plugin: trimmed },
          },
        })
      );
    }

    return {
      plugin_name: trimmed,
      settings_schema: settingsSchema,
      values: nextMasked,
      secret_fields_set: secretFieldsSet,
      warning: null,
    };
  },

  listPluginCommands: async (): Promise<IndexedCommand[]> => {
    const activeNames = new Set(
      state.plugins.filter((p) => p.loaded && p.state === "Active").map((p) => p.name)
    );
    const out: IndexedCommand[] = [];
    for (const snap of Object.values(state.pluginExtensions)) {
      if (!activeNames.has(snap.plugin_name)) continue;
      out.push(...snap.commands.map((c) => ({ ...c })));
    }
    out.sort((a, b) => a.command.localeCompare(b.command));
    return out;
  },

  executePluginCommand: async (
    input: ExecutePluginCommandInput
  ): Promise<ExecutePluginCommandResult> => {
    const raw = input.command.trim();
    if (!raw) throw new Error("插件斜杠命令不能为空");
    const normalized = raw.startsWith("/") ? raw.toLowerCase() : `/${raw.toLowerCase()}`;
    const cmds = await mockBackend.listPluginCommands();
    const matched = cmds.find((c) => c.command.toLowerCase() === normalized);
    if (!matched) {
      throw new Error(`未找到已注册的插件斜杠命令 \`${raw}\``);
    }
    const cfg = state.pluginConfigs[matched.plugin_name] ?? {};
    const baseBranch =
      input.args.trim() || String(cfg.default_base_branch ?? "main");
    const output =
      matched.command === "/pr-summary"
        ? [
            `# PR 变更摘要（对比基线：${baseBranch}）`,
            `- 插件来源：${matched.plugin_name}`,
            `- 会话 / 工作空间：${input.flow_id ?? "-"} / ${input.workspace_id ?? "-"}`,
            `- 摘要风格：${String(cfg.summary_style ?? "detailed")}`,
            `- 风险核对：${cfg.include_risk_checklist === false ? "已关闭" : "已开启"}`,
          ].join("\n")
        : `统计完成：当前对比分支 ${baseBranch}，共扫描 12 个文件，无阻断风险。`;
    return {
      command: matched.command,
      plugin_name: matched.plugin_name,
      output,
    };
  },

  listPluginWorkflowNodes: async (): Promise<IndexedWorkflowNode[]> => {
    const activeNames = new Set(
      state.plugins.filter((p) => p.loaded && p.state === "Active").map((p) => p.name)
    );
    const out: IndexedWorkflowNode[] = [];
    for (const snap of Object.values(state.pluginExtensions)) {
      if (!activeNames.has(snap.plugin_name)) continue;
      out.push(...snap.workflow_nodes.map((n) => ({ ...n })));
    }
    out.sort((a, b) => a.node_type.localeCompare(b.node_type));
    return out;
  },

  listPluginUiSlots: async (kind?: UiSlotKind): Promise<IndexedUiSlot[]> => {
    const activeNames = new Set(
      state.plugins.filter((p) => p.loaded && p.state === "Active").map((p) => p.name)
    );
    const out: IndexedUiSlot[] = [];
    for (const snap of Object.values(state.pluginExtensions)) {
      if (!activeNames.has(snap.plugin_name)) continue;
      for (const slot of snap.ui_slots ?? []) {
        if (kind && slot.kind !== kind) continue;
        out.push({ ...slot });
      }
    }
    out.sort(
      (a, b) =>
        a.order - b.order ||
        a.plugin_name.localeCompare(b.plugin_name) ||
        a.slot_id.localeCompare(b.slot_id)
    );
    return out;
  },

  renderPluginDeclarativeUi: async (
    input: RenderPluginUiInput
  ): Promise<Record<string, unknown>> => {
    const activeSlots = await mockBackend.listPluginUiSlots();
    const matched = activeSlots.find(
      (s) => s.plugin_name === input.plugin_name && s.slot_id === input.slot_id
    );
    if (!matched) {
      throw new Error(`未找到已加载插件「${input.plugin_name}」的 UI 插槽「${input.slot_id}」`);
    }
    if (matched.layer !== "declarative") {
      throw new Error(`UI 插槽「${input.slot_id}」不是 L1 声明式渲染插槽`);
    }
    const cfg = state.pluginConfigs[matched.plugin_name] ?? {};
    const uiState = state.pluginUiState[matched.plugin_name] ?? {
      syncCount: 1,
      lastSyncedAt: "刚刚",
      lastAction: "初始化检查完成",
    };
    const baseBranch = String(cfg.default_base_branch ?? "main");
    const summaryStyle = String(cfg.summary_style ?? "detailed");
    const maxFiles = Number(cfg.max_files ?? 50);
    const riskEnabled = cfg.include_risk_checklist !== false;
    const ctx = input.context ?? {};

    if (matched.kind === "statusbar-item") {
      return {
        label: "PR 检查",
        value: `已同步 ${uiState.syncCount} 次`,
        tone: riskEnabled ? "ok" : "warn",
        tooltip: `基线分支 ${baseBranch} · 点击触发一次快速同步（最近动作：${uiState.lastAction}）`,
        action_id: "sync",
      };
    }

    if (matched.kind === "drawer-tab") {
      return {
        title: "PR 审查清单",
        subtitle: `基线分支 ${baseBranch} · 同步次数 ${uiState.syncCount}`,
        badge: { text: riskEnabled ? "风险核对开启" : "仅基础摘要", tone: riskEnabled ? "ok" : "neutral" },
        summary: `当前会话 ${String(ctx.flowId ?? "-")} 的声明式审查摘要，点击动作按钮可直接验证宿主状态联动。`,
        blocks: [
          {
            type: "metrics",
            items: [
              { label: "同步次数", value: uiState.syncCount, hint: uiState.lastSyncedAt, tone: "info" },
              { label: "扫描文件上限", value: maxFiles, hint: `风格 ${summaryStyle}`, tone: "neutral" },
            ],
          },
          {
            type: "list",
            title: "自动化核对项",
            items: [
              {
                id: "chk-diff",
                title: "基线分支 Diff 扫描",
                subtitle: `对比目标：${baseBranch}`,
                badge: "通过",
                badge_tone: "ok",
                action_id: "sync",
                action_label: "重新扫描",
                payload: { scope: "diff" },
              },
              {
                id: "chk-risk",
                title: "高风险变更与回滚说明",
                subtitle: riskEnabled ? "已附带风险核对清单" : "当前配置已关闭风险核对",
                badge: riskEnabled ? "已启用" : "已关闭",
                badge_tone: riskEnabled ? "ok" : "warn",
                action_id: "toggle-risk",
                action_label: riskEnabled ? "暂停核对" : "开启核对",
              },
            ],
          },
        ],
      };
    }

    return {
      title: "PR 洞察",
      subtitle: `插件 ${matched.plugin_name} · L1 原生声明式视图`,
      badge: { text: `同步 ${uiState.syncCount} 次`, tone: "ok" },
      summary: `当前聚焦工作区：${String(ctx.workspaceId ?? "全部项目")}。所有界面控件由 ZeroFlow 公共设计令牌直接渲染。`,
      blocks: [
        {
          type: "metrics",
          items: [
            { label: "累计同步", value: uiState.syncCount, hint: uiState.lastSyncedAt, tone: "ok" },
            { label: "对比基线", value: baseBranch, hint: "默认 Git 分支", tone: "info" },
            { label: "文件扫描上限", value: maxFiles, hint: `摘要风格：${summaryStyle}`, tone: "neutral" },
          ],
        },
        {
          type: "kv",
          title: "当前插件生效配置",
          items: [
            { label: "最近动作", value: uiState.lastAction },
            { label: "风险核对清单", value: riskEnabled ? "已开启" : "已关闭" },
            { label: "摘要模板", value: summaryStyle, mono: true },
          ],
        },
        {
          type: "notice",
          tone: "info",
          content: "在设置 → 插件页卸载「PR 摘要扩展」后，本侧栏入口与底部状态指标将实时移除。",
        },
        {
          type: "actions",
          items: [
            { action_id: "sync", label: "立即同步", variant: "primary", payload: { manual: true } },
            { action_id: "reset", label: "重置计数", variant: "secondary" },
          ],
        },
      ],
    };
  },

  invokePluginUiAction: async (
    input: InvokePluginUiActionInput
  ): Promise<InvokePluginUiActionResult> => {
    const activeSlots = await mockBackend.listPluginUiSlots();
    const matched = activeSlots.find(
      (s) => s.plugin_name === input.plugin_name && s.slot_id === input.slot_id
    );
    if (!matched) {
      throw new Error(`未找到已加载插件「${input.plugin_name}」的 UI 插槽「${input.slot_id}」`);
    }
    const prev = state.pluginUiState[matched.plugin_name] ?? {
      syncCount: 0,
      lastSyncedAt: "刚刚",
      lastAction: "初始化",
    };
    const nowText = new Date().toLocaleTimeString("zh-CN", {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });

    if (input.action_id === "reset") {
      state.pluginUiState[matched.plugin_name] = {
        syncCount: 0,
        lastSyncedAt: nowText,
        lastAction: "已重置同步计数",
      };
      return {
        plugin_name: matched.plugin_name,
        slot_id: matched.slot_id,
        action_id: input.action_id,
        result: { syncCount: 0, message: "已重置同步计数" },
      };
    }

    if (input.action_id === "toggle-risk") {
      const cfg = { ...(state.pluginConfigs[matched.plugin_name] ?? {}) };
      const nextRisk = cfg.include_risk_checklist === false;
      cfg.include_risk_checklist = nextRisk;
      state.pluginConfigs[matched.plugin_name] = cfg;
      state.pluginUiState[matched.plugin_name] = {
        syncCount: prev.syncCount + 1,
        lastSyncedAt: nowText,
        lastAction: nextRisk ? "已开启风险核对清单" : "已暂停风险核对清单",
      };
      return {
        plugin_name: matched.plugin_name,
        slot_id: matched.slot_id,
        action_id: input.action_id,
        result: { include_risk_checklist: nextRisk, message: state.pluginUiState[matched.plugin_name].lastAction },
      };
    }

    const nextCount = prev.syncCount + 1;
    state.pluginUiState[matched.plugin_name] = {
      syncCount: nextCount,
      lastSyncedAt: nowText,
      lastAction: `动作 ${input.action_id} 执行成功（第 ${nextCount} 次）`,
    };
    return {
      plugin_name: matched.plugin_name,
      slot_id: matched.slot_id,
      action_id: input.action_id,
      result: {
        syncCount: nextCount,
        message: `同步完成（累计 ${nextCount} 次）`,
      },
    };
  },

  listPluginBundles: async (): Promise<SavedBundleRecord[]> => {
    return state.pluginBundles
      .map((rec) => JSON.parse(JSON.stringify(rec)) as SavedBundleRecord)
      .sort((a, b) => a.manifest.id.localeCompare(b.manifest.id));
  },

  exportPluginBundle: async (
    input: ExportPluginBundleInput
  ): Promise<ExportPluginBundleResult> => {
    const cleanId = input.id.trim();
    if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(cleanId)) {
      throw new Error(`组合包 ID「${cleanId}」非法（仅允许小写字母/数字开头，字符集 [a-z0-9_-]）`);
    }
    if (!input.name.trim() || !input.version.trim()) {
      throw new Error("组合包名称与版本不能为空");
    }

    const normalPlugins = state.plugins
      .filter((p) => p.tier !== "core" && p.removable && p.category !== "asset")
      .map((p) => {
        const cfg = state.pluginConfigs[p.name] ?? {};
        const safeOverlay: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(cfg)) {
          if (v === null || v === undefined) continue;
          if (typeof v === "string" && (v === "********" || v.startsWith("vault:"))) continue;
          safeOverlay[k] = v;
        }
        return {
          spec: p.spec || `dir:${p.source_dir || `./plugins/${p.name}`}`,
          name: p.name,
          enabled: p.loaded,
          config_overlay: safeOverlay,
        };
      });

    const manifest: ZfBundleManifest = {
      schema: 1,
      id: cleanId,
      name: input.name.trim(),
      version: input.version.trim(),
      description: input.description ?? "",
      author: input.author?.trim() || null,
      plugins: normalPlugins,
      asset_packages: input.include_asset_packages
        ? [
            {
              id: "zeroflow-official-core",
              version: "1.0.0",
              enabled: true,
            },
          ]
        : [],
      profiles: {},
    };

    const lines: string[] = [
      `schema = ${manifest.schema}`,
      `id = ${JSON.stringify(manifest.id)}`,
      `name = ${JSON.stringify(manifest.name)}`,
      `version = ${JSON.stringify(manifest.version)}`,
      `description = ${JSON.stringify(manifest.description)}`,
    ];
    if (manifest.author) {
      lines.push(`author = ${JSON.stringify(manifest.author)}`);
    }
    for (const p of manifest.plugins) {
      lines.push(
        "",
        "[[plugins]]",
        `spec = ${JSON.stringify(p.spec)}`,
        `name = ${JSON.stringify(p.name)}`,
        `enabled = ${p.enabled}`
      );
      const overlayEntries = Object.entries(p.config_overlay);
      if (overlayEntries.length > 0) {
        lines.push("", "[plugins.config_overlay]");
        for (const [k, v] of overlayEntries) {
          lines.push(`${k} = ${JSON.stringify(v)}`);
        }
      }
    }
    for (const a of manifest.asset_packages) {
      lines.push(
        "",
        "[[asset_packages]]",
        `id = ${JSON.stringify(a.id)}`,
        ...(a.version ? [`version = ${JSON.stringify(a.version)}`] : []),
        `enabled = ${a.enabled}`
      );
    }

    return {
      manifest,
      toml_content: `${lines.join("\n")}\n`,
    };
  },

  applyPluginBundle: async (input: ApplyPluginBundleInput): Promise<BundleApplyOutcome> => {
    const raw = input.bundle_content.trim();
    if (!raw) {
      throw new Error("组合包内容不能为空");
    }
    let manifest: ZfBundleManifest;
    if (raw.startsWith("{")) {
      manifest = JSON.parse(raw) as ZfBundleManifest;
    } else {
      // 预览模式简易 TOML 标量解析，完整 TOML 由 Rust 后端解析
      const readStr = (key: string) => {
        const m = raw.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"));
        return m ? m[1] : "";
      };
      const id = readStr("id");
      const name = readStr("name");
      const version = readStr("version") || "0.1.0";
      if (!id || !name) {
        throw new Error("组合包 TOML 缺少必填字段 `id` 或 `name`");
      }
      manifest = {
        schema: 1,
        id,
        name,
        version,
        description: readStr("description"),
        plugins: [],
        asset_packages: [],
        profiles: {},
      };
    }

    if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(manifest.id)) {
      throw new Error(`组合包 ID「${manifest.id}」非法`);
    }

    const pluginResults: BundlePluginApplyStatus[] = [];
    let requiresConfirmation = false;
    for (const entry of manifest.plugins ?? []) {
      const targetName = entry.name || entry.spec;
      if (
        !input.approve_permissions &&
        (entry.spec.includes("perm") || entry.spec.startsWith("npm:"))
      ) {
        requiresConfirmation = true;
        pluginResults.push({
          status: "permission_approval_required",
          spec: entry.spec,
          plugin_name: targetName,
          origin: entry.spec,
          permissions: { net: ["https://api.example.test"] },
        });
        continue;
      }
      if (!input.confirm_cargo_build && entry.spec.startsWith("cargo:")) {
        requiresConfirmation = true;
        pluginResults.push({
          status: "cargo_build_confirmation_required",
          spec: entry.spec,
          crate_name: targetName,
          reasons: ["该 Cargo 插件包含编译期脚本，需要显式确认"],
        });
        continue;
      }
      const existing = state.plugins.find((p) => p.name === targetName);
      if (existing && existing.tier !== "core") {
        existing.loaded = entry.enabled;
        existing.state = entry.enabled ? "Active" : "Unloaded";
      }
      pluginResults.push({
        status: "applied",
        plugin_name: targetName,
        spec: entry.spec,
        enabled: entry.enabled,
        config_applied: Object.keys(entry.config_overlay ?? {}).length > 0,
        warnings: [],
      });
    }

    const allSucceeded =
      !requiresConfirmation && pluginResults.every((r) => r.status === "applied");
    if (!requiresConfirmation) {
      const nextRec: SavedBundleRecord = {
        manifest,
        active_profile: input.profile ?? null,
        updated_at: new Date().toISOString(),
      };
      const idx = state.pluginBundles.findIndex((b) => b.manifest.id === manifest.id);
      if (idx >= 0) {
        state.pluginBundles[idx] = nextRec;
      } else {
        state.pluginBundles.push(nextRec);
      }
    }

    return {
      bundle_id: manifest.id,
      active_profile: input.profile ?? null,
      plugin_results: pluginResults,
      asset_warnings: [],
      all_succeeded: allSucceeded,
      requires_confirmation: requiresConfirmation,
    };
  },

  switchBundleProfile: async (
    input: SwitchBundleProfileInput
  ): Promise<BundleSwitchOutcome> => {
    const rec = state.pluginBundles.find((b) => b.manifest.id === input.bundle_id);
    if (!rec) {
      throw new Error(`未找到已保存的组合包「${input.bundle_id}」`);
    }
    const targetProfKey = input.profile?.trim() ? input.profile.trim() : null;
    const targetProf = targetProfKey ? rec.manifest.profiles[targetProfKey] : null;
    if (targetProfKey && !targetProf) {
      throw new Error(`组合包「${input.bundle_id}」中不存在 Profile「${targetProfKey}」`);
    }

    const loadedPlugins: string[] = [];
    const unloadedPlugins: string[] = [];
    const skippedCorePlugins: string[] = [];
    const warnings: string[] = [];

    const coreNames = new Set(["zf.hook.builtin", "zf.vcs.git", "zf.checker.builtin"]);
    const names = new Set<string>();
    for (const p of rec.manifest.plugins) {
      if (p.name) names.add(p.name);
    }
    if (targetProf) {
      for (const n of targetProf.enable_plugins) names.add(n);
      for (const n of targetProf.disable_plugins) names.add(n);
    }

    for (const name of names) {
      if (coreNames.has(name)) {
        skippedCorePlugins.push(name);
        warnings.push(`已跳过核心插件「${name}」（禁止卸载）`);
        continue;
      }
      const baseEntry = rec.manifest.plugins.find((p) => p.name === name);
      let targetEnabled = baseEntry ? baseEntry.enabled : true;
      if (targetProf?.enable_plugins.includes(name)) targetEnabled = true;
      if (targetProf?.disable_plugins.includes(name)) targetEnabled = false;

      const plugin = state.plugins.find((p) => p.name === name);
      if (!plugin) {
        warnings.push(`插件「${name}」尚未安装，已跳过`);
        continue;
      }
      if (targetEnabled && !plugin.loaded) {
        plugin.loaded = true;
        plugin.state = "Active";
        loadedPlugins.push(name);
      } else if (!targetEnabled && plugin.loaded) {
        plugin.loaded = false;
        plugin.state = "Unloaded";
        unloadedPlugins.push(name);
      }
    }

    rec.active_profile = targetProfKey;
    rec.updated_at = new Date().toISOString();

    return {
      bundle_id: rec.manifest.id,
      active_profile: targetProfKey,
      loaded_plugins: loadedPlugins,
      unloaded_plugins: unloadedPlugins,
      skipped_core_plugins: skippedCorePlugins,
      warnings,
    };
  },

  listRuntimeConfigs: async (): Promise<RuntimeView[]> => {
    if (state.runtimeConfigs.length === 0) {
      state.runtimeConfigs = state.runtimes
        .filter((rt) => rt.online || Boolean(rt.binary_path))
        .map((rt) => ({
          runtime_id: rt.id,
          display_name: rt.display_name,
          adapter_id: rt.id,
          enabled: true,
          status: !rt.online ? "offline" : !rt.authenticated ? "need_login" : "ready",
          binary_path: rt.binary_path,
          default_model: rt.models.find((m) => m.is_default)?.id ?? rt.models[0]?.id ?? null,
          default_reasoning_effort:
            rt.models.find((m) => m.is_default)?.default_reasoning_effort ?? null,
          env: {},
          extra_args: [],
          last_scanned_at: new Date().toISOString(),
          scan: rt,
        }));
    }
    const activeRuntimeIds = new Set(
      state.plugins
        .filter((p) => p.category === "runtime_adapter" && p.loaded && p.state === "Active")
        .map((p) => p.attributes?.runtime)
        .filter(Boolean)
    );
    return state.runtimeConfigs.filter(
      (rt) =>
        activeRuntimeIds.has(rt.adapter_id) &&
        (rt.scan?.online || Boolean(rt.scan?.binary_path))
    );
  },

  scanRuntime: async (runtimeId: string): Promise<RuntimeView> => {
    const list = await mockBackend.listRuntimeConfigs();
    return list.find((r) => r.runtime_id === runtimeId) ?? list[0];
  },

  scanLocalRuntimes: async (): Promise<RuntimeView[]> => mockBackend.listRuntimeConfigs(),

  saveRuntimeConfig: async (input: RuntimeConfigInput): Promise<RuntimeView> => {
    const list = await mockBackend.listRuntimeConfigs();
    const idx = list.findIndex((r) => r.runtime_id === input.runtime_id);
    if (idx >= 0) {
      const updated: RuntimeView = {
        ...list[idx],
        display_name: input.display_name || list[idx].display_name,
        enabled: input.enabled,
        binary_path: input.binary_path ?? null,
        default_model: input.default_model ?? null,
        default_reasoning_effort: input.default_reasoning_effort ?? null,
        env: input.env,
        extra_args: input.extra_args,
        status: !input.enabled
          ? "disabled"
          : !list[idx].scan?.online
            ? "offline"
            : !list[idx].scan?.authenticated
              ? "need_login"
              : "ready",
      };
      state.runtimeConfigs[idx] = updated;
      return updated;
    }
    throw new Error(`Unknown runtime ${input.runtime_id}`);
  },

  updateWorkspaceConfig: async (input: WorkspaceConfigInput): Promise<WorkspaceRecord> => {
    const idx = state.workspaces.findIndex((w) => w.id === input.workspace_id);
    if (idx < 0) throw new Error(`Workspace not found: ${input.workspace_id}`);
    const updated: WorkspaceRecord = {
      ...state.workspaces[idx],
      name: input.name,
      default_model: null,
      default_reasoning_effort: null,
      max_concurrency: input.max_concurrency,
      skills: input.skills,
      mcps: input.mcps,
      hooks: input.hooks,
      cli_tools: input.cli_tools,
      env: input.env,
    };
    state.workspaces[idx] = updated;
    return updated;
  },

  listAgents: async (): Promise<AgentProfile[]> => [...state.agents],

  saveAgent: async (input: AgentProfileInput): Promise<AgentProfile> => {
    const now = new Date().toISOString();
    const existing = state.agents.find((a) => a.id === input.id);
    // 仅清理空命令的无效 Hook，保留内置功能 Hook（含审计遥测）与自定义命令 Hook
    const hooks = (input.hooks ?? []).filter(
      (h) => h.id.trim() && h.command.trim()
    );
    const rec: AgentProfile = {
      ...input,
      hooks,
      source: existing?.source ?? "custom",
      created_at: existing?.created_at ?? now,
      updated_at: now,
    };
    state.agents = [rec, ...state.agents.filter((a) => a.id !== input.id)];
    return rec;
  },

  deleteAgent: async (id: string): Promise<void> => {
    state.agents = state.agents.filter((a) => a.id !== id);
  },

  resetBuiltinAgent: async (id: string): Promise<AgentProfile> => {
    const found = state.agents.find((a) => a.id === id);
    if (!found) throw new Error(`Agent not found: ${id}`);
    return found;
  },

  previewMergedAgentConfig: async (
    workspaceId: string,
    agentId: string
  ): Promise<MergedConfigPreview> => {
    const ws = state.workspaces.find((w) => w.id === workspaceId);
    const agent = state.agents.find((a) => a.id === agentId);
    return {
      runtime: agent?.runtime_id ?? "claude-code",
      model: agent?.model_id ?? null,
      reasoning_effort: agent?.reasoning_effort ?? null,
      agent: agentId,
      skills: Array.from(new Set([...(ws?.skills ?? []), ...(agent?.skills ?? [])])),
      hooks: Array.from(
        new Set([
          "zf-hook-pre-tool",
          "zf-hook-session-start",
          "zf-hook-post-tool",
          ...(ws?.hooks ?? []),
        ])
      ),
      custom_hooks:
        agent?.hooks.filter(
          (h) => h.kind === "command" && h.id.trim() && h.command.trim()
        ) ?? [],
      mcp: Array.from(new Set(["zeroflow-ui", ...(ws?.mcps ?? []), ...(agent?.mcps ?? [])])),
      cli: Array.from(new Set(["zf", ...(ws?.cli_tools ?? []), ...(agent?.cli_tools ?? [])])),
      env: { ...(ws?.env ?? {}), ...(agent?.env ?? {}) },
      disallowed_tools: ["AskUserQuestion", "ask_user"],
      tools_policy: agent?.tools_policy ?? {
        allow_shell: true,
        allow_file_write: true,
        disallowed_tools: [],
      },
    };
  },

  listSharedSkills: async (): Promise<SharedSkill[]> => [...state.sharedSkills],

  importSkillFromPath: async (sourcePath: string): Promise<SharedSkill> => {
    const now = new Date().toISOString();
    const seg = sourcePath.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "imported-skill";
    const id = seg.replace(/\.md$/i, "");
    const rec: SharedSkill = {
      id,
      name: id,
      description: `导入自 ${sourcePath}`,
      source: "zeroflow",
      source_path: `~/.zeroflow/skills/${id}/SKILL.md`,
      content_md: `# ${id}\n\n导入自 ${sourcePath}`,
      tags: ["zeroflow"],
      enabled: true,
      created_at: now,
      updated_at: now,
    };
    state.sharedSkills = [rec, ...state.sharedSkills.filter((s) => s.id !== id)];
    return rec;
  },

  deleteSharedSkill: async (id: string): Promise<void> => {
    state.sharedSkills = state.sharedSkills.filter((s) => s.id !== id);
  },

  scanLocalSkills: async (): Promise<SharedSkill[]> => [...state.sharedSkills],

  listSharedMcps: async (): Promise<SharedMcpServer[]> => [...state.sharedMcps],

  saveSharedMcp: async (input: SharedMcpInput): Promise<SharedMcpServer> => {
    const now = new Date().toISOString();
    const existing = state.sharedMcps.find((m) => m.id === input.id);
    const rec: SharedMcpServer = {
      ...input,
      source: existing?.source ?? "custom",
      created_at: existing?.created_at ?? now,
      updated_at: now,
    };
    state.sharedMcps = [rec, ...state.sharedMcps.filter((m) => m.id !== input.id)];
    return rec;
  },

  deleteSharedMcp: async (id: string): Promise<void> => {
    state.sharedMcps = state.sharedMcps.filter((m) => m.id !== id);
  },

  scanLocalMcps: async (): Promise<SharedMcpServer[]> => [...state.sharedMcps],

  hostInfo: async (): Promise<HostInfo> => ({
    hostname: "preview-host",
    username: "developer",
    os: SAMPLE_OS,
    arch: isMacOS(SAMPLE_OS) ? "aarch64" : "x86_64",
    home_dir: SAMPLE_HOME,
    zeroflow_home: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow`,
    zf_version: "0.1.0",
    path_sep: SAMPLE_SEP,
  }),

  getWindowContext: async (): Promise<WindowContext> => {
    const host: HostInfo = {
      hostname: "preview-host",
      username: "developer",
      os: SAMPLE_OS,
      arch: isMacOS(SAMPLE_OS) ? "aarch64" : "x86_64",
      home_dir: SAMPLE_HOME,
      zeroflow_home: `${SAMPLE_HOME}${SAMPLE_SEP}.zeroflow`,
      zf_version: "0.1.0",
      path_sep: SAMPLE_SEP,
    };
    return {
      mode: "local",
      window_label: "main",
      target: null,
      status: {
        phase: "connected",
        message: "本地预览模式",
        checked_paths: [],
        host_info: host,
        logs: [],
      },
      host_info: host,
    };
  },

  fsListDir: async (
    path?: string,
    includeFiles = false,
    _showHidden = false
  ): Promise<FsDirListing> => {
    const cur = path?.trim() || "/home/developer";
    return {
      path: cur,
      parent: cur === "/" ? null : "/home",
      home_dir: "/home/developer",
      path_sep: "/",
      entries: [
        {
          name: "projects",
          path: `${cur.replace(/\/$/, "")}/projects`,
          is_dir: true,
          is_symlink: false,
          size_bytes: 0,
          is_git_repo: false,
          has_skill_md: false,
        },
        {
          name: "zeroflow",
          path: `${cur.replace(/\/$/, "")}/zeroflow`,
          is_dir: true,
          is_symlink: false,
          size_bytes: 0,
          is_git_repo: true,
          has_skill_md: false,
        },
        ...(includeFiles
          ? [
              {
                name: "claude",
                path: `${cur.replace(/\/$/, "")}/claude`,
                is_dir: false,
                is_symlink: false,
                size_bytes: 2048,
                is_git_repo: false,
                has_skill_md: false,
              },
            ]
          : []),
      ],
    };
  },

  remoteListTargets: async (): Promise<RemoteInventory> => ({
    saved_profiles: [],
    ssh_config_hosts: [
      {
        alias: "dev-linux",
        hostname: "10.0.0.42",
        user: "ubuntu",
        port: 22,
        identity_file: "~/.ssh/id_ed25519",
        proxy_jump: null,
        source_file: "~/.ssh/config",
      },
    ],
    wsl_distros: [
      { name: "Arch", state: "Running", version: 2, is_default: true },
      { name: "Ubuntu-24.04", state: "Stopped", version: 2, is_default: false },
    ],
    wsl_supported: true,
    open_windows: [],
    local_remote_bins_dir: "~/.zeroflow/remote-bins",
  }),

  remoteSaveProfile: async (input: RemoteProfileInput): Promise<RemoteProfile> => {
    const now = new Date().toISOString();
    return {
      ...input,
      id: input.id || `${input.kind}:${input.name}`,
      created_at: now,
      updated_at: now,
    };
  },

  remoteDeleteProfile: async (_id: string): Promise<void> => {},

  remoteOpenWindow: async (
    target: RemoteTarget,
    _forceNewWindow = false
  ): Promise<OpenRemoteWindow> => ({
    window_label: `remote-${target.kind}-preview`,
    target,
    status: {
      phase: "connected",
      message: "预览模式模拟已连接",
      checked_paths: [],
      logs: [],
    },
    reused_existing: false,
  }),

  remoteFocusWindow: async (_windowLabel: string): Promise<void> => {},

  remoteOpenLocalWindow: async (): Promise<string> => "main",

  remoteReconnect: async (): Promise<RemoteConnectionStatus> => ({
    phase: "connected",
    message: "预览模式模拟已重连",
    checked_paths: [],
    logs: [],
  }),

  remoteGetStatus: async (): Promise<RemoteConnectionStatus> => ({
    phase: "connected",
    message: "预览模式",
    checked_paths: [],
    logs: [],
  }),

  remoteTestConnection: async (target: RemoteTarget): Promise<RemoteProbeResult> => ({
    reachable: true,
    os: "linux",
    arch: "x86_64",
    hostname: target.label,
    username: target.ssh_user ?? target.wsl_user ?? "developer",
    home_dir: "/home/developer",
    zf_binary: "/home/developer/.zeroflow-server/bin/zf",
    zf_version: "0.1.0",
    zf_protocol: 1,
    local_deploy_candidate: null,
    message: `预览模式：模拟探测 ${target.label} 成功`,
    logs: [],
  }),

  listAllFlowsOverview: async (): Promise<FlowOverview[]> => {
    const wsList = await mockBackend.listWorkspaces();
    const aprs = await mockBackend.listApprovals();
    const out: FlowOverview[] = [];
    for (const ws of wsList) {
      const flows = await mockBackend.listFlows(ws.id);
      for (const flow of flows) {
        const detail = await mockBackend.getFlowDetail(ws.id, flow.flow_id);
        const workNodes = detail.nodes.filter((n) => n.kind !== "start" && n.kind !== "end");
        const pendingApprovals = aprs.filter(
          (a) => a.flow_id === flow.flow_id && a.status === "pending"
        ).length;
        const stages = workNodes
          .filter((n) => !n.parent_node_key)
          .map((n) => {
            const kids = workNodes.filter((c) => c.parent_node_key === n.node_key);
            return {
              node_key: n.node_key,
              title: n.title,
              kind: String(n.kind),
              is_dynamic: n.is_dynamic,
              status: n.status,
              child_total: kids.length,
              child_done: kids.filter((c) => c.status === "completed").length,
            };
          });
        out.push({
          workspace_id: ws.id,
          workspace_name: ws.name,
          workspace_root_path: ws.root_path,
          flow,
          total_nodes: workNodes.length,
          completed_nodes: workNodes.filter((n) => n.status === "completed").length,
          running_nodes: workNodes.filter((n) => n.status === "running").length,
          failed_nodes: workNodes.filter((n) => n.status === "failed").length,
          interrupted_nodes: workNodes.filter((n) => n.status === "interrupted" || n.status === "blocked").length,
          waiting_nodes: workNodes.filter((n) => n.status.includes("waiting")).length,
          dynamic_nodes: workNodes.filter((n) => n.is_dynamic).length,
          pending_approvals: pendingApprovals,
          orchestrator_busy: detail.orchestrator_busy,
          active_nodes: detail.active_nodes,
          stages,
        });
      }
    }
    return out;
  },

  previewEffectiveNodeConfig: async (
    input: EffectiveNodeConfigInput
  ): Promise<EffectiveNodeConfig> => {
    const explicitRuntime = input.node_runtime || input.workflow_runtime || null;
    const runtime = explicitRuntime || "跟随会话";
    const model = input.node_model || input.workflow_model || null;
    const effort = input.node_reasoning_effort || input.workflow_reasoning_effort || null;
    const skills = Array.from(
      new Set(["zf-core", ...(input.workflow_skills ?? []), ...(input.node_skills ?? [])])
    );
    const mcp = Array.from(
      new Set(["zeroflow-ui", ...(input.workflow_mcp ?? []), ...(input.node_mcp ?? [])])
    );
    const hooks = ["zf-hook-pre-tool", "zf-hook-session-start", "zf-hook-post-tool"];
    return {
      runtime,
      model,
      reasoning_effort: effort,
      agent: input.agent_ref ?? null,
      skills,
      mcp,
      hooks,
      prompt_brief: input.node_prompt_brief ?? null,
      provenance: [
        {
          field: "runtime",
          label: "运行时 Runtime",
          value: runtime,
          source_layer: input.node_runtime ? "node" : input.agent_ref ? "agent" : "session",
          source_detail: input.node_runtime ? "节点显式覆写" : "跟随会话",
        },
        {
          field: "model",
          label: "模型 Model",
          value: model ?? (explicitRuntime ? "Runtime CLI 默认" : "跟随会话"),
          source_layer: input.node_model ? "node" : input.agent_ref ? "agent" : explicitRuntime ? "runtime" : "session",
          source_detail: input.node_model ? "节点显式覆写" : "跟随会话",
        },
        {
          field: "skills",
          label: "启用 Skills",
          value: skills.join(", "),
          source_layer: (input.node_skills?.length ?? 0) > 0 ? "node" : "core",
          source_detail: "Core 必启 + 继承叠加",
        },
        {
          field: "mcp",
          label: "启用 MCP",
          value: mcp.join(", "),
          source_layer: (input.node_mcp?.length ?? 0) > 0 ? "node" : "core",
          source_detail: "Core 必启 + 继承叠加",
        },
      ],
    };
  },

  saveSharedSkill: async (input: SaveSharedSkillInput): Promise<SharedSkill> => {
    const now = new Date().toISOString();
    const rec: SharedSkill = {
      id: input.id.trim(),
      name: input.name.trim() || input.id.trim(),
      description: input.description ?? "",
      source: "zeroflow",
      source_path: `~/.zeroflow/skills/${input.id.trim()}/SKILL.md`,
      content_md: input.content_md,
      tags: input.tags && input.tags.length > 0 ? input.tags : ["zeroflow"],
      enabled: true,
      created_at: now,
      updated_at: now,
    };
    const existing = await mockBackend.listSharedSkills();
    const idx = existing.findIndex((s) => s.id === rec.id);
    if (idx >= 0) {
      existing[idx] = rec;
    } else {
      existing.unshift(rec);
    }
    return rec;
  },

  testSharedMcp: async (input: SharedMcpInput): Promise<McpTestResult> => ({
    ok: true,
    latency_ms: 42,
    server_name: input.name || input.id,
    server_version: "1.0.0",
    tools: [
      { name: `${input.id}_query`, description: "预览模式模拟探测到的工具" },
      { name: `${input.id}_execute`, description: "预览模式模拟执行工具" },
    ],
    message: "预览模式：MCP 握手模拟成功，探测到 2 个工具",
  }),

  updateNodeOverrides: async (input: NodeOverrideInput): Promise<NodeRecord> => {
    const updated = await mockBackend.updateNodeAgent(
      input.workspace_id,
      input.flow_id,
      input.node_key,
      input.agent_id ?? null
    );
    return {
      ...updated,
      runtime_id: input.runtime_id ?? updated.runtime_id,
      model_id: input.model_id ?? updated.model_id,
    };
  },

  applyGraphPatchTx: async (
    _workspaceId: string,
    flowId: string,
    patch: GraphPatchTx
  ): Promise<GraphPatchOutcome> => ({
    flow_id: flowId,
    scope_node_key: patch.scope_node_key ?? null,
    applied_ops: patch.ops.length,
    affected_nodes: patch.ops.map((op) =>
      op.op === "insert_node"
        ? op.id
        : op.op === "skip_node" || op.op === "rerun_node"
        ? op.node_key
        : op.target_key
    ),
  }),

  proposeGraphPatch: async (
    _workspaceId: string,
    flowId: string,
    nodeKey: string,
    reason: string,
    patch: GraphPatchTx
  ): Promise<ApprovalRecord> => ({
    approval_id: `apr-patch-${Date.now().toString(36).slice(-6)}`,
    flow_id: flowId,
    node_key: nodeKey,
    kind: "graph_patch",
    status: "pending",
    payload: {
      kind: "graph_patch",
      title: `运行期工作流图补丁审批 (${patch.ops.length} 项变更)`,
      reason,
      proposed_by: "human",
      patch,
    },
    verdict: null,
    resume_session_id: null,
    created_at: new Date().toISOString(),
    resolved_at: null,
  }),

  updateFlowResilience: async (
    workspaceId: string,
    flowId: string,
    _autonomyProfile: AutonomyProfile,
    _resilience: ResiliencePolicy
  ): Promise<FlowRecord> => {
    const flows = await mockBackend.listFlows(workspaceId);
    const found = flows.find((f) => f.flow_id === flowId) ?? flows[0];
    return found;
  },

  listWatchdogHealth: async (): Promise<WatchdogHealthItem[]> => [
    {
      workspace_id: "ws-demo",
      workspace_name: "ZeroFlow Core",
      flow_id: "20261205-001",
      workflow_name: "全栈特性端到端交付流",
      node_key: "dev-tasks/auth-token",
      node_title: "认证令牌与租约模块",
      runtime_id: "codex",
      model_id: "gpt-5-codex",
      status: "running",
      elapsed_secs: 48,
      attempts: 1,
      rework_count: 0,
      autonomy_profile: "standard",
    },
  ],

  getMetricsSummary: async (flowId: string | null): Promise<FlowMetricsSummary> => {
    if (flowId === "20261205-002") {
      return {
        scope_flow_id: flowId,
        total_runs: 6,
        completed_runs: 5,
        failed_runs: 1,
        first_pass_rate: 83.3,
        total_duration_ms: 214000,
        avg_node_duration_ms: 35667,
        total_retries: 2,
        total_fallbacks: 0,
        total_reworks: 1,
        total_input_tokens: 94200,
        total_output_tokens: 31800,
        total_estimated_cost_usd: 0.742,
        by_runtime: [
          {
            runtime_id: "claude-code",
            model_id: "claude-sonnet-4-6",
            runs: 4,
            failures: 0,
            total_duration_ms: 142000,
            total_tokens: 82000,
            estimated_cost_usd: 0.49,
          },
          {
            runtime_id: "codex",
            model_id: "gpt-5-codex",
            runs: 2,
            failures: 1,
            total_duration_ms: 72000,
            total_tokens: 44000,
            estimated_cost_usd: 0.252,
          },
        ],
        by_node: [
          {
            node_key: "fix-cycle/patch",
            runs: 2,
            failures: 1,
            avg_duration_ms: 49500,
            total_retries: 1,
            estimated_cost_usd: 0.31,
          },
          {
            node_key: "repro",
            runs: 2,
            failures: 0,
            avg_duration_ms: 38200,
            total_retries: 1,
            estimated_cost_usd: 0.24,
          },
          {
            node_key: "fix-cycle/self-review",
            runs: 2,
            failures: 0,
            avg_duration_ms: 19300,
            total_retries: 0,
            estimated_cost_usd: 0.192,
          },
        ],
        recent: [],
      };
    }
    return {
      scope_flow_id: flowId,
      total_runs: flowId ? 9 : 24,
      completed_runs: flowId ? 9 : 22,
      failed_runs: flowId ? 0 : 2,
      first_pass_rate: flowId ? 96.4 : 91.7,
      total_duration_ms: flowId ? 318000 : 948000,
      avg_node_duration_ms: flowId ? 35333 : 39500,
      total_retries: flowId ? 1 : 3,
      total_fallbacks: flowId ? 0 : 1,
      total_reworks: flowId ? 1 : 2,
      total_input_tokens: flowId ? 128400 : 384200,
      total_output_tokens: flowId ? 42600 : 121400,
      total_estimated_cost_usd: flowId ? 0.96 : 2.842,
      by_runtime: [
        {
          runtime_id: "claude-code",
          model_id: "claude-sonnet-4-6",
          runs: flowId ? 5 : 14,
          failures: 0,
          total_duration_ms: 520000,
          total_tokens: 285000,
          estimated_cost_usd: 1.64,
        },
        {
          runtime_id: "codex",
          model_id: "gpt-5-codex",
          runs: flowId ? 4 : 10,
          failures: flowId ? 0 : 2,
          total_duration_ms: 428000,
          total_tokens: 220600,
          estimated_cost_usd: 1.202,
        },
      ],
      by_node: [
        {
          node_key: "dev-tasks/auth-token",
          runs: 4,
          failures: 1,
          avg_duration_ms: 68400,
          total_retries: 2,
          estimated_cost_usd: 0.72,
        },
        {
          node_key: "dev-tasks/token-layer",
          runs: 5,
          failures: 0,
          avg_duration_ms: 52100,
          total_retries: 0,
          estimated_cost_usd: 0.56,
        },
        {
          node_key: "design",
          runs: 6,
          failures: 0,
          avg_duration_ms: 41800,
          total_retries: 1,
          estimated_cost_usd: 0.49,
        },
        {
          node_key: "clarify",
          runs: 6,
          failures: 0,
          avg_duration_ms: 24500,
          total_retries: 0,
          estimated_cost_usd: 0.28,
        },
      ],
      recent: [],
    };
  },

  getUsageSummary: async (query: UsageSummaryQuery): Promise<UsageSummaryPayload> =>
    buildMockUsageSummary(query),

  getUsageStatus: async (): Promise<UsageStatusPayload> => buildMockUsageStatus(),

  triggerUsageScan: async (
    _runtimeId: string | null,
    _fullRebuild = false
  ): Promise<UsageStatusPayload> => {
    mockUsageLastScanAtMs = Date.now();
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://usage-updated", payload: {} },
        })
      );
    }
    return buildMockUsageStatus();
  },

  saveUsageSettings: async (settings: UsageSettings): Promise<UsageStatusPayload> => {
    mockUsageSettings = {
      scan_local_logs: Boolean(settings.scan_local_logs),
      disabled_runtimes: [...settings.disabled_runtimes],
      custom_paths: Object.fromEntries(
        Object.entries(settings.custom_paths ?? {}).map(([k, v]) => [k, [...v]])
      ),
    };
    mockUsageLastScanAtMs = Date.now();
    if (typeof window !== "undefined") {
      window.dispatchEvent(
        new CustomEvent("zf:mock-event", {
          detail: { event: "zeroflow://usage-updated", payload: {} },
        })
      );
    }
    return buildMockUsageStatus();
  },

  exportUsageData: async (format: ExportFormat, query: UsageSummaryQuery): Promise<string> =>
    buildMockUsageExport(format, query),

  getFleetAudit: async (params?: {
    workspaceId?: string | null;
    workflowId?: string | null;
    modelId?: string | null;
    templateVersion?: string | null;
    category?: string | null;
  }): Promise<FleetAuditBundle> => {
    const allIncidents: FleetAuditBundle["recent_incidents"] = [
      {
        incident_id: "inc-demo-01",
        flow_id: "flow-demo-01",
        workspace_id: params?.workspaceId ?? "ws-demo",
        workflow_id: "superpowers",
        node_key: "brainstorm",
        artifact_key: "brainstorm.design-spec",
        artifact_version: 1,
        category: "human_correction",
        code: "review_blocker",
        severity: "high",
        summary: "Blocker: 缺少回滚策略与边界失败场景说明",
        evidence_json: { file_path: "design/spec.md", line_start: 28 },
        model_id: "claude-sonnet-4",
        template_version: "a91f3c2d88e1",
        created_at: new Date(Date.now() - 3600_000).toISOString(),
      },
      {
        incident_id: "inc-demo-02",
        flow_id: "flow-demo-01",
        workspace_id: params?.workspaceId ?? "ws-demo",
        workflow_id: "superpowers",
        node_key: "intake",
        category: "harness_violation",
        code: "shell_mode_denied",
        severity: "medium",
        summary: "只读分诊节点试图执行写入命令，已被物理锁拦截",
        evidence_json: { tool_name: "Bash" },
        model_id: "gpt-5-codex",
        template_version: "a91f3c2d88e1",
        created_at: new Date(Date.now() - 7200_000).toISOString(),
      },
      {
        incident_id: "inc-demo-03",
        flow_id: "flow-demo-02",
        workspace_id: params?.workspaceId ?? "ws-demo",
        workflow_id: "research-synthesis",
        node_key: "evidence-gather",
        category: "protocol_mistake",
        code: "finish_gate_failed",
        severity: "medium",
        summary: "sources-index 缺少必填字段 findings，L1 Schema 门禁已阻断",
        evidence_json: { missing_fields: ["findings"] },
        model_id: "claude-sonnet-4",
        template_version: "b4029e7a11c3",
        created_at: new Date(Date.now() - 10800_000).toISOString(),
      },
    ];
    const filtered = allIncidents.filter((i) =>
      (!params?.category || i.category === params.category) &&
      (!params?.workflowId || i.workflow_id === params.workflowId) &&
      (!params?.modelId || i.model_id === params.modelId)
    );
    return {
      report: {
        flows_count: 2,
        nodes_total: 14,
        node_first_pass_rate: 0.857,
        artifacts_total: 9,
        artifact_first_pass_rate: 0.778,
        avg_artifact_versions: 1.33,
        total_incidents: filtered.length,
        top_incidents: [
          { category: "human_correction", code: "review_blocker", count: 1 },
          { category: "harness_violation", code: "shell_mode_denied", count: 1 },
          { category: "protocol_mistake", code: "finish_gate_failed", count: 1 },
        ],
        by_model: [
          { key: "claude-sonnet-4", incidents_count: 2, artifact_versions_count: 7, avg_revisions: 1.4 },
          { key: "gpt-5-codex", incidents_count: 1, artifact_versions_count: 5, avg_revisions: 1.25 },
        ],
        by_template_version: [
          { key: "a91f3c2d88e1", incidents_count: 2, artifact_versions_count: 8, avg_revisions: 1.33 },
          { key: "b4029e7a11c3", incidents_count: 1, artifact_versions_count: 4, avg_revisions: 1.33 },
        ],
        active_overlays_count: 2,
        ineffective_overlays_count: 1,
      },
      recent_incidents: filtered,
      overlays: [
        {
          overlay_id: "ov-demo-hook-01",
          proposal_id: "rsi-demo-01",
          target_kind: "hook_rule",
          target_ref: "active.json",
          version: 1,
          content_blob_hash: "8f4b21d90e3c",
          status: "active",
          injected_count: 14,
          activated_at: new Date(Date.now() - 86400_000).toISOString(),
          updated_at: new Date(Date.now() - 3600_000).toISOString(),
        },
        {
          overlay_id: "ov-demo-prompt-02",
          proposal_id: "rsi-demo-02",
          target_kind: "prompt",
          target_ref: "notify/finish_nudge.md.j2",
          version: 2,
          content_blob_hash: "3c11d9e57ab2",
          status: "active",
          injected_count: 9,
          activated_at: new Date(Date.now() - 43200_000).toISOString(),
          updated_at: new Date(Date.now() - 1800_000).toISOString(),
        },
        {
          overlay_id: "ov-demo-pb-03",
          proposal_id: "rsi-demo-03",
          target_kind: "memory_playbook",
          target_ref: "intake",
          version: 1,
          content_blob_hash: "7a02e1f49c5d",
          status: "ineffective",
          injected_count: 22,
          activated_at: new Date(Date.now() - 172800_000).toISOString(),
          updated_at: new Date(Date.now() - 7200_000).toISOString(),
        },
      ],
    };
  },

  listEvalCases: async (_workflowId?: string | null): Promise<EvalCaseRecord[]> => [
    {
      case_id: "eval-demo-01",
      source_incident_id: "inc-demo-02",
      workflow_id: "superpowers",
      node_id: "intake",
      title: "[shell_mode_denied] 拦截只读分诊越权写入",
      input_blob_hash: "1a2b3c4d5e6f",
      assertions: { kind: "hook_pre_tool", expect_decision: "deny" },
      active: true,
      created_at: new Date(Date.now() - 86400_000).toISOString(),
    },
    {
      case_id: "eval-demo-02",
      source_artifact_key: "brainstorm.design-spec",
      workflow_id: "superpowers",
      node_id: "brainstorm",
      title: "交付件 brainstorm.design-spec (v1 -> v2) 质量基准",
      input_blob_hash: "2b3c4d5e6f7a",
      expected_blob_hash: "3c4d5e6f7a8b",
      assertions: { kind: "artifact_quality", required_headings: ["目标", "回滚"] },
      active: true,
      created_at: new Date(Date.now() - 43200_000).toISOString(),
    },
  ],

  runEvalSuite: async (params?: {
    workspaceId?: string | null;
    workflowId?: string | null;
    candidateOverlayId?: string | null;
  }): Promise<EvalSuiteReport> => {
    const hasCandidate = Boolean(params?.candidateOverlayId);
    return {
      total_cases: 2,
      baseline_passed: 1,
      candidate_passed: hasCandidate ? 2 : 1,
      fixed_cases: hasCandidate ? ["eval-demo-01"] : [],
      regressed_cases: [],
      candidate_overlay_id: params?.candidateOverlayId ?? null,
      cases: [
        {
          case_id: "eval-demo-01",
          title: "[shell_mode_denied] 拦截只读分诊越权写入",
          baseline_passed: false,
          candidate_passed: hasCandidate,
          detail: hasCandidate ? "baseline=false candidate=true" : "baseline=false candidate=false",
        },
        {
          case_id: "eval-demo-02",
          title: "交付件 brainstorm.design-spec (v1 -> v2) 质量基准",
          baseline_passed: true,
          candidate_passed: true,
          detail: "baseline=true candidate=true",
        },
      ],
    };
  },

  listPromptTemplates: async (): Promise<PromptTemplateItem[]> => {
    if (!mockPromptTemplatesState) {
      const specs: Array<[string, string, string]> = [
        ["NodeContract", "system/node_contract.md.j2", "<zeroflow_node_contract>\n节点：{{ node_key }}\n</zeroflow_node_contract>"],
        ["OrchestratorContract", "system/orchestrator_contract.md.j2", "<zeroflow_orchestrator>\n范围：{{ scope_desc }}\n</zeroflow_orchestrator>"],
        ["SkillsNav", "system/skills_nav.md.j2", "<zeroflow_skills>\n{% for s in skills %}- {{ s.id }}\n{% endfor %}</zeroflow_skills>"],
        ["TaskTurn", "dispatch/task_turn.md.j2", "执行节点 {{ node_key }}：{{ focus }}"],
        ["OrchestratorWake", "dispatch/orchestrator_wake.md.j2", "唤醒编排：{{ reason }}"],
        ["NodeEvent", "notify/node_event.md.j2", "节点事件 {{ node_key }} -> {{ status }}"],
        ["FinishNudge", "notify/finish_nudge.md.j2", "节点 {{ node_key }} 请立即收口 ({{ nudge_count }}/{{ max_nudges }})"],
        ["SessionResume", "recovery/session_resume.md.j2", "恢复会话 {{ node_key }}"],
        ["PreCompact", "recovery/pre_compact.md.j2", "压缩前锚点 {{ checkpoint_id }}"],
        ["CrossRuntimeHandoff", "handoff/cross_runtime.md.j2", "跨运行时交接 {{ flow_id }}"],
        ["HookAdvisories", "cli/hook_advisories.md.j2", "实时提醒 {{ advice }}"],
        ["BotSystemPrompt", "bot/system_prompt.md.j2", "你运行在 ZeroFlow Bot 底座上。\n- Bot ID: `{{ bot_id }}`\n- 显示名称: `{{ bot_name }}`\n- 当前会话作用域: `{{ session_scope }}`"],
        ["BotRoomContext", "bot/room_context.md.j2", "你正在协作群聊「{{ room_name }}」中参与讨论。\n{% for m in members %}- [{{ m.kind_label }}] {{ m.display_name }}\n{% endfor %}"],
        ["BotHeartbeat", "bot/heartbeat.md.j2", "请执行一次轻量周期自检。\n静默标记: `{{ silence_token }}`\n当前未闭环行动项（共 {{ active_actions_total }} 项）"],
        ["BotEventTrigger", "bot/event_trigger.md.j2", "{% if action_prompt %}{{ action_prompt }}{% else %}请评估该事件并判断是否有需要跟进或提醒用户的事项。{% endif %}\n- event: `{{ event_name }}`\n- trigger_id: `{{ trigger_id }}`"],
      ];
      mockPromptTemplatesState = specs.map(([key, rel, src]) => ({
        key,
        rel_path: rel,
        source: key === "FinishNudge" ? "evolution_overlay" : "builtin",
        template_version: key === "FinishNudge" ? "e7d21c90ab11" : "4f8a0c12d390",
        active_content:
          key === "FinishNudge"
            ? "[EVOLVED] 节点 {{ node_key }} 请完成验证后执行 zf finish ({{ nudge_count }}/{{ max_nudges }})"
            : src,
        builtin_content: src,
        has_user_override: false,
        has_evolution_override: key === "FinishNudge",
      }));
    }
    return mockPromptTemplatesState.map((item) => ({ ...item }));
  },

  savePromptTemplateOverride: async (relPath: string, content: string): Promise<PromptTemplateItem> => {
    if (content.includes("{% if") && !content.includes("{% endif %}")) {
      throw new Error("模板语法校验失败：存在未闭合的 {% if %} 标签");
    }
    const list = await mockBackend.listPromptTemplates();
    const target = list.find((t) => t.rel_path === relPath);
    if (!target) throw new Error(`未知模板：${relPath}`);
    const next: PromptTemplateItem = {
      ...target,
      source: target.has_evolution_override ? "evolution_overlay" : "user_override",
      active_content: target.has_evolution_override ? target.active_content : content,
      has_user_override: true,
      template_version: "u9f1e2c3b4a5",
    };
    mockPromptTemplatesState = list.map((t) => (t.rel_path === relPath ? next : t));
    return next;
  },

  resetPromptTemplateOverride: async (relPath: string): Promise<PromptTemplateItem> => {
    const list = await mockBackend.listPromptTemplates();
    const target = list.find((t) => t.rel_path === relPath);
    if (!target) throw new Error(`未知模板：${relPath}`);
    const next: PromptTemplateItem = {
      ...target,
      source: target.has_evolution_override ? "evolution_overlay" : "builtin",
      active_content: target.has_evolution_override ? target.active_content : target.builtin_content,
      has_user_override: false,
      template_version: target.has_evolution_override ? target.template_version : "4f8a0c12d390",
    };
    mockPromptTemplatesState = list.map((t) => (t.rel_path === relPath ? next : t));
    return next;
  },

  listRsiProposals: async (_params?: {
    flowId?: string | null;
    status?: string | null;
    limit?: number | null;
  }): Promise<RsiProposalRecord[]> => {
    if (!mockRsiProposalsState) {
      mockRsiProposalsState = [
        {
          proposal_id: "rsi-demo-01",
          flow_id: "flow-demo-01",
          workflow_id: "superpowers",
          dimension: "stumbles_and_hooks",
          patch_target: "hook_rule",
          target_ref: "active.json",
          root_cause: "missing_guardrail",
          title: "阻止只读分诊节点执行写入命令",
          diagnosis: "intake 出现 shell_mode_denied 拦截",
          proposed_patch: '{"extra_denied_shell_substrings":["rm -rf"]}',
          expected_gain: "减少越权试探",
          evidence_citations: ["incident:inc-demo-02"],
          critic_verdict: "pass",
          eval_status: "verified",
          status: "verified",
          created_at: new Date(Date.now() - 3600_000).toISOString(),
          updated_at: new Date(Date.now() - 3600_000).toISOString(),
        },
        {
          proposal_id: "rsi-demo-02",
          flow_id: "flow-demo-01",
          workflow_id: "superpowers",
          dimension: "context_efficiency",
          patch_target: "prompt",
          target_ref: "notify/finish_nudge.md.j2",
          root_cause: "under_specified_prompt",
          title: "强化收口命令提醒",
          diagnosis: "节点完成未及时调 zf finish",
          proposed_patch: "[EVOLVED] 请执行 zf finish",
          expected_gain: "降低未收口退出",
          evidence_citations: ["event:1"],
          critic_verdict: "pass",
          eval_status: "verified",
          status: "applied",
          created_at: new Date(Date.now() - 7200_000).toISOString(),
          updated_at: new Date(Date.now() - 1800_000).toISOString(),
        },
      ];
    }
    return mockRsiProposalsState.map((p) => ({ ...p }));
  },

  transitionRsiProposal: async (params: {
    workspaceId?: string | null;
    proposalId: string;
    action: "approve" | "reject" | "apply" | "rollback";
    reason?: string | null;
  }): Promise<RsiProposalRecord> => {
    const list = await mockBackend.listRsiProposals();
    const target = list.find((p) => p.proposal_id === params.proposalId);
    if (!target) throw new Error(`未找到提案 ${params.proposalId}`);
    const nextStatus =
      params.action === "approve"
        ? "approved"
        : params.action === "reject"
        ? "rejected"
        : params.action === "apply"
        ? "applied"
        : "rolled_back";
    const updated = { ...target, status: nextStatus, updated_at: new Date().toISOString() };
    mockRsiProposalsState = list.map((p) => (p.proposal_id === updated.proposal_id ? updated : p));
    return updated;
  },

  exportEvalFromIncident: async (params: {
    workspaceId?: string | null;
    incidentId: string;
  }): Promise<EvalCaseRecord> => ({
    case_id: `eval-from-${params.incidentId}`,
    source_incident_id: params.incidentId,
    workflow_id: "superpowers",
    node_id: "intake",
    title: `源自 ${params.incidentId} 的防回归用例`,
    input_blob_hash: "deadbeef1234",
    assertions: { kind: "forbid_incident_code" },
    active: true,
    created_at: new Date().toISOString(),
  }),

  replayFlow: async (params: {
    workspaceId?: string | null;
    flowId: string;
  }): Promise<FlowReplayReport> => ({
    flow_id: params.flowId,
    workflow_id: "superpowers",
    events_replayed: 18,
    verified_blobs: 6,
    missing_blobs: [],
    incidents_count: 1,
    final_status_expected: "running",
    final_status_replayed: "running",
    divergences: [],
    passed: true,
  }),

  getProjectHarnessConfig: async (workspaceId: string): Promise<Record<string, string>> => ({
    ...(mockProjectHarnessChecks[workspaceId] ?? {}),
  }),

  saveProjectHarnessConfig: async (
    workspaceId: string,
    checks: Record<string, string>
  ): Promise<Record<string, string>> => {
    const cleaned: Record<string, string> = {};
    for (const [k, v] of Object.entries(checks)) {
      const kk = k.trim();
      const vv = v.trim();
      if (kk && vv) cleaned[kk] = vv;
    }
    mockProjectHarnessChecks[workspaceId] = cleaned;
    return { ...cleaned };
  },

  listWorkspaceWorktrees: async (workspaceId: string): Promise<WorktreeInfo[]> =>
    mockWorktreeEntries.filter((e) => e.workspace_id === workspaceId).map(toWorktreeInfo),

  listAllWorktrees: async (
    workspaceId?: string | null,
    includeExternal = true
  ): Promise<WorktreeInfo[]> =>
    mockWorktreeEntries
      .filter((e) => {
        if (workspaceId && e.workspace_id !== workspaceId) return false;
        if (!includeExternal && !e.is_main && !e.is_zeroflow) return false;
        return true;
      })
      .map(toWorktreeInfo),

  listWorkspaceBranches: async (workspaceId: string): Promise<WorkspaceBranchSnapshot> => {
    const repo = ensureMockBranchRepo(workspaceId);
    const checkedOutMap = new Map<string, string>();
    for (const wt of mockWorktreeEntries) {
      if (wt.workspace_id === workspaceId && wt.exists && wt.branch) {
        checkedOutMap.set(wt.branch, wt.path);
      }
    }
    const localBranches: WorktreeBranchInfo[] = repo.local.map((b) => ({
      name: b.name,
      is_remote: false,
      is_current: b.name === repo.current_branch,
      checked_out_in_worktree: checkedOutMap.get(b.name) ?? null,
      oid: b.oid,
    }));
    const remoteBranches: WorktreeBranchInfo[] = repo.remote.map((b) => ({
      name: b.name,
      is_remote: true,
      is_current: false,
      checked_out_in_worktree: null,
      oid: b.oid,
    }));
    const currentHit = repo.local.find((b) => b.name === repo.current_branch);
    return {
      is_git_repo: repo.is_git_repo,
      current_branch: repo.current_branch,
      head_oid: currentHit?.oid ?? repo.local[0]?.oid ?? "00000000",
      is_detached: !repo.current_branch,
      default_base: repo.default_base,
      local_branches: localBranches,
      remote_branches: remoteBranches,
    };
  },

  switchWorkspaceBranch: async (
    workspaceId: string,
    branch: string,
    createNew = false
  ): Promise<{ branch: string }> => {
    const trimmed = branch.trim();
    if (!trimmed) throw new Error("分支名称不能为空");
    const repo = ensureMockBranchRepo(workspaceId);
    const usedElsewhere = mockWorktreeEntries.find(
      (e) => e.workspace_id === workspaceId && !e.is_main && e.exists && e.branch === trimmed
    );
    if (usedElsewhere) {
      throw new Error(`分支 ${trimmed} 已在工作树 ${usedElsewhere.path} 中检出`);
    }
    if (createNew) {
      if (repo.local.some((b) => b.name === trimmed)) {
        throw new Error(`本地分支 ${trimmed} 已存在`);
      }
      repo.local.push({ name: trimmed, oid: mockShortOid() });
    } else if (!repo.local.some((b) => b.name === trimmed)) {
      throw new Error(`本地分支 ${trimmed} 不存在`);
    }
    repo.current_branch = trimmed;
    const mainWt = mockWorktreeEntries.find((e) => e.workspace_id === workspaceId && e.is_main);
    if (mainWt) {
      mainWt.branch = trimmed;
    }
    emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
    return { branch: trimmed };
  },

  createWorktree: async (
    workspaceId: string,
    spec: WorktreeCreateSpec
  ): Promise<WorktreeCreateResult> => createMockWorktreeSync(workspaceId, spec),

  inspectWorktree: async (
    workspaceId: string,
    worktreePath: string
  ): Promise<WorktreeInspection> => {
    const entry = mockWorktreeEntries.find(
      (e) => e.workspace_id === workspaceId && e.path === worktreePath
    );
    const repo = ensureMockBranchRepo(workspaceId);
    const boundSessions = getBoundSessionsForPath(worktreePath);
    if (!entry) {
      // 回退从会话记录读取（目录可能已被外部移除）
      const flowHit = state.flows.find((f) => f.worktree_path === worktreePath);
      const branch = flowHit?.worktree_branch ?? "";
      return {
        workspace_id: workspaceId,
        path: worktreePath,
        branch,
        base_branch: flowHit?.worktree_base ?? repo.default_base,
        head_oid: "00000000",
        exists: false,
        branch_exists: Boolean(branch && repo.local.some((b) => b.name === branch)),
        is_main: false,
        is_zeroflow: true,
        uncommitted_count: 0,
        uncommitted_preview: [],
        ahead_commits: 0,
        unpushed_commits: 0,
        merged_into_base: true,
        has_conflict: false,
        bound_sessions: boundSessions,
        open_terminals_count: 0,
        at_stake: false,
      };
    }
    const atStake =
      entry.dirty_files_count > 0 ||
      (entry.ahead_commits > 0 && !entry.merged_into_base) ||
      entry.has_conflict;
    return {
      workspace_id: entry.workspace_id,
      path: entry.path,
      branch: entry.branch,
      base_branch: entry.base_branch,
      head_oid: entry.head_oid,
      exists: entry.exists,
      branch_exists: repo.local.some((b) => b.name === entry.branch),
      is_main: entry.is_main,
      is_zeroflow: entry.is_zeroflow,
      uncommitted_count: entry.dirty_files_count,
      uncommitted_preview: [...entry.dirty_preview],
      ahead_commits: entry.ahead_commits,
      unpushed_commits: entry.unpushed_commits,
      merged_into_base: entry.merged_into_base,
      has_conflict: entry.has_conflict,
      bound_sessions: boundSessions,
      open_terminals_count: entry.open_terminals_count,
      at_stake: atStake,
    };
  },

  removeWorktreeSafe: async (
    workspaceId: string,
    worktreePath: string,
    branchAction: WorktreeBranchAction,
    forceRemoveDir = false
  ): Promise<WorktreeRemoveResult> =>
    removeMockWorktreeSync(workspaceId, worktreePath, branchAction, forceRemoveDir),

  batchRemoveWorktrees: async (
    items: BatchWorktreeRemoveItem[]
  ): Promise<BatchWorktreeRemoveResult> => {
    let succeeded = 0;
    const failed: BatchWorktreeRemoveResult["failed"] = [];
    const preserved_branches: BatchWorktreeRemoveResult["preserved_branches"] = [];
    const saved_refs: BatchWorktreeRemoveResult["saved_refs"] = [];

    for (const item of items) {
      const hit = mockWorktreeEntries.find(
        (e) => e.workspace_id === item.workspace_id && e.path === item.worktree_path
      );
      const branchBefore = hit?.branch ?? "";
      try {
        const res = removeMockWorktreeSync(
          item.workspace_id,
          item.worktree_path,
          item.branch_action,
          item.force_remove_dir
        );
        succeeded += 1;
        if (res.branch_preserved && branchBefore) {
          preserved_branches.push({
            workspace_id: item.workspace_id,
            branch: branchBefore,
            worktree_path: item.worktree_path,
          });
        }
        if (res.saved_ref && res.recover_command && branchBefore) {
          saved_refs.push({
            branch: branchBefore,
            saved_ref: res.saved_ref,
            recover_command: res.recover_command,
          });
        }
      } catch (e) {
        failed.push({
          workspace_id: item.workspace_id,
          worktree_path: item.worktree_path,
          error: e instanceof Error ? e.message : String(e),
        });
      }
    }

    return { succeeded, failed, preserved_branches, saved_refs };
  },

  recreateSessionWorktree: async (
    workspaceId: string,
    flowId: string,
    mode: WorktreeRecreateMode
  ): Promise<FlowRecord> => {
    const flow = state.flows.find((f) => f.flow_id === flowId);
    if (!flow) throw new Error(`未找到会话：${flowId}`);

    if (mode === "fallback_main") {
      flow.worktree_path = null;
      flow.worktree_branch = null;
      flow.worktree_base = null;
      flow.worktree_state = null;
      flow.updated_at = new Date().toISOString();
      emitMockBackendEvent("zeroflow://flow-updated", { workspace_id: workspaceId, flow_id: flowId });
      emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
      return { ...flow };
    }

    // 移除旧的缺失占位条目
    if (flow.worktree_path) {
      mockWorktreeEntries = mockWorktreeEntries.filter((e) => e.path !== flow.worktree_path);
    }
    const created = createMockWorktreeSync(workspaceId, {
      base_ref: flow.worktree_base ?? null,
      branch_name: flow.worktree_branch ? `${flow.worktree_branch}-rebuilt` : null,
      hint_text: flow.session_title ?? flow.workflow_name,
      run_setup: true,
    });
    flow.worktree_path = created.worktree.path;
    flow.worktree_branch = created.worktree.branch;
    flow.worktree_base = created.worktree.base_branch ?? "main";
    flow.worktree_state = created.setup_started ? "preparing" : "ready";
    flow.updated_at = new Date().toISOString();
    emitMockBackendEvent("zeroflow://flow-updated", { workspace_id: workspaceId, flow_id: flowId });
    return { ...flow };
  },

  retryWorktreeSetup: async (
    workspaceId: string,
    worktreePath: string
  ): Promise<WorktreeSetupState> => {
    const ws = state.workspaces.find((w) => w.id === workspaceId);
    const cmd = ws?.worktree_config?.setup_command?.trim() || "pnpm install --frozen-lockfile";
    return runMockWorktreeSetupAsync(workspaceId, worktreePath, cmd, false);
  },

  getWorktreeSetupLog: async (worktreePath: string): Promise<WorktreeSetupState> => {
    const hit = mockSetupStates.get(worktreePath);
    if (hit) return { ...hit };
    const entry = mockWorktreeEntries.find((e) => e.path === worktreePath);
    const stateVal =
      entry?.setup_state === "preparing" ||
      entry?.setup_state === "ready" ||
      entry?.setup_state === "setup_failed"
        ? entry.setup_state
        : "idle";
    return {
      worktree_path: worktreePath,
      state: stateVal,
      command: null,
      log_tail: "",
      error: null,
      started_at_ms: null,
      finished_at_ms: null,
    };
  },

  getWorkspaceWorktreeConfig: async (workspaceId: string): Promise<WorkspaceWorktreeConfig> => {
    const ws = state.workspaces.find((w) => w.id === workspaceId);
    const cfg = ws?.worktree_config ?? defaultWorkspaceWorktreeConfig();
    return {
      ...cfg,
      shared_directories: [...cfg.shared_directories],
      copy_paths: [...cfg.copy_paths],
    };
  },

  saveWorkspaceWorktreeConfig: async (
    workspaceId: string,
    config: WorkspaceWorktreeConfig
  ): Promise<WorkspaceWorktreeConfig> => {
    const normalized: WorkspaceWorktreeConfig = {
      default_base_branch: config.default_base_branch?.trim() || null,
      branch_template: config.branch_template?.trim() || "zf/{slug}",
      shared_directories: config.shared_directories.map((s) => s.trim()).filter(Boolean),
      copy_paths: config.copy_paths.map((s) => s.trim()).filter(Boolean),
      setup_command: config.setup_command?.trim() || null,
      setup_timeout_secs: Math.max(30, Number(config.setup_timeout_secs) || 300),
    };
    const ws = state.workspaces.find((w) => w.id === workspaceId);
    if (ws) {
      ws.worktree_config = normalized;
    }
    return {
      ...normalized,
      shared_directories: [...normalized.shared_directories],
      copy_paths: [...normalized.copy_paths],
    };
  },

  getWorktreeGlobalSettings: async (): Promise<WorktreeGlobalSettings> => ({
    ...mockWorktreeGlobalSettings,
  }),

  saveWorktreeGlobalSettings: async (
    settings: WorktreeGlobalSettings
  ): Promise<WorktreeGlobalSettings> => {
    const cleanedRoot = settings.root_dir?.trim() || null;
    mockWorktreeGlobalSettings = {
      root_dir: cleanedRoot,
      effective_root_dir: cleanedRoot || MOCK_DEFAULT_WT_ROOT,
      show_external_worktrees: Boolean(settings.show_external_worktrees),
    };
    return { ...mockWorktreeGlobalSettings };
  },

  openPathInFileManager: async (_path: string): Promise<void> => {
    // 浏览器预览模式下无法直接拉起本地 Finder/资源管理器，返回成功供交互演示
  },

  mergeWorktree: async (
    workspaceId: string,
    worktreePath: string,
    targetBranch: string
  ): Promise<WorktreeMergeOutcome> => {
    const entry = mockWorktreeEntries.find(
      (e) => e.workspace_id === workspaceId && e.path === worktreePath
    );
    const sourceBranch = entry?.branch ?? "zf/demo";
    if (entry && entry.has_conflict) {
      return {
        merged: false,
        target_branch: targetBranch,
        source_branch: sourceBranch,
        conflict_files: ["apps/desktop/src/App.tsx"],
        message: `合并存在冲突，已安全回滚未修改 ${targetBranch}`,
      };
    }
    if (entry) {
      entry.merged_into_base = true;
      entry.ahead_commits = 0;
      entry.unpushed_commits = 0;
      entry.base_branch = targetBranch;
    }
    emitMockBackendEvent("zeroflow://worktree-updated", { workspace_id: workspaceId });
    return {
      merged: true,
      target_branch: targetBranch,
      source_branch: sourceBranch,
      conflict_files: [],
      message: `已将 ${sourceBranch} 合入 ${targetBranch}`,
    };
  },

  removeWorktree: async (
    workspaceId: string,
    worktreePath: string,
    force = false
  ): Promise<void> => {
    removeMockWorktreeSync(workspaceId, worktreePath, "delete_if_merged", force);
  },

  listNotificationChannels: async (): Promise<NotificationChannel[]> =>
    mockNotificationChannels.map((c) => ({ ...c })),

  saveNotificationChannel: async (
    input: NotificationChannelInput
  ): Promise<NotificationChannel> => {
    const now = new Date().toISOString();
    const id = input.id || `ch-${Date.now().toString(36).slice(-6)}`;
    const existingIdx = mockNotificationChannels.findIndex((c) => c.id === id);
    const rec: NotificationChannel = {
      id,
      name: input.name,
      kind: "im_channel",
      channel_account_id: input.channel_account_id,
      target_id: input.target_id,
      target_label: input.target_label ?? null,
      webhook_url: "",
      secret: null,
      enabled: input.enabled,
      events: input.events,
      created_at: existingIdx >= 0 ? mockNotificationChannels[existingIdx].created_at : now,
      updated_at: now,
    };
    if (existingIdx >= 0) mockNotificationChannels[existingIdx] = rec;
    else mockNotificationChannels.unshift(rec);
    return { ...rec };
  },

  deleteNotificationChannel: async (id: string): Promise<void> => {
    const idx = mockNotificationChannels.findIndex((c) => c.id === id);
    if (idx >= 0) mockNotificationChannels.splice(idx, 1);
  },

  testNotificationChannel: async (id: string): Promise<NotificationTestResult> => {
    const hit = mockNotificationChannels.find((c) => c.id === id);
    const target = hit?.target_label || hit?.target_id || id;
    return {
      ok: true,
      latency_ms: 42,
      status_code: null,
      message: `预览模式：已通过 IM 账号直发告警测试消息至「${target}」（不经过 AI · 42ms）`,
    };
  },

  forkFlowFromNode: async (
    workspaceId: string,
    request: TimeTravelForkRequest
  ): Promise<TimeTravelForkOutcome> => {
    const newFlowId = request.new_flow_id || `20261209-tt-${Math.random().toString(36).slice(2, 6)}`;
    const now = new Date().toISOString();
    const forkedFlow: FlowRecord = {
      flow_id: newFlowId,
      workspace_id: workspaceId,
      workflow_id: "superpowers",
      workflow_name: `Superpowers 工程研发交付流 (时光分叉@${request.from_node_key})`,
      workflow_version: "6.0.0",
      status: "paused",
      workflow_yaml: "",
      inputs_json: JSON.stringify({
        forked_from_flow_id: request.source_flow_id,
        forked_from_node_key: request.from_node_key,
      }),
      session_title: null,
      orchestrator_session_id: null,
      active_node_key: request.from_node_key,
      total_reworks: 0,
      total_human_turns: 0,
      created_at: now,
      updated_at: now,
    };
    return {
      flow: forkedFlow,
      source_flow_id: request.source_flow_id,
      from_node_key: request.from_node_key,
      copied_nodes: ["clarify", "design"],
      reset_nodes: [request.from_node_key],
      copied_artifacts: 2,
      git_checkpoint_ref: "refs/zf/checkpoints/mock/v1",
    };
  },

  exportFlowAsPlaybook: async (
    _workspaceId: string,
    _flowId: string,
    request: PlaybookExportRequest
  ): Promise<PlaybookExportResult> => {
    const wfYaml = `schema: zeroflow/v1\nid: ${request.new_id}\nname: ${request.new_name}\nversion: ${request.new_version}\ndescription: ${request.description || "由运行沉淀的可复用 Playbook"}\nnodes:\n  - id: start\n    order: 0\n    name: 开始\n    kind: start\n  - id: implement\n    order: 1\n    name: 核心工程实现\n    kind: task\n  - id: end\n    order: 2\n    name: 验收结束\n    kind: end\nedges:\n  - id: e-start-impl\n    source: start\n    source_output: next\n    target: implement\n  - id: e-impl-end\n    source: implement\n    source_output: next\n    target: end\n`;
    return {
      workflow_yaml: wfYaml,
      node_count: 3,
      edge_count: 2,
      published_id: request.publish_to_market ? request.new_id : null,
      published_version: request.publish_to_market ? request.new_version : null,
    };
  },

  marketListPackageFiles: async (id: string, _version: string): Promise<PackageFileEntry[]> => {
    const ro = isMockReadonlyWorkflow(id);
    return [
      { rel_path: "workflow.zf.yaml", category: "workflow", size_bytes: 2048, editable: !ro },
      { rel_path: "zfw.toml", category: "manifest", size_bytes: 256, editable: !ro },
      { rel_path: "agents/tdd-implementer.md", category: "agent", size_bytes: 640, editable: !ro },
      { rel_path: "templates/design-spec.md", category: "template", size_bytes: 512, editable: !ro },
    ];
  },

  marketReadPackageFile: async (
    id: string,
    version: string,
    relPath: string
  ): Promise<PackageFileContent> => ({
    id,
    version: version || "6.0.0",
    rel_path: relPath,
    content: `# ${relPath}\n\n预览模式示例资产内容。`,
    readonly: isMockReadonlyWorkflow(id),
  }),

  marketSavePackageFile: async (
    id: string,
    version: string,
    _relPath: string,
    _content: string
  ): Promise<MarketEntry> => ({
    id,
    name: id,
    version: version || "1.0.0",
    publisher: "preview",
    description: "预览模式已保存并重打包",
    tags: ["custom"],
    archive_rel_path: `${id}.zfw`,
    blake3: "preview-blake3",
  }),

  marketDeletePackageFile: async (
    id: string,
    version: string,
    _relPath: string
  ): Promise<MarketEntry> => ({
    id,
    name: id,
    version: version || "1.0.0",
    publisher: "preview",
    description: "预览模式已删除并重打包",
    tags: ["custom"],
    archive_rel_path: `${id}.zfw`,
    blake3: "preview-blake3",
  }),

  studioCopilotGenerate: async (request: StudioCopilotRequest): Promise<StudioCopilotResult> => {
    const base = request.current_yaml?.trim();
    if (base) {
      const parsed = (yaml.load(base) as Record<string, unknown>) || {};
      const nodes = Array.isArray(parsed.nodes) ? [...(parsed.nodes as Record<string, unknown>[])] : [];
      const edges = Array.isArray(parsed.edges) ? [...(parsed.edges as Record<string, unknown>[])] : [];
      const newId = "security-audit";
      if (!nodes.some((n) => n.id === newId)) {
        const endIdx = nodes.findIndex((n) => n.kind === "end");
        const newNode = {
          id: newId,
          order: Math.max(1, nodes.length - 1),
          name: "安全边界审计与门禁",
          kind: "task",
          agent: "zf.core/worker",
          review_gate: { artifacts: ["security-report"], required: true, title: "安全审计审批门禁" },
          artifacts: [{ name: "security-report", type: "markdown", path: "security-audit.md", required: true }],
        };
        if (endIdx >= 0) nodes.splice(endIdx, 0, newNode);
        else nodes.push(newNode);
        for (const e of edges) {
          if (e.target === "end") e.target = newId;
        }
        edges.push({ id: `e-${newId}-end`, source: newId, source_output: "next", target: "end" });
      }
      parsed.nodes = nodes;
      parsed.edges = edges;
      return {
        proposed_yaml: yaml.dump(parsed, { noRefs: true, lineWidth: 120 }),
        summary: "预览模式 Copilot 已生成增量编排提案",
        engine_used: "mock_synthesizer",
        changes: ["+ 新增节点 `安全边界审计与门禁` (`security-audit`) + 人工评审门禁"],
        warnings: [],
      };
    }
    return {
      proposed_yaml: `schema: zeroflow/v1\nid: copilot-demo\nname: AI 生成工程流\nversion: 0.1.0\nautonomy_profile: standard\nnodes:\n  - id: start\n    order: 0\n    name: 开始\n    kind: start\n  - id: implement\n    order: 1\n    name: 工程实现\n    kind: task\n  - id: end\n    order: 2\n    name: 验收结束\n    kind: end\nedges:\n  - id: e-start-impl\n    source: start\n    source_output: next\n    target: implement\n  - id: e-impl-end\n    source: implement\n    source_output: next\n    target: end\n`,
      summary: "预览模式 Copilot 已从零生成工作流提案",
      engine_used: "mock_synthesizer",
      changes: ["全新生成工作流（3 个节点、2 条边）"],
      warnings: [],
    };
  },

  subscribeStudioCopilotDelta: (handler: (payload: StudioCopilotDeltaPayload) => void) => {
    const fn = (ev: Event) => {
      handler((ev as CustomEvent<StudioCopilotDeltaPayload>).detail);
    };
    window.addEventListener("zf-mock-studio-copilot-delta", fn);
    return () => window.removeEventListener("zf-mock-studio-copilot-delta", fn);
  },

  subscribeStudioCopilotApproval: (
    handler: (payload: StudioCopilotApprovalEventPayload) => void
  ) => {
    const fn = (ev: Event) => {
      handler((ev as CustomEvent<StudioCopilotApprovalEventPayload>).detail);
    };
    window.addEventListener("zf-mock-studio-copilot-approval", fn);
    return () => window.removeEventListener("zf-mock-studio-copilot-approval", fn);
  },

  studioCopilotSubmitApproval: async (
    sessionId: string,
    approvalId: string,
    verdict: ApprovalVerdict
  ): Promise<ApprovalRecord> => ({
    approval_id: approvalId,
    flow_id: sessionId,
    node_key: "studio-copilot",
    kind: "question",
    status: "resolved",
    payload: { kind: "question", title: "编排助手提问", prompt: "", fields: [] },
    verdict,
    resume_session_id: null,
    created_at: new Date().toISOString(),
    resolved_at: new Date().toISOString(),
  }),

  studioCopilotInterrupt: async (_sessionId: string): Promise<void> => {},

  studioCopilotReset: async (sessionId: string): Promise<void> => {
    mockStudioCopilotHistory.delete(sessionId);
    mockStudioCopilotMeta.delete(sessionId);
  },

  studioCopilotListSessions: async (
    workflowId?: string | null
  ): Promise<StudioCopilotSessionSummary[]> => {
    const filter = workflowId?.trim() || null;
    const list = Array.from(mockStudioCopilotMeta.values()).filter((s) =>
      filter ? s.workflow_id === filter : true
    );
    return list.sort((a, b) => {
      if (a.busy !== b.busy) return a.busy ? -1 : 1;
      return b.updated_at.localeCompare(a.updated_at);
    });
  },

  studioCopilotRenameSession: async (
    sessionId: string,
    title: string
  ): Promise<StudioCopilotSessionSummary> => {
    const cleaned = title.trim().slice(0, 80);
    if (!cleaned) throw new Error("会话标题不能为空");
    const existing = mockStudioCopilotMeta.get(sessionId);
    if (!existing) throw new Error("未找到对应的历史会话");
    const next: StudioCopilotSessionSummary = {
      ...existing,
      title: cleaned,
      title_custom: true,
      updated_at: new Date().toISOString(),
    };
    mockStudioCopilotMeta.set(sessionId, next);
    return next;
  },

  studioCopilotBindWorkflow: async (params: {
    sessionId: string;
    workflowId: string;
    workflowName?: string | null;
    entryKey?: string | null;
    isDraft?: boolean;
  }): Promise<StudioCopilotSessionSummary> => {
    const cleanWf = params.workflowId.trim();
    if (!cleanWf) throw new Error("工作流 ID 不能为空");
    const existing = mockStudioCopilotMeta.get(params.sessionId);
    if (!existing) throw new Error("未找到对应的历史会话");
    const next: StudioCopilotSessionSummary = {
      ...existing,
      workflow_id: cleanWf,
      workflow_name: params.workflowName?.trim() || existing.workflow_name || null,
      entry_key: params.entryKey?.trim() || existing.entry_key || null,
      is_draft: Boolean(params.isDraft),
      updated_at: new Date().toISOString(),
    };
    mockStudioCopilotMeta.set(params.sessionId, next);
    return next;
  },

  studioCopilotDeleteSession: async (sessionId: string): Promise<void> => {
    mockStudioCopilotHistory.delete(sessionId);
    mockStudioCopilotMeta.delete(sessionId);
  },

  studioCopilotGetState: async (sessionId?: string | null): Promise<StudioCopilotSessionSnapshot> => {
    const resolvedSid =
      sessionId && (mockStudioCopilotHistory.has(sessionId) || mockStudioCopilotMeta.has(sessionId))
        ? sessionId
        : sessionId ?? Array.from(mockStudioCopilotHistory.keys()).pop() ?? null;
    const turns = resolvedSid ? mockStudioCopilotHistory.get(resolvedSid) ?? [] : [];
    const lastTurn = turns[turns.length - 1];
    const latestProposalTurn = [...turns].reverse().find((t) => Boolean(t.proposed_yaml));
    return {
      session_id: resolvedSid,
      workspace_dir: resolvedSid
        ? `~/.zeroflow/studio_workspace/sessions/${resolvedSid}`
        : "~/.zeroflow/studio_workspace/sessions",
      busy: false,
      runtime_id: lastTurn?.runtime_id ?? null,
      model_id: lastTurn?.model_id ?? null,
      turns,
      active_turn: null,
      latest_proposal: latestProposalTurn?.proposed_yaml
        ? {
            seq: latestProposalTurn.seq,
            proposed_yaml: latestProposalTurn.proposed_yaml,
            base_yaml: latestProposalTurn.proposal_base_yaml ?? null,
            valid: latestProposalTurn.proposal_valid,
            error: latestProposalTurn.proposal_error ?? null,
            changes: latestProposalTurn.changes,
            warnings: latestProposalTurn.warnings,
            engine_used: latestProposalTurn.engine_used ?? "mock:studio-copilot",
          }
        : null,
      pending_approvals: [],
      meta: resolvedSid ? mockStudioCopilotMeta.get(resolvedSid) ?? null : null,
    };
  },

  studioCopilotChat: async (request: StudioCopilotChatRequest): Promise<StudioCopilotChatResponse> => {
    const emit = (payload: StudioCopilotDeltaPayload) => {
      window.dispatchEvent(new CustomEvent("zf-mock-studio-copilot-delta", { detail: payload }));
    };
    const sleep = (ms: number) => new Promise((r) => window.setTimeout(r, ms));
    const rtId = request.runtime_id || "claude-code";
    const modelId = request.model_id || "claude-sonnet-4-6";
    const existingMeta = mockStudioCopilotMeta.get(request.session_id);
    if (
      existingMeta &&
      !existingMeta.is_draft &&
      existingMeta.workflow_id &&
      request.workflow_id &&
      existingMeta.workflow_id !== request.workflow_id
    ) {
      throw new Error(
        `当前编排助手会话已绑定工作流 \`${existingMeta.workflow_id}\`，无法直接修改 \`${request.workflow_id}\`；请新建对话或切回原工作流`
      );
    }

    emit({
      session_id: request.session_id,
      role: "thinking",
      runtime_id: rtId,
      model_id: modelId,
      content:
        "正在读取内置工作区中的 `draft.workflow.yaml` 与 `reference/available-assets.json`，规划符合 `zeroflow/v1` DAG 校验规范的增量变更...",
    });
    await sleep(160);

    emit({
      session_id: request.session_id,
      role: "tool_call",
      runtime_id: rtId,
      model_id: modelId,
      call_id: "mock-read-1",
      tool_name: "Read",
      content: "draft.workflow.yaml",
    });
    await sleep(120);
    emit({
      session_id: request.session_id,
      role: "tool_result",
      runtime_id: rtId,
      model_id: modelId,
      call_id: "mock-read-1",
      is_error: false,
      content: "已读取当前工作流草稿",
    });

    const gen = await mockBackend.studioCopilotGenerate({
      instruction: request.message,
      current_yaml: request.current_yaml,
      runtime_id: rtId,
      model_id: modelId,
      prefer_llm: false,
    });

    emit({
      session_id: request.session_id,
      role: "tool_call",
      runtime_id: rtId,
      model_id: modelId,
      call_id: "mock-write-1",
      tool_name: "Write",
      content: "draft.workflow.yaml",
    });
    await sleep(120);
    emit({
      session_id: request.session_id,
      role: "tool_result",
      runtime_id: rtId,
      model_id: modelId,
      call_id: "mock-write-1",
      is_error: false,
      content: "已写入并通过 DAG 静态校验",
    });

    const reply = `${gen.summary}（已在内置编排工作区完成更新）。\n\n**变更摘要：**\n${gen.changes
      .map((c) => `- ${c}`)
      .join("\n")}\n\n请查看下方提案卡片，确认无误后点击「应用到画布」。`;

    emit({
      session_id: request.session_id,
      role: "assistant",
      runtime_id: rtId,
      model_id: modelId,
      content: reply,
    });

    const toolCalls = [
      { id: "mock-read-1", kind: "read", title: "Read", target: "draft.workflow.yaml", status: "done", duration_ms: 120 },
      { id: "mock-write-1", kind: "edit", title: "Write", target: "draft.workflow.yaml", status: "done", duration_ms: 120 },
    ];
    const workEntries = [
      {
        entry_kind: "thinking",
        id: "th-1",
        content:
          "正在读取内置工作区中的 `draft.workflow.yaml` 与 `reference/available-assets.json`，规划符合 `zeroflow/v1` DAG 校验规范的增量变更...",
        duration_s: 0.4,
      },
      {
        entry_kind: "tool",
        tool: toolCalls[0],
      },
      {
        entry_kind: "tool",
        tool: toolCalls[1],
      },
      { entry_kind: "text", id: "txt-1", content: reply },
    ];

    const list = mockStudioCopilotHistory.get(request.session_id) ?? [];
    const nextSeq = list.length + 1;
    list.push({
      seq: nextSeq,
      user_message: request.message,
      assistant_reply: reply,
      runtime_id: rtId,
      model_id: modelId,
      created_at: new Date().toISOString(),
      thinking:
        "正在读取内置工作区中的 `draft.workflow.yaml` 与 `reference/available-assets.json`，规划符合 `zeroflow/v1` DAG 校验规范的增量变更...",
      thinking_duration_s: 0.4,
      tool_calls: toolCalls,
      work_entries: workEntries,
      duration_ms: 520,
      engine_used: "mock:studio-copilot",
      proposed_yaml: gen.proposed_yaml,
      proposal_base_yaml: request.current_yaml ?? null,
      proposal_valid: true,
      proposal_error: null,
      changes: gen.changes,
      warnings: gen.warnings,
    });
    mockStudioCopilotHistory.set(request.session_id, list);
    const nowIso = new Date().toISOString();
    mockStudioCopilotMeta.set(request.session_id, {
      session_id: request.session_id,
      title:
        existingMeta?.title_custom
          ? existingMeta.title
          : existingMeta?.title && existingMeta.title !== "新对话"
          ? existingMeta.title
          : mockDeriveSessionTitle(request.message),
      title_custom: Boolean(existingMeta?.title_custom),
      workflow_id: request.workflow_id?.trim() || existingMeta?.workflow_id || null,
      workflow_name: request.workflow_name?.trim() || existingMeta?.workflow_name || null,
      entry_key: request.entry_key?.trim() || existingMeta?.entry_key || null,
      is_draft: Boolean(request.is_draft),
      created_at: existingMeta?.created_at ?? nowIso,
      updated_at: nowIso,
      turn_count: list.length,
      last_runtime_id: rtId,
      last_model_id: modelId,
      has_proposal: true,
      busy: false,
    });

    emit({
      session_id: request.session_id,
      role: "turn_end",
      runtime_id: rtId,
      model_id: modelId,
      is_error: false,
      content: "",
    });

    return {
      session_id: request.session_id,
      reply_markdown: reply,
      thinking:
        "正在读取内置工作区中的 `draft.workflow.yaml` 与 `reference/available-assets.json`，规划符合 `zeroflow/v1` DAG 校验规范的增量变更...",
      thinking_duration_s: 0.4,
      tool_calls: toolCalls,
      work_entries: workEntries,
      runtime_id: rtId,
      model_id: modelId,
      duration_ms: 520,
      interrupted: false,
      workspace_dir: `~/.zeroflow/studio_workspace/sessions/${request.session_id}`,
      proposed_yaml: gen.proposed_yaml,
      proposal_valid: true,
      proposal_error: null,
      changes: gen.changes,
      warnings: gen.warnings,
      engine_used: "mock:studio-copilot",
    };
  },

  assetMarketCatalog: async (query = ""): Promise<AssetMarketCatalog> => {
    const q = query.trim().toLowerCase();
    const plugins: AssetPluginSummary[] = [
      {
        plugin_id: "superpowers",
        name: "Superpowers 工程研发交付流",
        version: "6.0.0",
        publisher: "zeroflow:official",
        description: "超越原版 Superpowers 插件的完整工程研发交付资产插件（v6.0 四维工程优化与 RSI 进化）",
        tags: ["official", "builtin", "superpowers", "sdlc", "rsi"],
        origin: "official",
        enabled: true,
        signed: false,
        blake3: "preview-sp-v6",
        install_dir: "~/.zeroflow/workflows/superpowers/6.0.0",
        workflow_count: 1,
        agent_count: 8,
        skill_count: 15,
        mcp_count: 0,
        hook_count: 0,
        template_count: 7,
        installed_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      },
    ];
    const agents = await mockBackend.listAgents();
    const workflows = (await mockBackend.marketSearch(q)).map((m) => {
      const plugin = plugins.find((p) => p.plugin_id === m.id) ?? null;
      const readonly = Boolean(plugin) || isMockReadonlyWorkflow(m.id);
      const sourceKind = plugin
        ? plugin.origin === "official"
          ? "official_plugin"
          : "imported_plugin"
        : readonly
        ? "official"
        : "custom";
      return {
        id: plugin ? `${plugin.plugin_id}:${m.id}` : m.id,
        local_id: m.id,
        name: m.name,
        version: m.version,
        publisher: m.publisher,
        description: m.description,
        tags: m.tags,
        source_kind: sourceKind,
        plugin_id: plugin ? plugin.plugin_id : null,
        plugin_name: plugin ? plugin.name : null,
        namespace: plugin ? plugin.plugin_id : null,
        readonly,
        archive_rel_path: m.archive_rel_path,
        blake3: m.blake3,
        signed: Boolean(plugin?.signed ?? m.signed),
        entry_key: `${m.id}@${m.version}`,
        workflow_rel_path: "workflow.zf.yaml",
      };
    });
    const assetAgents = agents
      .filter((a) => !q || a.id.toLowerCase().includes(q) || a.name.toLowerCase().includes(q))
      .map((a) => ({
        id: a.id,
        local_id: a.id.includes(":") ? a.id.split(":")[1] : a.id,
        name: a.name,
        description: a.description,
        role_kind: a.role_kind,
        source_kind: a.source === "builtin" ? "builtin" : a.source === "plugin" ? "imported_plugin" : "custom",
        plugin_id: a.plugin_id ?? null,
        plugin_name: a.plugin_id ?? null,
        namespace: a.plugin_id ?? null,
        readonly: Boolean(a.readonly || a.source === "plugin"),
        runtime_id: a.runtime_id,
        model_id: a.model_id,
        reasoning_effort: a.reasoning_effort,
        skills: a.skills,
        mcps: a.mcps,
        hooks_count: a.hooks.length,
        profile: a,
      }));
    const templates = getMockAssetTemplates().filter(
      (t) =>
        !q ||
        t.id.toLowerCase().includes(q) ||
        t.name.toLowerCase().includes(q) ||
        t.description.toLowerCase().includes(q) ||
        t.rel_path.toLowerCase().includes(q) ||
        (t.plugin_id ?? "").toLowerCase().includes(q)
    );
    return { workflows, agents: assetAgents, templates, plugins };
  },

  listAssetPlugins: async (): Promise<AssetPluginSummary[]> =>
    (await mockBackend.assetMarketCatalog("")).plugins,

  importAssetPlugin: async (sourcePath: string, _overwrite = false): Promise<AssetPluginSummary> => ({
    plugin_id: "preview-imported",
    name: "预览导入插件",
    version: "1.0.0",
    publisher: "preview",
    description: `模拟导入：${sourcePath}`,
    tags: ["imported"],
    origin: "imported",
    enabled: true,
    signed: false,
    blake3: "preview-blake3",
    install_dir: sourcePath,
    workflow_count: 1,
    agent_count: 1,
    skill_count: 1,
    mcp_count: 0,
    hook_count: 0,
    template_count: 0,
    installed_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
  }),

  exportAssetPlugin: async (
    pluginId: string,
    outputPath: string
  ): Promise<AssetPluginExportResult> => ({
    plugin_id: pluginId,
    version: "1.0.0",
    output_path: outputPath,
    blake3: "preview-blake3",
    workflow_count: 1,
    agent_count: 1,
    skill_count: 1,
    mcp_count: 0,
    hook_count: 0,
    template_count: 0,
  }),

  exportCustomAssetPlugin: async (
    input: ExportCustomAssetPluginInput
  ): Promise<AssetPluginExportResult> => ({
    plugin_id: input.plugin_id,
    version: input.version,
    output_path: input.output_path,
    blake3: "preview-blake3",
    workflow_count: input.workflow_ids.length,
    agent_count: input.agent_ids.length,
    skill_count: input.extra_skill_ids?.length ?? 0,
    mcp_count: input.extra_mcp_ids?.length ?? 0,
    hook_count: 0,
    template_count: input.extra_template_ids?.length ?? 0,
  }),

  toggleAssetPlugin: async (pluginId: string, enabled: boolean): Promise<AssetPluginSummary> => ({
    ...(await mockBackend.listAssetPlugins())[0],
    plugin_id: pluginId,
    enabled,
  }),

  uninstallAssetPlugin: async (_pluginId: string): Promise<void> => {},

  upsertSharedTemplate: async (input: SharedTemplateInput): Promise<AssetTemplate> => {
    const cleanId = input.id.trim().replace(/^templates\//, "").replace(/\.md$/, "");
    const titleMatch =
      input.content_md.match(/^title:\s*(.+)$/m)?.[1]?.trim() ||
      input.content_md.match(/^#\s+(.+)$/m)?.[1]?.trim() ||
      cleanId;
    const descMatch =
      input.content_md.match(/^description:\s*(.+)$/m)?.[1]?.trim() || "自定义交付模板";
    const catMatch = input.content_md.match(/^category:\s*(.+)$/m)?.[1]?.trim().replace(/^["']|["']$/g, "");
    const rec: AssetTemplate = {
      id: cleanId,
      local_id: cleanId,
      name: titleMatch.replace(/^["']|["']$/g, ""),
      description: descMatch.replace(/^["']|["']$/g, ""),
      category: catMatch || "general",
      rel_path: `templates/${cleanId}.md`,
      source_kind: "custom",
      plugin_id: null,
      plugin_name: null,
      namespace: null,
      readonly: false,
      content_md: input.content_md,
      required_frontmatter: [],
      required_sections: [],
      source_path: `~/.zeroflow/templates/${cleanId}.md`,
      updated_at: new Date().toISOString(),
    };
    const idx = mockCustomTemplates.findIndex((t) => t.id === cleanId);
    if (idx >= 0) mockCustomTemplates[idx] = rec;
    else mockCustomTemplates.unshift(rec);
    return rec;
  },

  deleteSharedTemplate: async (id: string): Promise<void> => {
    const idx = mockCustomTemplates.findIndex((t) => t.id === id);
    if (idx >= 0) mockCustomTemplates.splice(idx, 1);
  },

  importTemplateFromPath: async (sourcePath: string): Promise<AssetTemplate[]> => {
    const base =
      sourcePath
        .split(/[\\/]/)
        .pop()
        ?.replace(/\.(md|markdown)$/i, "")
        .toLowerCase()
        .replace(/[^a-z0-9_-]+/g, "-")
        .replace(/^-+|-+$/g, "") || "imported-template";
    const saved = await mockBackend.upsertSharedTemplate({
      id: base,
      content_md: `---\ntitle: ${base}（已导入）\ncategory: general\ndescription: 从 ${sourcePath} 导入的交付模板\n---\n\n# ${base}\n\n## 1. 背景与目标\n`,
    });
    return [saved];
  },

  fsReadFile: async (path: string): Promise<FsFileContent> => ({
    path,
    name: path.split(/[\\/]/).pop() || "README.md",
    size_bytes: 128,
    mime: path.endsWith(".md") ? "text/markdown" : "text/plain",
    encoding: "utf8",
    content: `# ${path.split(/[\\/]/).pop() || "预览"}\n\n当前运行在浏览器预览模式，启动桌面端后可查看真实文件内容。`,
    truncated: false,
  }),

  fsSearchFiles: async (rootPath: string, query = "", _limit = 40): Promise<FsSearchHit[]> => {
    const sample = ["README.md", "Cargo.toml", "apps/desktop/package.json", "docs/architecture.md"];
    const q = query.trim().toLowerCase();
    return sample
      .filter((rel) => !q || rel.toLowerCase().includes(q))
      .map((rel) => ({
        name: rel.split("/").pop() || rel,
        rel_path: rel,
        path: `${rootPath}/${rel}`,
        is_dir: false,
        size_bytes: 1024,
      }));
  },

  ptyOpen: async (
    sessionId: string,
    cwd: string,
    _cols: number,
    _rows: number
  ): Promise<PtyOpenResult> => ({
    session_id: sessionId,
    cwd,
    shell: "zsh",
    already_existed: false,
    backlog_b64: "",
  }),

  ptyWrite: async (_sessionId: string, _data: string): Promise<void> => {},

  ptyResize: async (_sessionId: string, _cols: number, _rows: number): Promise<void> => {},

  ptyClose: async (_sessionId: string): Promise<void> => {},
};

// ============================================================================
// 预览模式高仿真用量引擎（365 天多运行时、双源防重、全维下钻与 CSV/JSON 导出）
// ============================================================================

interface MockUsageRecord {
  at_ms: number;
  source: UsageSource;
  runtime_id: string;
  kind: UsageKind;
  model: string;
  project_path: string;
  input: number;
  output: number;
  reasoning: number;
  cache_read: number;
  cache_write: number;
  cache_write_1h: number;
  requests: number;
  unknown_requests: number;
  turns: number;
  cost_usd: number;
  unpriced_tokens: number;
  cache_saved_usd: number;
}

interface MockPriceSpec {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
  cache_write_1h: number;
}

const MOCK_PRICES_AS_OF = "2026-12-31";
const MOCK_PRICE_BOOK: Record<string, MockPriceSpec> = {
  "claude-sonnet-4-6": {
    input: 3 / 1e6,
    output: 15 / 1e6,
    cache_read: 0.3 / 1e6,
    cache_write: 3.75 / 1e6,
    cache_write_1h: 6 / 1e6,
  },
  "claude-opus-4-6": {
    input: 15 / 1e6,
    output: 75 / 1e6,
    cache_read: 1.5 / 1e6,
    cache_write: 18.75 / 1e6,
    cache_write_1h: 30 / 1e6,
  },
  "gpt-5-codex": {
    input: 2.5 / 1e6,
    output: 10 / 1e6,
    cache_read: 0.25 / 1e6,
    cache_write: 2.5 / 1e6,
    cache_write_1h: 2.5 / 1e6,
  },
  "gpt-6.2-sol": {
    input: 3 / 1e6,
    output: 12 / 1e6,
    cache_read: 0.3 / 1e6,
    cache_write: 3 / 1e6,
    cache_write_1h: 3 / 1e6,
  },
  "gemini-2.5-pro": {
    input: 1.25 / 1e6,
    output: 10 / 1e6,
    cache_read: 0.31 / 1e6,
    cache_write: 1.25 / 1e6,
    cache_write_1h: 1.25 / 1e6,
  },
  "deepseek-r1": {
    input: 0.55 / 1e6,
    output: 2.19 / 1e6,
    cache_read: 0.14 / 1e6,
    cache_write: 0.55 / 1e6,
    cache_write_1h: 0.55 / 1e6,
  },
  "grok-4": {
    input: 3 / 1e6,
    output: 15 / 1e6,
    cache_read: 0.75 / 1e6,
    cache_write: 3 / 1e6,
    cache_write_1h: 3 / 1e6,
  },
  "qwen3-coder": {
    input: 0.8 / 1e6,
    output: 2.4 / 1e6,
    cache_read: 0.16 / 1e6,
    cache_write: 0.8 / 1e6,
    cache_write_1h: 0.8 / 1e6,
  },
};

const ALL_MOCK_LOG_SOURCES: Array<{
  runtime_id: string;
  default_paths: string[];
  discovered: boolean;
  files: number;
}> = [
  {
    runtime_id: "claude-code",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.claude${SAMPLE_SEP}projects`],
    discovered: true,
    files: 48,
  },
  {
    runtime_id: "codex",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.codex${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 36,
  },
  {
    runtime_id: "antigravity",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.gemini${SAMPLE_SEP}antigravity${SAMPLE_SEP}conversations`],
    discovered: true,
    files: 29,
  },
  {
    runtime_id: "opencode",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.local${SAMPLE_SEP}share${SAMPLE_SEP}opencode${SAMPLE_SEP}opencode.db`],
    discovered: true,
    files: 1,
  },
  {
    runtime_id: "codebuddy",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.codebuddy${SAMPLE_SEP}projects`],
    discovered: true,
    files: 19,
  },
  {
    runtime_id: "grok-build",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.grok${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 14,
  },
  {
    runtime_id: "dsh",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.dsh${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 11,
  },
  {
    runtime_id: "pi",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.pi${SAMPLE_SEP}agent${SAMPLE_SEP}sessions`],
    discovered: true,
    files: 9,
  },
  {
    runtime_id: "qoder",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.qoder${SAMPLE_SEP}projects`],
    discovered: false,
    files: 0,
  },
  {
    runtime_id: "gemini",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.gemini${SAMPLE_SEP}tmp`],
    discovered: false,
    files: 0,
  },
  {
    runtime_id: "copilot",
    default_paths: [`${SAMPLE_HOME}${SAMPLE_SEP}.copilot${SAMPLE_SEP}session-state`],
    discovered: false,
    files: 0,
  },
];

let mockUsageSettings: UsageSettings = {
  scan_local_logs: true,
  disabled_runtimes: [],
  custom_paths: {},
};
let mockUsageLastScanAtMs: number = Date.now() - 42_000;
let cachedMockUsageRecords: MockUsageRecord[] | null = null;

function createSeededRng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 0x100000000;
  };
}

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

/** 根据本地时区偏移将 UTC 毫秒投影到本地日历分量（使用 UTC getters 读取偏移后 Date） */
function toShiftedDate(utcMs: number, tzOffsetMinutes: number): Date {
  return new Date(utcMs + tzOffsetMinutes * 60_000);
}

function formatShiftedDateKey(d: Date): string {
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

function getShiftedDayStartUtcMs(utcMs: number, tzOffsetMinutes: number): number {
  const shifted = toShiftedDate(utcMs, tzOffsetMinutes);
  const shiftedMidnight = Date.UTC(
    shifted.getUTCFullYear(),
    shifted.getUTCMonth(),
    shifted.getUTCDate(),
    0,
    0,
    0,
    0
  );
  return shiftedMidnight - tzOffsetMinutes * 60_000;
}

/** 生成 365 天确定性多运行时用量记录 */
function getMockUsageRecords(): MockUsageRecord[] {
  if (cachedMockUsageRecords) return cachedMockUsageRecords;
  const rng = createSeededRng(20270101);
  const nowMs = Date.now();
  const tzMin = -new Date().getTimezoneOffset();
  const todayStartUtc = getShiftedDayStartUtcMs(nowMs, tzMin);
  const dayMs = 86_400_000;

  const projects = [
    `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroFlow`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}Zero${SAMPLE_SEP}ZeroPluginFW`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}nexus-gateway`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}aurora-ui`,
    `${SAMPLE_ROOT}${SAMPLE_SEP}data-pipeline`,
    "",
  ];
  const projectWeights = [0.38, 0.22, 0.16, 0.13, 0.08, 0.03];

  const runtimeSpecs: Array<{
    id: string;
    weight: number;
    models: Array<{ id: string; weight: number; reasoningRatio: number }>;
    cacheRatio: number;
    hasZeroFlow: boolean;
  }> = [
    {
      id: "claude-code",
      weight: 0.34,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.72, reasoningRatio: 0.04 },
        { id: "claude-opus-4-6", weight: 0.28, reasoningRatio: 0.08 },
      ],
      cacheRatio: 0.89,
      hasZeroFlow: true,
    },
    {
      id: "codex",
      weight: 0.25,
      models: [
        { id: "gpt-5-codex", weight: 0.65, reasoningRatio: 0.09 },
        { id: "gpt-6.2-sol", weight: 0.35, reasoningRatio: 0.11 },
      ],
      cacheRatio: 0.84,
      hasZeroFlow: true,
    },
    {
      id: "antigravity",
      weight: 0.14,
      models: [
        { id: "gemini-2.5-pro", weight: 0.64, reasoningRatio: 0.07 },
        { id: "claude-sonnet-4-6", weight: 0.36, reasoningRatio: 0.04 },
      ],
      cacheRatio: 0.86,
      hasZeroFlow: true,
    },
    {
      id: "opencode",
      weight: 0.08,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.55, reasoningRatio: 0.03 },
        { id: "deepseek-r1", weight: 0.45, reasoningRatio: 0.14 },
      ],
      cacheRatio: 0.78,
      hasZeroFlow: true,
    },
    {
      id: "codebuddy",
      weight: 0.06,
      models: [
        { id: "claude-sonnet-4-6", weight: 0.58, reasoningRatio: 0.03 },
        { id: "local-preview-experimental", weight: 0.42, reasoningRatio: 0.05 },
      ],
      cacheRatio: 0.74,
      hasZeroFlow: false,
    },
    {
      id: "grok-build",
      weight: 0.05,
      models: [{ id: "grok-4", weight: 1, reasoningRatio: 0.06 }],
      cacheRatio: 0.72,
      hasZeroFlow: false,
    },
    {
      id: "dsh",
      weight: 0.045,
      models: [{ id: "deepseek-r1", weight: 1, reasoningRatio: 0.16 }],
      cacheRatio: 0.76,
      hasZeroFlow: false,
    },
    {
      id: "pi",
      weight: 0.035,
      models: [{ id: "qwen3-coder", weight: 1, reasoningRatio: 0.04 }],
      cacheRatio: 0.7,
      hasZeroFlow: true,
    },
  ];

  // 小时活跃权重：上午 10-12，下午 14-18，晚间 20-23 为编码主高峰
  const hourWeights = [
    0.15, 0.08, 0.05, 0.03, 0.02, 0.04, 0.09, 0.22,
    0.48, 0.85, 1.18, 1.12, 0.62, 0.78, 1.24, 1.38,
    1.32, 1.15, 0.82, 0.68, 0.94, 1.08, 0.76, 0.36,
  ];
  const hourCum: number[] = [];
  let hAcc = 0;
  for (const w of hourWeights) {
    hAcc += w;
    hourCum.push(hAcc);
  }
  const pickHour = (): number => {
    const r = rng() * hAcc;
    for (let h = 0; h < 24; h++) {
      if (r <= hourCum[h]) return h;
    }
    return 15;
  };

  const pickWeighted = <T,>(items: T[], weights: number[]): T => {
    const sum = weights.reduce((a, b) => a + b, 0);
    let r = rng() * sum;
    for (let i = 0; i < items.length; i++) {
      r -= weights[i];
      if (r <= 0) return items[i];
    }
    return items[items.length - 1];
  };

  const zfKinds: UsageKind[] = ["workflow", "chat", "assistant", "copilot"];
  const zfKindWeights = [0.46, 0.3, 0.14, 0.1];

  const makeEntry = (
    atMs: number,
    source: UsageSource,
    runtimeId: string,
    kind: UsageKind,
    model: string,
    projectPath: string,
    scale: number,
    cacheRatio: number,
    reasoningRatio: number
  ): MockUsageRecord => {
    const baseTotal = Math.max(8_000, Math.round((45_000 + rng() * 340_000) * scale));
    const cacheRead = Math.round(baseTotal * Math.min(0.94, Math.max(0.45, cacheRatio + (rng() - 0.5) * 0.12)));
    const rem = Math.max(1_000, baseTotal - cacheRead);
    const cacheWrite = Math.round(rem * (0.22 + rng() * 0.16));
    const cacheWrite1h = rng() > 0.72 ? Math.round(cacheWrite * 0.3) : 0;
    const input = Math.round(rem * (0.42 + rng() * 0.15));
    const reasoning = Math.round(rem * reasoningRatio);
    const output = Math.max(400, rem - cacheWrite - input - reasoning);
    const totalTokens = input + output + reasoning + cacheRead + cacheWrite;
    const requests = Math.max(1, Math.round(1 + rng() * 4 * Math.min(2.2, scale)));
    const turns = Math.max(1, Math.round(requests * (0.7 + rng() * 0.5)));
    const unknownRequests = rng() < 0.02 ? 1 : 0;

    const price = MOCK_PRICE_BOOK[model];
    let costUsd = 0;
    let unpricedTokens = 0;
    let cacheSavedUsd = 0;
    if (price) {
      costUsd =
        input * price.input +
        (output + reasoning) * price.output +
        cacheRead * price.cache_read +
        Math.max(0, cacheWrite - cacheWrite1h) * price.cache_write +
        cacheWrite1h * price.cache_write_1h;
      cacheSavedUsd = cacheRead * Math.max(0, price.input - price.cache_read);
    } else {
      unpricedTokens = totalTokens;
    }

    return {
      at_ms: atMs,
      source,
      runtime_id: runtimeId,
      kind,
      model,
      project_path: projectPath,
      input,
      output,
      reasoning,
      cache_read: cacheRead,
      cache_write: cacheWrite,
      cache_write_1h: cacheWrite1h,
      requests,
      unknown_requests: unknownRequests,
      turns,
      cost_usd: costUsd,
      unpriced_tokens: unpricedTokens,
      cache_saved_usd: cacheSavedUsd,
    };
  };

  const records: MockUsageRecord[] = [];
  const totalDays = 365;

  for (let daysAgo = totalDays - 1; daysAgo >= 0; daysAgo--) {
    const dayStart = todayStartUtc - daysAgo * dayMs;
    const shifted = toShiftedDate(dayStart + 12 * 3_600_000, tzMin);
    const dow = shifted.getUTCDay(); // 0 周日 .. 6 周六
    const isWeekend = dow === 0 || dow === 6;

    // 模拟偶发休假静默日（约 12% 周末与 4% 工作日无活动），让 12 个月热力图真实自然
    if (daysAgo > 2 && rng() < (isWeekend ? 0.34 : 0.06)) {
      continue;
    }

    // 越靠近最近 60 天研发强度略高，并包含偶发冲刺高峰日
    const recencyBoost = daysAgo < 30 ? 1.45 : daysAgo < 90 ? 1.2 : 0.85;
    const sprintBoost = rng() > 0.88 ? 2.15 : 1;
    const weekendFactor = isWeekend ? 0.45 : 1;
    const dayScale = recencyBoost * sprintBoost * weekendFactor;

    const eventsToday =
      daysAgo === 0
        ? 10
        : Math.max(2, Math.round((4 + rng() * 8) * weekendFactor * (daysAgo < 30 ? 1.3 : 1)));

    const nowHour = toShiftedDate(nowMs, tzMin).getUTCHours();

    for (let e = 0; e < eventsToday; e++) {
      let hour = pickHour();
      if (daysAgo === 0) {
        hour = Math.min(hour, Math.max(0, nowHour));
      }
      const minute = Math.floor(rng() * 60);
      const atMs = Math.min(nowMs - 30_000, dayStart + hour * 3_600_000 + minute * 60_000);

      const rtSpec = pickWeighted(
        runtimeSpecs,
        runtimeSpecs.map((r) => r.weight)
      );
      const modelSpec = pickWeighted(
        rtSpec.models,
        rtSpec.models.map((m) => m.weight)
      );
      const projectPath = pickWeighted(projects, projectWeights);

      // 日志源记录（外部 CLI 扫描汇总）
      records.push(
        makeEntry(
          atMs,
          "log",
          rtSpec.id,
          "cli_log",
          modelSpec.id,
          projectPath,
          dayScale * (0.75 + rng() * 0.7),
          rtSpec.cacheRatio,
          modelSpec.reasoningRatio
        )
      );

      // ZeroFlow 自身记录（工作流 / 普通对话 / 助手 / 编排助手）
      if (rtSpec.hasZeroFlow && rng() < 0.68) {
        const zfKind = pickWeighted(zfKinds, zfKindWeights);
        records.push(
          makeEntry(
            atMs + 15_000,
            "zeroflow",
            rtSpec.id,
            zfKind,
            modelSpec.id,
            projectPath,
            dayScale * (0.45 + rng() * 0.55),
            rtSpec.cacheRatio * 0.94,
            modelSpec.reasoningRatio
          )
        );
      }
    }
  }

  cachedMockUsageRecords = records;
  return records;
}

function getEffectiveMockRecords(
  scope: "all" | "zeroflow"
): { rows: MockUsageRecord[]; sourcesUsed: Record<string, UsageSource> } {
  const all = getMockUsageRecords();
  const sourcesUsed: Record<string, UsageSource> = {};

  if (scope === "zeroflow") {
    const rows = all.filter((r) => r.source === "zeroflow");
    for (const r of rows) {
      sourcesUsed[r.runtime_id] = "zeroflow";
    }
    return { rows, sourcesUsed };
  }

  const disabledSet = new Set(mockUsageSettings.disabled_runtimes);
  const logEnabledRuntimes = new Set<string>();
  if (mockUsageSettings.scan_local_logs) {
    for (const src of ALL_MOCK_LOG_SOURCES) {
      if (src.discovered && !disabledSet.has(src.runtime_id)) {
        logEnabledRuntimes.add(src.runtime_id);
      }
    }
  }

  // 防双计：已启用日志扫描且有本地日志的运行时采用 log，否则回落 zeroflow
  const rows: MockUsageRecord[] = [];
  for (const r of all) {
    const useLog = logEnabledRuntimes.has(r.runtime_id);
    if (useLog && r.source === "log") {
      rows.push(r);
      sourcesUsed[r.runtime_id] = "log";
    } else if (!useLog && r.source === "zeroflow") {
      rows.push(r);
      sourcesUsed[r.runtime_id] = "zeroflow";
    }
  }
  return { rows, sourcesUsed };
}

function resolveMockRangeBounds(
  preset: UsageRangePreset,
  fromMs: number | null | undefined,
  toMs: number | null | undefined,
  tzOffsetMinutes: number,
  firstAtMs: number | null
): { from: number; to: number } {
  const nowMs = Date.now();
  const todayStart = getShiftedDayStartUtcMs(nowMs, tzOffsetMinutes);
  const dayMs = 86_400_000;
  const todayEnd = todayStart + dayMs - 1;

  if (preset === "custom" && fromMs != null && toMs != null) {
    return { from: Math.min(fromMs, toMs), to: Math.max(fromMs, toMs) };
  }
  switch (preset) {
    case "today":
      return { from: todayStart, to: todayEnd };
    case "7d":
      return { from: todayStart - 6 * dayMs, to: todayEnd };
    case "30d":
      return { from: todayStart - 29 * dayMs, to: todayEnd };
    case "90d":
      return { from: todayStart - 89 * dayMs, to: todayEnd };
    case "1y":
      return { from: todayStart - 364 * dayMs, to: todayEnd };
    case "all":
    default:
      return { from: firstAtMs ?? todayStart - 364 * dayMs, to: todayEnd };
  }
}

function buildBreakdownList(
  rows: MockUsageRecord[],
  keyFn: (r: MockUsageRecord) => string,
  labelFn: (id: string) => string
): UsageBreakdownItem[] {
  const map = new Map<string, UsageBreakdownItem>();
  let grandTotal = 0;

  for (const r of rows) {
    const id = keyFn(r);
    const total = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    grandTotal += total;
    let item = map.get(id);
    if (!item) {
      item = {
        id,
        label: labelFn(id),
        total_tokens: 0,
        input: 0,
        output: 0,
        reasoning: 0,
        cache_read: 0,
        cache_write: 0,
        requests: 0,
        cost_usd: 0,
        unpriced_tokens: 0,
        share: 0,
      };
      map.set(id, item);
    }
    item.total_tokens += total;
    item.input += r.input;
    item.output += r.output;
    item.reasoning += r.reasoning;
    item.cache_read += r.cache_read;
    item.cache_write += r.cache_write;
    item.requests += r.requests;
    item.cost_usd += r.cost_usd;
    item.unpriced_tokens += r.unpriced_tokens;
  }

  const list = Array.from(map.values()).sort((a, b) => b.total_tokens - a.total_tokens);
  for (const item of list) {
    item.share = grandTotal > 0 ? item.total_tokens / grandTotal : 0;
  }
  return list;
}

function buildMockUsageSummary(query: UsageSummaryQuery): UsageSummaryPayload {
  const tzMin = Number.isFinite(query.tz_offset_minutes)
    ? query.tz_offset_minutes
    : -new Date().getTimezoneOffset();
  const { rows: scopedRows, sourcesUsed } = getEffectiveMockRecords(query.scope);

  // 顶部双摘要卡（hero）与热力图按全局 scope（未下钻前）计算，确保全局脉络稳定
  const nowMs = Date.now();
  const dayMs = 86_400_000;
  const todayStart = getShiftedDayStartUtcMs(nowMs, tzMin);
  const todayKey = formatShiftedDateKey(toShiftedDate(todayStart + 43_200_000, tzMin));

  let firstAtMs: number | null = null;
  for (const r of scopedRows) {
    if (firstAtMs === null || r.at_ms < firstAtMs) firstAtMs = r.at_ms;
  }

  // Hero: 近 30 天每日柱图 + 今日汇总
  const heroDayMap = new Map<string, { tokens: number; cost: number }>();
  const thirtyDaysStart = todayStart - 29 * dayMs;
  for (const r of scopedRows) {
    if (r.at_ms < thirtyDaysStart) continue;
    const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
    const cur = heroDayMap.get(key) ?? { tokens: 0, cost: 0 };
    cur.tokens += r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    cur.cost += r.cost_usd;
    heroDayMap.set(key, cur);
  }
  const daily30d: UsageHeroDayPoint[] = [];
  let last30dTokens = 0;
  let last30dCost = 0;
  let todayTokens = 0;
  let todayCost = 0;
  for (let i = 29; i >= 0; i--) {
    const dMs = todayStart - i * dayMs + 43_200_000;
    const dateKey = formatShiftedDateKey(toShiftedDate(dMs, tzMin));
    const stat = heroDayMap.get(dateKey) ?? { tokens: 0, cost: 0 };
    const isToday = dateKey === todayKey;
    daily30d.push({
      date: dateKey,
      tokens: stat.tokens,
      cost_usd: stat.cost,
      is_today: isToday,
    });
    last30dTokens += stat.tokens;
    last30dCost += stat.cost;
    if (isToday) {
      todayTokens = stat.tokens;
      todayCost = stat.cost;
    }
  }

  // 范围裁剪与下钻过滤
  const { from, to } = resolveMockRangeBounds(
    query.range_preset,
    query.from_ms,
    query.to_ms,
    tzMin,
    firstAtMs
  );

  // 未应用下钻但已应用时间范围的全运行时总量，用于保持运行时下拉始终可选
  const rangeScopedRows = scopedRows.filter((r) => r.at_ms >= from && r.at_ms <= to);

  const filteredRows = rangeScopedRows.filter((r) => {
    if (query.runtime_id && r.runtime_id !== query.runtime_id) return false;
    if (query.model && r.model !== query.model) return false;
    if (query.project_path != null && query.project_path !== "" && r.project_path !== query.project_path) {
      return false;
    }
    if (query.kind && r.kind !== query.kind) return false;
    return true;
  });

  // Totals
  let input = 0;
  let output = 0;
  let reasoning = 0;
  let cacheRead = 0;
  let cacheWrite = 0;
  let cacheWrite1h = 0;
  let requests = 0;
  let unknownRequests = 0;
  let turns = 0;
  let costUsd = 0;
  let unpricedTokens = 0;
  let cacheSavedUsd = 0;
  const activeDaySet = new Set<string>();

  for (const r of filteredRows) {
    input += r.input;
    output += r.output;
    reasoning += r.reasoning;
    cacheRead += r.cache_read;
    cacheWrite += r.cache_write;
    cacheWrite1h += r.cache_write_1h;
    requests += r.requests;
    unknownRequests += r.unknown_requests;
    turns += r.turns;
    costUsd += r.cost_usd;
    unpricedTokens += r.unpriced_tokens;
    cacheSavedUsd += r.cache_saved_usd;
    activeDaySet.add(formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin)));
  }

  const totalTokens = input + output + reasoning + cacheRead + cacheWrite;
  const effectiveSpanDays = Math.max(1, Math.ceil((to - from + 1) / dayMs));

  // 自适应分桶粒度：today -> hour，<= 92 天 -> day，> 92 天 -> week
  const granularity =
    query.range_preset === "today" || effectiveSpanDays <= 2
      ? "hour"
      : effectiveSpanDays <= 92
        ? "day"
        : "week";

  const seriesPoints: UsageSeriesPoint[] = [];
  const bucketIndexByKey = new Map<string, number>();

  if (granularity === "hour") {
    const startBase = getShiftedDayStartUtcMs(from, tzMin);
    for (let h = 0; h < 24; h++) {
      const key = `${pad2(h)}:00`;
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${pad2(h)}:00`,
        start_ms: startBase + h * 3_600_000,
        end_ms: startBase + (h + 1) * 3_600_000 - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const h = toShiftedDate(r.at_ms, tzMin).getUTCHours();
      const pt = seriesPoints[h];
      if (!pt) continue;
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  } else if (granularity === "day") {
    const startDay = getShiftedDayStartUtcMs(from, tzMin);
    const endDay = getShiftedDayStartUtcMs(to, tzMin);
    for (let cursor = startDay; cursor <= endDay; cursor += dayMs) {
      const d = toShiftedDate(cursor + 43_200_000, tzMin);
      const key = formatShiftedDateKey(d);
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${d.getUTCMonth() + 1}/${d.getUTCDate()}`,
        start_ms: cursor,
        end_ms: cursor + dayMs - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
      const idx = bucketIndexByKey.get(key);
      if (idx === undefined) continue;
      const pt = seriesPoints[idx];
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  } else {
    // 按周（周一为起始）分桶
    const getWeekStartUtc = (ms: number): number => {
      const dayStart = getShiftedDayStartUtcMs(ms, tzMin);
      const dow = toShiftedDate(dayStart + 43_200_000, tzMin).getUTCDay();
      const offsetFromMon = (dow + 6) % 7;
      return dayStart - offsetFromMon * dayMs;
    };
    const firstWeek = getWeekStartUtc(from);
    const lastWeek = getWeekStartUtc(to);
    for (let w = firstWeek; w <= lastWeek; w += 7 * dayMs) {
      const d = toShiftedDate(w + 43_200_000, tzMin);
      const key = formatShiftedDateKey(d);
      bucketIndexByKey.set(key, seriesPoints.length);
      seriesPoints.push({
        key,
        label: `${d.getUTCMonth() + 1}/${d.getUTCDate()}`,
        start_ms: w,
        end_ms: w + 7 * dayMs - 1,
        total_tokens: 0,
        requests: 0,
        cost_usd: 0,
        by_runtime: {},
      });
    }
    for (const r of filteredRows) {
      const wStart = getWeekStartUtc(r.at_ms);
      const key = formatShiftedDateKey(toShiftedDate(wStart + 43_200_000, tzMin));
      const idx = bucketIndexByKey.get(key);
      if (idx === undefined) continue;
      const pt = seriesPoints[idx];
      const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
      pt.total_tokens += tok;
      pt.requests += r.requests;
      pt.cost_usd += r.cost_usd;
      pt.by_runtime[r.runtime_id] = (pt.by_runtime[r.runtime_id] ?? 0) + tok;
    }
  }

  let peakTokens = 0;
  let peakLabel: string | null = null;
  let activePeriods = 0;
  let seriesSum = 0;
  for (const pt of seriesPoints) {
    seriesSum += pt.total_tokens;
    if (pt.total_tokens > 0) activePeriods += 1;
    if (pt.total_tokens > peakTokens) {
      peakTokens = pt.total_tokens;
      peakLabel = pt.label;
    }
  }
  const avgTokens = seriesPoints.length > 0 ? seriesSum / seriesPoints.length : 0;

  // Spark 微柱（最多压缩成 24 点）
  const sparkMax = 24;
  const sparkStep = Math.max(1, Math.ceil(seriesPoints.length / sparkMax));
  const spark: UsageSummaryPayload["spark"] = [];
  for (let i = 0; i < seriesPoints.length; i += sparkStep) {
    const slice = seriesPoints.slice(i, i + sparkStep);
    spark.push({
      label: slice[0]?.label ?? "",
      tokens: slice.reduce((a, b) => a + b.total_tokens, 0),
      requests: slice.reduce((a, b) => a + b.requests, 0),
      cost_usd: slice.reduce((a, b) => a + b.cost_usd, 0),
    });
  }

  // by_runtime_totals（降序）
  const runtimeTotalMap = new Map<
    string,
    { runtime_id: string; total_tokens: number; requests: number; cost_usd: number }
  >();
  for (const r of filteredRows) {
    const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    const prev = runtimeTotalMap.get(r.runtime_id) ?? {
      runtime_id: r.runtime_id,
      total_tokens: 0,
      requests: 0,
      cost_usd: 0,
    };
    prev.total_tokens += tok;
    prev.requests += r.requests;
    prev.cost_usd += r.cost_usd;
    runtimeTotalMap.set(r.runtime_id, prev);
  }
  const byRuntimeTotals = Array.from(runtimeTotalMap.values()).sort(
    (a, b) => b.total_tokens - a.total_tokens
  );

  // Breakdowns
  const breakdowns = {
    models: buildBreakdownList(filteredRows, (r) => r.model || "unknown", (id) => id),
    projects: buildBreakdownList(
      filteredRows,
      (r) => r.project_path || "",
      (id) => id || "未归属项目"
    ),
    runtimes: buildBreakdownList(filteredRows, (r) => r.runtime_id, (id) => id),
    kinds: buildBreakdownList(filteredRows, (r) => r.kind, (id) => id),
  };

  // 近 12 个月活动热力图（应用除时间范围外的筛选条件，保持 52 周完整上下文）
  const heatmapFiltered = scopedRows.filter((r) => {
    if (query.runtime_id && r.runtime_id !== query.runtime_id) return false;
    if (query.model && r.model !== query.model) return false;
    if (query.project_path != null && query.project_path !== "" && r.project_path !== query.project_path) {
      return false;
    }
    if (query.kind && r.kind !== query.kind) return false;
    return true;
  });

  const heatStart = todayStart - 364 * dayMs;
  const heatMap = new Map<string, { tokens: number; requests: number; cost: number }>();
  for (const r of heatmapFiltered) {
    if (r.at_ms < heatStart) continue;
    const key = formatShiftedDateKey(toShiftedDate(r.at_ms, tzMin));
    const cur = heatMap.get(key) ?? { tokens: 0, requests: 0, cost: 0 };
    cur.tokens += r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    cur.requests += r.requests;
    cur.cost += r.cost_usd;
    heatMap.set(key, cur);
  }
  const nonZeroDayTokens = Array.from(heatMap.values())
    .map((v) => v.tokens)
    .filter((v) => v > 0)
    .sort((a, b) => a - b);
  const quantile = (q: number): number => {
    if (nonZeroDayTokens.length === 0) return 0;
    const idx = Math.min(
      nonZeroDayTokens.length - 1,
      Math.floor(nonZeroDayTokens.length * q)
    );
    return nonZeroDayTokens[idx];
  };
  const q1 = quantile(0.25);
  const q2 = quantile(0.5);
  const q3 = quantile(0.8);

  const activity12m: UsageActivityDay[] = [];
  for (let i = 364; i >= 0; i--) {
    const dMs = todayStart - i * dayMs + 43_200_000;
    const d = toShiftedDate(dMs, tzMin);
    const dateKey = formatShiftedDateKey(d);
    const stat = heatMap.get(dateKey) ?? { tokens: 0, requests: 0, cost: 0 };
    let level = 0;
    if (stat.tokens > 0) {
      if (stat.tokens <= q1) level = 1;
      else if (stat.tokens <= q2) level = 2;
      else if (stat.tokens <= q3) level = 3;
      else level = 4;
    }
    activity12m.push({
      date: dateKey,
      weekday: (d.getUTCDay() + 6) % 7,
      total_tokens: stat.tokens,
      requests: stat.requests,
      cost_usd: stat.cost,
      level,
      is_today: dateKey === todayKey,
    });
  }

  // 24 小时分布 + 自动计算连续 4 小时高峰窗口
  const hours: UsageHourBucket[] = Array.from({ length: 24 }, (_, hour) => ({
    hour,
    total_tokens: 0,
    requests: 0,
    cost_usd: 0,
    share: 0,
  }));
  let hourlyGrandTotal = 0;
  for (const r of filteredRows) {
    const h = toShiftedDate(r.at_ms, tzMin).getUTCHours();
    const tok = r.input + r.output + r.reasoning + r.cache_read + r.cache_write;
    hours[h].total_tokens += tok;
    hours[h].requests += r.requests;
    hours[h].cost_usd += r.cost_usd;
    hourlyGrandTotal += tok;
  }
  for (const b of hours) {
    b.share = hourlyGrandTotal > 0 ? b.total_tokens / hourlyGrandTotal : 0;
  }

  const windowSize = 4;
  let peakStart = 14;
  let peakEnd = 17;
  let peakWindowTokens = 0;
  for (let start = 0; start <= 24 - windowSize; start++) {
    let sum = 0;
    for (let k = 0; k < windowSize; k++) {
      sum += hours[start + k].total_tokens;
    }
    if (sum > peakWindowTokens) {
      peakWindowTokens = sum;
      peakStart = start;
      peakEnd = start + windowSize - 1;
    }
  }

  return {
    hero: {
      today_tokens: todayTokens,
      today_cost_usd: todayCost,
      last_30d_tokens: last30dTokens,
      last_30d_cost_usd: last30dCost,
      daily_30d: daily30d,
    },
    range: {
      preset: query.range_preset,
      from_ms: from,
      to_ms: to,
      first_at_ms: firstAtMs,
      prices_as_of: MOCK_PRICES_AS_OF,
    },
    totals: {
      input,
      output,
      reasoning,
      cache_read: cacheRead,
      cache_write: cacheWrite,
      cache_write_1h: cacheWrite1h,
      total_tokens: totalTokens,
      requests,
      unknown_requests: unknownRequests,
      turns,
      cost_usd: costUsd,
      unpriced_tokens: unpricedTokens,
      cache_saved_usd: cacheSavedUsd,
      cache_share: totalTokens > 0 ? cacheRead / totalTokens : 0,
      active_days: activeDaySet.size,
      span_days: effectiveSpanDays,
    },
    spark,
    series: {
      granularity,
      points: seriesPoints,
      avg_tokens: avgTokens,
      active_periods: activePeriods,
      total_periods: seriesPoints.length,
      peak_label: peakLabel,
      peak_tokens: peakTokens,
    },
    by_runtime_totals: byRuntimeTotals,
    breakdowns,
    activity_12m: activity12m,
    hourly: {
      hours,
      peak_start: peakStart,
      peak_end: peakEnd,
      peak_tokens: peakWindowTokens,
      peak_share: hourlyGrandTotal > 0 ? peakWindowTokens / hourlyGrandTotal : 0,
    },
    sources_used: sourcesUsed,
  };
}

function buildMockUsageStatus(): UsageStatusPayload {
  const all = getMockUsageRecords();
  const disabledSet = new Set(mockUsageSettings.disabled_runtimes);
  let globalFirst: number | null = null;

  const sources: UsageLogSourceStatus[] = ALL_MOCK_LOG_SOURCES.map((spec) => {
    const rtRows = all.filter((r) => r.source === "log" && r.runtime_id === spec.runtime_id);
    const customPaths = mockUsageSettings.custom_paths[spec.runtime_id] ?? [];
    const enabled = mockUsageSettings.scan_local_logs && !disabledSet.has(spec.runtime_id);

    let firstAt: number | null = null;
    let lastAt: number | null = null;
    let reqs = 0;
    for (const r of rtRows) {
      reqs += r.requests;
      if (firstAt === null || r.at_ms < firstAt) firstAt = r.at_ms;
      if (lastAt === null || r.at_ms > lastAt) lastAt = r.at_ms;
    }
    if (firstAt !== null && (globalFirst === null || firstAt < globalFirst)) {
      globalFirst = firstAt;
    }

    const status = !enabled
      ? "disabled"
      : spec.discovered || customPaths.length > 0
        ? "discovered"
        : "not_found";

    return {
      runtime_id: spec.runtime_id,
      enabled,
      status,
      default_paths: spec.default_paths,
      custom_paths: customPaths,
      matched_files: enabled ? spec.files + customPaths.length * 3 : 0,
      imported_requests: enabled ? reqs : 0,
      first_at_ms: enabled ? firstAt : null,
      last_at_ms: enabled ? lastAt : null,
      last_scan_at_ms: enabled ? mockUsageLastScanAtMs : null,
      error: null,
    };
  });

  return {
    enabled: mockUsageSettings.scan_local_logs,
    scanning: false,
    scan_progress: null,
    last_scan_at_ms: mockUsageLastScanAtMs,
    first_at_ms: globalFirst,
    settings: {
      scan_local_logs: mockUsageSettings.scan_local_logs,
      disabled_runtimes: [...mockUsageSettings.disabled_runtimes],
      custom_paths: Object.fromEntries(
        Object.entries(mockUsageSettings.custom_paths).map(([k, v]) => [k, [...v]])
      ),
    },
    sources,
  };
}

function buildMockUsageExport(format: ExportFormat, query: UsageSummaryQuery): string {
  const summary = buildMockUsageSummary(query);
  if (format === "json") {
    return JSON.stringify(
      {
        exported_at: new Date().toISOString(),
        query,
        range: summary.range,
        totals: summary.totals,
        breakdowns: summary.breakdowns,
        series: summary.series,
      },
      null,
      2
    );
  }
  const escapeCsv = (val: string | number): string => {
    const s = String(val);
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const header = [
    "周期",
    "开始时间戳(ms)",
    "结束时间戳(ms)",
    "总Token",
    "请求数",
    "估算费用(USD)",
  ];
  const lines = [
    header.map(escapeCsv).join(","),
    ...summary.series.points.map((pt) =>
      [
        pt.label,
        pt.start_ms,
        pt.end_ms,
        pt.total_tokens,
        pt.requests,
        pt.cost_usd.toFixed(4),
      ]
        .map(escapeCsv)
        .join(",")
    ),
  ];
  return `\uFEFF${lines.join("\n")}\n`;
}
