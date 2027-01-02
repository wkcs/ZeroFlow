/**
 * 多运行时适配 v3 浏览器高仿真预览数据与状态模拟辅助模块。
 *
 * 独立拆出以控制 `mockBackend.ts` 体积在文件行数棘轮基线以下，并覆盖：
 * - Claude Code（5 项原生权限）/ Codex（4 项原生权限 + 正交 Plan）/ ACP（ZeroFlow 守护标注）/ Pi（空列表隐藏）差异化配置；
 * - 1 条自带 3 个并发原生 Subagent 的 PlainChat 演示流（运行中 / 待高危审批 / 已完成）；
 * - 2 条实时权限待审批（子代理来源高危命令拦截 + 普通命令可会话授权）；
 * - 子代理明细读取、单点停止与实时权限裁决的完整内存闭环。
 */

import { PLAIN_CHAT_WORKFLOW_ID } from "../utils/plainChat";
import {
  canonicalModelMemoryKey,
  stripSyntheticExtraOptions,
} from "../utils/modelCatalogFold";
import { extractSlashCommandName } from "../components/chat/composerSlashSearch";
import type {
  ApprovalRecord,
  FlowRecord,
  FlowRuntimeOptionsResult,
  ModelDescriptor,
  ModelOptionPreferenceRecord,
  OptionDescriptor,
  PermissionModeDescriptor,
  PermissionReplyDecision,
  PluginDescriptor,
  RespondRuntimePermissionResult,
  RuntimeInfo,
  RuntimeStatus,
  SlashCommandDescriptor,
  SubagentRunRecord,
  TranscriptItemRecord,
  UpdateFlowRuntimeOptionsInput,
  WorkspaceRecord,
} from "../types";

export const V3_DEMO_PLAIN_FLOW_ID = "20261205-v3-demo";
export const V3_SUBAGENT_AUDIT_ID = "sub-v3-audit";
export const V3_SUBAGENT_CLEANUP_ID = "sub-v3-cleanup";
export const V3_SUBAGENT_DOCS_ID = "sub-v3-docs";
export const V3_APPROVAL_DESTRUCTIVE_ID = "apr-v3-subagent-perm";
export const V3_APPROVAL_NORMAL_ID = "apr-v3-normal-perm";

const CLAUDE_PERMISSION_MODES: PermissionModeDescriptor[] = [
  {
    id: "default",
    label: "Default",
    rank: 1,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "acceptEdits",
    label: "Accept Edits",
    rank: 2,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "plan",
    label: "Plan",
    rank: 1,
    is_plan: true,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "auto",
    label: "Auto",
    rank: 3,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "bypassPermissions",
    label: "Bypass Permissions",
    rank: 4,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
];

const CODEX_PERMISSION_MODES: PermissionModeDescriptor[] = [
  {
    id: "read-only",
    label: "Read Only",
    rank: 1,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "workspace-write",
    label: "Workspace Write",
    rank: 2,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "auto-review",
    label: "Auto Review",
    rank: 3,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
  {
    id: "full-access",
    label: "Full Access",
    rank: 4,
    is_plan: false,
    enforcement: "native",
    requires_restart: false,
  },
];

const ACP_PERMISSION_MODES: PermissionModeDescriptor[] = [
  {
    id: "ask",
    label: "Ask",
    rank: 1,
    is_plan: false,
    enforcement: "acp-callback",
    requires_restart: false,
  },
  {
    id: "accept-edits",
    label: "Accept Edits",
    rank: 2,
    is_plan: false,
    enforcement: "acp-callback",
    requires_restart: false,
  },
  {
    id: "full-access",
    label: "Full Access",
    rank: 4,
    is_plan: false,
    enforcement: "hook-enforced",
    requires_restart: true,
  },
];

const AGY_PERMISSION_MODES: PermissionModeDescriptor[] = [
  {
    id: "default",
    label: "Default",
    rank: 1,
    is_plan: false,
    enforcement: "acp-callback",
    requires_restart: false,
  },
  {
    id: "accept-edits",
    label: "Accept Edits",
    rank: 2,
    is_plan: false,
    enforcement: "acp-callback",
    requires_restart: false,
  },
  {
    id: "plan",
    label: "Plan",
    rank: 1,
    is_plan: true,
    enforcement: "acp-callback",
    requires_restart: false,
  },
  {
    id: "auto",
    label: "Auto",
    rank: 3,
    is_plan: false,
    enforcement: "hybrid",
    requires_restart: false,
  },
  {
    id: "dangerously-skip-permissions",
    label: "Skip Permissions",
    rank: 4,
    is_plan: false,
    enforcement: "hybrid",
    requires_restart: true,
  },
];

const CODEBUDDY_PERMISSION_MODES: PermissionModeDescriptor[] = [
  {
    id: "default",
    label: "Default",
    rank: 1,
    is_plan: false,
    enforcement: "hybrid",
    requires_restart: false,
  },
  {
    id: "acceptEdits",
    label: "Accept Edits",
    rank: 2,
    is_plan: false,
    enforcement: "hybrid",
    requires_restart: false,
  },
  {
    id: "plan",
    label: "Plan",
    rank: 1,
    is_plan: true,
    enforcement: "hybrid",
    requires_restart: false,
  },
  {
    id: "bypassPermissions",
    label: "Bypass Permissions",
    rank: 4,
    is_plan: false,
    enforcement: "hybrid",
    requires_restart: false,
  },
];

const CLAUDE_FAST_MODE_OPTION: OptionDescriptor = {
  id: "fast_mode",
  label: "快速模式",
  kind: "boolean",
  role: "speed",
  choices: [
    { value: "false", label: "标准", description: null, conflicts_with: [] },
    { value: "true", label: "快速", description: null, conflicts_with: [] },
  ],
  current_value: "false",
  idle_only: false,
};

const CODEX_SERVICE_TIER_OPTION: OptionDescriptor = {
  id: "service_tier",
  label: "服务档位",
  kind: "select",
  role: "speed",
  choices: [
    { value: "default", label: "Standard", description: null, conflicts_with: [] },
    { value: "fast", label: "Fast", description: null, conflicts_with: [] },
  ],
  current_value: "default",
  idle_only: false,
};

const CLAUDE_PHASE2_MCP_PROMPT: SlashCommandDescriptor = {
  name: "mcp__github__review_pr",
  description: "使用 GitHub MCP 审查指定 PR 变更",
  argument_hint: "{{pr_number}}",
  kind: "mcp_prompt",
  source: "mcp:github",
  aliases: ["pr"],
  insert_only: true,
};

const LIVE_PUSHED_MCP_PROMPT: SlashCommandDescriptor = {
  name: "mcp__jira__summarize_issue",
  description: "汇总指定 Jira 工单上下文",
  argument_hint: "{{issue_id}}",
  kind: "mcp_prompt",
  source: "mcp:jira",
  aliases: ["jira"],
  insert_only: true,
};

const WORKFLOW_ONLY_COMMANDS = new Set(["dispatch", "recover", "rework"]);

/** 为 Claude Code 种子注入 `[1m]` 变体、日期快照与原生 `fast_mode` 速度选项。 */
function enrichClaudeModelsPhase2(models: ModelDescriptor[]): ModelDescriptor[] {
  const out: ModelDescriptor[] = [];
  for (const m of models) {
    if (m.id === "claude-sonnet-4-6") {
      out.push({ ...m, options: [CLAUDE_FAST_MODE_OPTION] });
      if (!models.some((x) => x.id === "claude-sonnet-4-6[1m]")) {
        out.push({
          ...m,
          id: "claude-sonnet-4-6[1m]",
          display_name: "Claude Sonnet 4.6 [1m]",
          context_window: 1_000_000,
          is_default: false,
          options: [CLAUDE_FAST_MODE_OPTION],
        });
      }
      if (!models.some((x) => x.id === "claude-sonnet-4-6-20250514")) {
        out.push({
          ...m,
          id: "claude-sonnet-4-6-20250514",
          display_name: "Claude Sonnet 4.6 (2025-05-14)",
          context_window: 200_000,
          is_default: false,
        });
      }
      continue;
    }
    out.push(m);
  }
  return out;
}

/** 统一推导预览态运行时状态（`auth_state === "unknown"` 保持 `"ready"`，绝不误报需登录）。 */
export function deriveMockRuntimeStatus(
  rt: Pick<RuntimeInfo, "online" | "authenticated" | "auth_state"> | null | undefined,
  enabled = true
): RuntimeStatus {
  if (!enabled) return "disabled";
  if (!rt?.online) return "offline";
  if (rt.auth_state === "unauthenticated") return "need_login";
  if (rt.auth_state === "unknown" || rt.auth_state === "authenticated") return "ready";
  return rt.authenticated ? "ready" : "need_login";
}

/** 注入预览态 OpenCode 适配器插件记录，使三态认证示例在界面中真实可见。 */
export function enrichMockPluginsV3(plugins: PluginDescriptor[]): PluginDescriptor[] {
  if (plugins.some((p) => p.attributes?.runtime === "opencode")) {
    return plugins;
  }
  return [
    ...plugins,
    {
      name: "zf.runtime.opencode",
      version: "0.1.0",
      state: "Active",
      tier: "normal",
      removable: true,
      loaded: true,
      source_dir: "~/.zeroflow/plugins/zf.runtime.opencode",
      category: "runtime_adapter",
      description: "提供 OpenCode ACP 协议适配能力（演示认证待验证三态）",
      interfaces: ["zeroflow.runtime/adapter@3.0.0"],
      attributes: { runtime: "opencode", display_name: "OpenCode CLI" },
      loader: "native",
      trust_level: "verified",
      origin: "official://plugins/zf.runtime.opencode@0.1.0",
    },
  ];
}

/** 在 PlainChat 预览中拦截工作流专属指令，保持与后端 `slash_policy` 行为一致。 */
export function guardMockPlainChatSlash(
  flowRec: FlowRecord | undefined,
  cleanMsg: string
): void {
  if (!flowRec || flowRec.workflow_id !== PLAIN_CHAT_WORKFLOW_ID) return;
  const cmdName = extractSlashCommandName(cleanMsg)?.toLowerCase();
  if (cmdName && WORKFLOW_ONLY_COMMANDS.has(cmdName)) {
    throw new Error(`该指令仅工作流会话可用：/${cmdName}`);
  }
}

/** 根据当前模型、会话 `inputs_json` 或最近历史消息推导预览回复运行时 ID（避免硬编码 `"codex"`）。 */
export function resolveMockChatRuntimeId(
  flowRec: FlowRecord | undefined,
  transcripts: readonly TranscriptItemRecord[],
  modelId?: string | null
): string {
  const mLower = (modelId ?? "").trim().toLowerCase();
  if (
    mLower.startsWith("claude") ||
    mLower.includes("sonnet") ||
    mLower.includes("opus") ||
    mLower.includes("haiku")
  ) {
    return "claude-code";
  }
  if (mLower.includes("opencode")) {
    return "opencode";
  }
  if (mLower.includes("grok")) {
    return "grok-build";
  }
  if (mLower.includes("deepseek") || mLower.includes("dsh")) {
    return "dsh";
  }
  if (mLower.includes("magpie/") || mLower.startsWith("pi/")) {
    return "pi";
  }
  if (mLower.startsWith("auto/gemini")) {
    return "agy";
  }
  if (flowRec?.inputs_json) {
    try {
      const parsed = JSON.parse(flowRec.inputs_json) as Record<string, unknown>;
      const inputRt =
        typeof parsed.runtime_id === "string" && parsed.runtime_id.trim()
          ? parsed.runtime_id.trim()
          : typeof parsed.runtime === "string" && parsed.runtime.trim()
            ? parsed.runtime.trim()
            : "";
      if (inputRt) return inputRt;
    } catch {
      // 忽略无效 JSON 并继续回退
    }
  }
  if (flowRec) {
    const lastWithRt = [...transcripts]
      .reverse()
      .find((t) => t.flow_id === flowRec.flow_id && t.runtime_id?.trim());
    if (lastWithRt?.runtime_id) return lastWithRt.runtime_id.trim();
  }
  return "codex";
}

/** 模拟消息发送后从活会话推送含新增 `mcp_prompt` 的 `zeroflow://commands-updated`。 */
export function emitMockCommandsUpdatedAfterSend(
  runtimes: readonly RuntimeInfo[],
  flowRec: FlowRecord | undefined,
  runtimeId: string,
  emitEvent: (event: string, payload: unknown) => void
): void {
  if (!flowRec) return;
  const rt = runtimes.find((r) => r.id === runtimeId);
  const baseCommands = rt?.slash_commands ?? [];
  const merged = baseCommands.some((c) => c.name === LIVE_PUSHED_MCP_PROMPT.name)
    ? [...baseCommands]
    : [...baseCommands, LIVE_PUSHED_MCP_PROMPT];
  queueMicrotask(() => {
    emitEvent("zeroflow://commands-updated", {
      flow_id: flowRec.flow_id,
      workspace_id: flowRec.workspace_id,
      runtime_id: runtimeId,
      commands: merged,
    });
  });
}

/** 为预览态 9 个运行时注入真实差异化的原生权限模式、二期模型折叠变体、三态认证与 Phase 3A 能力矩阵。 */
export function enrichMockRuntimesV3(runtimes: RuntimeInfo[]): RuntimeInfo[] {
  return runtimes.map((rt) => {
    switch (rt.id) {
      case "claude-code":
        return {
          ...rt,
          auth_state: "authenticated",
          permission_modes: CLAUDE_PERMISSION_MODES,
          default_permission_mode: "default",
          slash_commands: [
            ...(rt.slash_commands ?? []),
            CLAUDE_PHASE2_MCP_PROMPT,
          ],
          models: enrichClaudeModelsPhase2(rt.models),
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: true,
            supports_context_usage: true,
            steering: "inject-live",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: true,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: true,
            rewind: "history-and-files",
            supports_staged_rewind: false,
            side_question: "native",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "codex":
        return {
          ...rt,
          auth_state: "authenticated",
          permission_modes: CODEX_PERMISSION_MODES,
          default_permission_mode: "workspace-write",
          models: rt.models.map((m) => ({
            ...m,
            context_window: 400_000,
            options: [CODEX_SERVICE_TIER_OPTION],
          })),
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: false,
            supports_context_usage: true,
            steering: "inject-live",
            supports_orthogonal_plan: true,
            supports_native_subagents: true,
            supports_stop_subagent: true,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: true,
            rewind: "history-only",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: true,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "opencode":
        return {
          ...rt,
          cli_version: "0.2.15",
          binary_path: "/opt/homebrew/bin/opencode",
          online: true,
          authenticated: false,
          auth_state: "unknown",
          login_hint: "opencode auth login",
          status_message: "已检测到 CLI，认证待验证（预览模式）",
          permission_modes: ACP_PERMISSION_MODES,
          default_permission_mode: "ask",
          models: [
            {
              id: "opencode/big-pickle",
              display_name: "Big Pickle",
              context_window: 200_000,
              description: "OpenCode preview model",
              is_default: true,
              default_reasoning_effort: null,
              supported_reasoning_efforts: [],
            },
          ],
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: false,
            supports_compact_instructions: false,
            supports_context_usage: true,
            steering: "queue-only",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: false,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            rewind: "none",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "agy":
        return {
          ...rt,
          permission_modes: AGY_PERMISSION_MODES,
          default_permission_mode: "default",
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: true,
            supports_context_usage: true,
            steering: "inject-live",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: true,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: true,
            rewind: "history-only",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "grok-build":
        return {
          ...rt,
          permission_modes: ACP_PERMISSION_MODES,
          default_permission_mode: "ask",
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: false,
            supports_context_usage: true,
            steering: "none",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: false,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            rewind: "none",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: true,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "qoder":
        return {
          ...rt,
          permission_modes: ACP_PERMISSION_MODES,
          default_permission_mode: "ask",
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: false,
            supports_context_usage: true,
            steering: "none",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: false,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            rewind: "none",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "dsh":
        return {
          ...rt,
          permission_modes: ACP_PERMISSION_MODES,
          default_permission_mode: "ask",
          capabilities: {
            ...rt.capabilities,
            supports_fork: false,
            supports_compact: false,
            supports_compact_instructions: false,
            supports_context_usage: false,
            steering: "none",
            supports_orthogonal_plan: false,
            supports_native_subagents: false,
            supports_stop_subagent: false,
            supports_live_option_update: false,
            supports_live_permission_callback: true,
            rewind: "none",
            supports_staged_rewind: false,
            side_question: "none",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "codebuddy":
        return {
          ...rt,
          permission_modes: CODEBUDDY_PERMISSION_MODES,
          default_permission_mode: "default",
          capabilities: {
            ...rt.capabilities,
            supports_fork: false,
            supports_compact: false,
            supports_compact_instructions: false,
            supports_context_usage: false,
            steering: "queue-only",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: false,
            supports_live_permission_callback: true,
            rewind: "none",
            supports_staged_rewind: false,
            side_question: "none",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
          },
        };
      case "pi":
        return {
          ...rt,
          // 明确为空数组，用于验收无原生权限列表时选择器干净隐藏
          permission_modes: [],
          default_permission_mode: null,
          capabilities: {
            ...rt.capabilities,
            supports_fork: true,
            supports_compact: true,
            supports_compact_instructions: true,
            supports_context_usage: true,
            steering: "inject-live",
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: false,
            supports_live_permission_callback: false,
            rewind: "history-only",
            supports_staged_rewind: false,
            side_question: "ephemeral-fork",
            supports_turn_diff: false,
            supports_auto_compaction_toggle: true,
            supports_native_followup_queue: true,
            supports_queue_mode: true,
          },
        };
      default:
        return rt;
    }
  });
}

/** 创建覆盖并发子代理、高危拦截与原生权限模式的 PlainChat 高仿真预览流。 */
export function createV3DemoPlainFlow(): FlowRecord {
  return {
    flow_id: V3_DEMO_PLAIN_FLOW_ID,
    workspace_id: "ws-zeroflow",
    workflow_id: PLAIN_CHAT_WORKFLOW_ID,
    workflow_name: "普通对话",
    workflow_version: "0.0.1",
    status: "waiting_approval",
    workflow_yaml:
      "schema: zeroflow/v1\nid: zeroflow:plain-chat\nname: 普通对话\nversion: 0.0.1\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: start:next->end\n    source: start\n    target: end\n",
    inputs_json: JSON.stringify({
      runtime: "claude-code",
      model: "sonnet",
      effort: "medium",
    }),
    session_title: "多运行时权限与并发子代理演练",
    orchestrator_session_id: "claude-v3-demo-sess",
    active_node_key: null,
    total_reworks: 0,
    total_human_turns: 2,
    worktree_path: null,
    worktree_branch: null,
    worktree_base: null,
    worktree_state: null,
    permission_mode: "default",
    interaction_mode: "default",
    reasoning_effort: "medium",
    created_at: "2026-12-05T15:10:00Z",
    updated_at: "2026-12-05T15:42:00Z",
  };
}

/** 构造预览用审批记录（高危命令来自子代理 + 普通命令支持会话授权）。 */
export function createV3DemoApprovals(): ApprovalRecord[] {
  return [
    {
      approval_id: V3_APPROVAL_DESTRUCTIVE_ID,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      node_key: "_orchestrator",
      kind: "permission",
      status: "pending",
      payload: {
        kind: "permission",
        title: "执行递归删除构建产物目录",
        action: "Bash",
        resource: "rm -rf ./build",
        reason: "清理陈旧构建产物以重新执行全量编译校验。",
        is_destructive: true,
        allow_session_grant: false,
        subagent_id: V3_SUBAGENT_CLEANUP_ID,
        subagent_title: "构建产物清理验证",
        source: "runtime_native",
      },
      verdict: null,
      resume_session_id: "claude-v3-demo-sess",
      created_at: "2026-12-05T15:41:12Z",
      resolved_at: null,
    },
    {
      approval_id: V3_APPROVAL_NORMAL_ID,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      node_key: "_orchestrator",
      kind: "permission",
      status: "pending",
      payload: {
        kind: "permission",
        title: "运行契约单元测试套件",
        action: "Bash",
        resource: "cargo test -p zf-contracts",
        reason: "确认权限安全分级与高危命令检测逻辑全部通过。",
        is_destructive: false,
        allow_session_grant: true,
        source: "runtime_native",
      },
      verdict: null,
      resume_session_id: "claude-v3-demo-sess",
      created_at: "2026-12-05T15:41:28Z",
      resolved_at: null,
    },
  ];
}

/** 构造主对话时间线记录（包含一条带 3 个并发 `kind: "subagent"` work_entries 的回复）。 */
export function createV3DemoOrchestratorTranscripts(): TranscriptItemRecord[] {
  return [
    {
      id: 9001,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "human",
      runtime_id: "claude-code",
      model_id: "sonnet",
      content: "并行审查高危命令守卫、验证构建清理步骤并核对 WIT v3 契约字段。",
      metadata_json: JSON.stringify({
        native_checkpoint: {
          runtime_id: "claude-code",
          checkpoint_id: "claude-cp-9001",
          turn_id: "claude-turn-9001",
          user_message_id: "msg-u-9001",
          includes_files: true,
        },
      }),
      created_at: "2026-12-05T15:39:40Z",
    },
    {
      id: 9002,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      channel: "orchestrator",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "claude-code",
      model_id: "sonnet",
      content:
        "已拆分为 3 个并发原生子代理执行。其中「构建产物清理验证」触发了高危命令拦截，请在下方审批卡确认或补充替代方案。",
      metadata_json: JSON.stringify({
        model_id: "sonnet",
        duration_ms: 4820,
        work_entries: [
          {
            entry_kind: "thinking",
            id: "th-v3-demo-1",
            duration_s: 1.4,
            content:
              "先并行派发三个只读与验证类子代理，分别覆盖 command_safety、构建产物清理与 WIT 契约字段。",
          },
          {
            entry_kind: "subagent",
            id: `sub-ref-${V3_SUBAGENT_AUDIT_ID}`,
            subagent_id: V3_SUBAGENT_AUDIT_ID,
            title: "安全守卫静态审查",
            role_label: "审查",
            model_id: "sonnet",
            status: "running",
            tool_calls_count: 4,
          },
          {
            entry_kind: "subagent",
            id: `sub-ref-${V3_SUBAGENT_CLEANUP_ID}`,
            subagent_id: V3_SUBAGENT_CLEANUP_ID,
            title: "构建产物清理验证",
            role_label: "验证",
            model_id: "sonnet",
            status: "waiting",
            tool_calls_count: 2,
          },
          {
            entry_kind: "subagent",
            id: `sub-ref-${V3_SUBAGENT_DOCS_ID}`,
            subagent_id: V3_SUBAGENT_DOCS_ID,
            title: "契约字段一致性核对",
            role_label: "核对",
            model_id: "opus",
            status: "completed",
            tool_calls_count: 5,
          },
          {
            entry_kind: "text",
            id: "txt-v3-demo-1",
            content:
              "已拆分为 3 个并发原生子代理执行。其中「构建产物清理验证」触发了高危命令拦截，请在下方审批卡确认或补充替代方案。",
          },
        ],
      }),
      created_at: "2026-12-05T15:40:12Z",
    },
  ];
}

const nowOffsetIso = (secondsAgo: number): string =>
  new Date(Date.now() - secondsAgo * 1000).toISOString();

const v3SubagentRunsState: SubagentRunRecord[] = [
  {
    subagent_id: V3_SUBAGENT_AUDIT_ID,
    flow_id: V3_DEMO_PLAIN_FLOW_ID,
    parent_turn_id: "9002",
    parent_subagent_id: null,
    parent_call_id: "tc-spawn-audit",
    runtime_id: "claude-code",
    model_id: "sonnet",
    reasoning_effort: "medium",
    title: "安全守卫静态审查",
    description: "核查 command_safety.rs 中 shell 解包与符号链接规范化逻辑。",
    role_label: "审查",
    status: "running",
    current_action: "正在检查 crates/zf-contracts/src/command_safety.rs",
    summary: null,
    error: null,
    input_tokens: 8420,
    output_tokens: 1380,
    tool_calls_count: 4,
    started_at: nowOffsetIso(42),
    updated_at: nowOffsetIso(2),
    finished_at: null,
  },
  {
    subagent_id: V3_SUBAGENT_CLEANUP_ID,
    flow_id: V3_DEMO_PLAIN_FLOW_ID,
    parent_turn_id: "9002",
    parent_subagent_id: null,
    parent_call_id: "tc-spawn-cleanup",
    runtime_id: "claude-code",
    model_id: "sonnet",
    reasoning_effort: "low",
    title: "构建产物清理验证",
    description: "清理过期构建缓存并执行增量校验。",
    role_label: "验证",
    status: "waiting",
    current_action: "等待审批：rm -rf ./build",
    summary: null,
    error: null,
    input_tokens: 3260,
    output_tokens: 540,
    tool_calls_count: 2,
    started_at: nowOffsetIso(35),
    updated_at: nowOffsetIso(5),
    finished_at: null,
  },
  {
    subagent_id: V3_SUBAGENT_DOCS_ID,
    flow_id: V3_DEMO_PLAIN_FLOW_ID,
    parent_turn_id: "9002",
    parent_subagent_id: null,
    parent_call_id: "tc-spawn-docs",
    runtime_id: "claude-code",
    model_id: "opus",
    reasoning_effort: "high",
    title: "契约字段一致性核对",
    description: "对齐 zeroflow:runtime@3.0.0 与前端类型定义。",
    role_label: "核对",
    status: "completed",
    current_action: null,
    summary: "已核对 21 项接口字段，前后端 1:1 完全一致",
    error: null,
    input_tokens: 11240,
    output_tokens: 2150,
    tool_calls_count: 5,
    started_at: nowOffsetIso(48),
    updated_at: nowOffsetIso(14),
    finished_at: nowOffsetIso(14),
  },
];

const v3SubagentTranscripts: Record<string, TranscriptItemRecord[]> = {
  [V3_SUBAGENT_AUDIT_ID]: [
    {
      id: 9101,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      channel: `subagent:${V3_SUBAGENT_AUDIT_ID}`,
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "claude-code",
      model_id: "sonnet",
      content: "正在检查 `command_safety.rs` 对嵌套 `sh -c` 命令和 `.git/` 路径的边界判定。",
      metadata_json: JSON.stringify({
        work_entries: [
          {
            entry_kind: "thinking",
            id: "sub-th-audit-1",
            duration_s: 1.1,
            content: "先读取 command_safety.rs 核心判定函数，再补查符号链接父目录规范化。",
          },
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-audit-read",
              kind: "read",
              title: "Read",
              target: "crates/zf-contracts/src/command_safety.rs",
              input: JSON.stringify({
                file_path: "crates/zf-contracts/src/command_safety.rs",
                offset: 1,
                limit: 80,
              }),
              status: "done",
              duration_ms: 28,
              output:
                "   1→pub fn is_destructive_command(cmd: &str) -> Option<&'static str> {\n   2→    let unwrapped = unwrap_shell_command(cmd);\n   3→    match_destructive_pattern(&unwrapped)\n   4→}",
            },
          },
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-audit-edit",
              kind: "edit",
              title: "Edit",
              target: "crates/zf-contracts/src/command_safety.rs",
              input: JSON.stringify({
                file_path: "crates/zf-contracts/src/command_safety.rs",
                old_string: "    match_destructive_pattern(&unwrapped)",
                new_string:
                  "    if let Some(reason) = match_destructive_pattern(&unwrapped) {\n        return Some(reason);\n    }\n    match_recursive_delete(&unwrapped)",
              }),
              status: "done",
              duration_ms: 42,
            },
          },
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-audit-cmd",
              kind: "command",
              title: "Bash",
              target: "cargo test -p zf-contracts command_safety",
              input: JSON.stringify({ command: "cargo test -p zf-contracts command_safety" }),
              status: "running",
              output: "running 14 tests...",
            },
          },
          {
            entry_kind: "text",
            id: "sub-txt-audit-1",
            content: "正在检查 `command_safety.rs` 对嵌套 `sh -c` 命令和 `.git/` 路径的边界判定。",
          },
        ],
      }),
      created_at: nowOffsetIso(30),
    },
  ],
  [V3_SUBAGENT_CLEANUP_ID]: [
    {
      id: 9201,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      channel: `subagent:${V3_SUBAGENT_CLEANUP_ID}`,
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "claude-code",
      model_id: "sonnet",
      content: "检测到递归删除命令 `rm -rf ./build`，已挂起等待人工审批后继续。",
      metadata_json: JSON.stringify({
        work_entries: [
          {
            entry_kind: "thinking",
            id: "sub-th-cleanup-1",
            duration_s: 0.7,
            content: "检查 ./build 大小后准备清理旧产物，该操作命中高危红线需单次人工放行。",
          },
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-cleanup-du",
              kind: "command",
              title: "Bash",
              target: "du -sh ./build",
              input: JSON.stringify({ command: "du -sh ./build" }),
              status: "done",
              duration_ms: 19,
              output: "184M\t./build",
            },
          },
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-cleanup-rm",
              kind: "command",
              title: "Bash",
              target: "rm -rf ./build",
              input: JSON.stringify({ command: "rm -rf ./build" }),
              status: "running",
              output: "等待人工审批放行",
            },
          },
          {
            entry_kind: "text",
            id: "sub-txt-cleanup-1",
            content: "检测到递归删除命令 `rm -rf ./build`，已挂起等待人工审批后继续。",
          },
        ],
      }),
      created_at: nowOffsetIso(22),
    },
  ],
  [V3_SUBAGENT_DOCS_ID]: [
    {
      id: 9301,
      flow_id: V3_DEMO_PLAIN_FLOW_ID,
      channel: `subagent:${V3_SUBAGENT_DOCS_ID}`,
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: "claude-code",
      model_id: "opus",
      content:
        "已完成 `zeroflow:runtime@3.0.0` 与桌面端类型定义比对：\n\n- `PermissionModeDescriptor` 7 项字段全部一致\n- `SubagentRunRecord` 20 项字段全部一致\n- `RuntimePermissionRequestPayload` 含 `is_destructive` / `allow_session_grant` / `subagent_id`",
      metadata_json: JSON.stringify({
        work_entries: [
          {
            entry_kind: "tool",
            tool: {
              id: "sub-tc-docs-read",
              kind: "read",
              title: "Read",
              target: "apps/desktop/src/runtimeV3Types.ts",
              input: JSON.stringify({
                file_path: "apps/desktop/src/runtimeV3Types.ts",
                offset: 1,
                limit: 60,
              }),
              status: "done",
              duration_ms: 15,
              output: "export type PermissionEnforcement = \"native\" | \"hook-enforced\" | \"acp-callback\" | \"hybrid\";",
            },
          },
          {
            entry_kind: "text",
            id: "sub-txt-docs-1",
            content:
              "已完成 `zeroflow:runtime@3.0.0` 与桌面端类型定义比对：\n\n- `PermissionModeDescriptor` 7 项字段全部一致\n- `SubagentRunRecord` 20 项字段全部一致\n- `RuntimePermissionRequestPayload` 含 `is_destructive` / `allow_session_grant` / `subagent_id`",
          },
        ],
      }),
      created_at: nowOffsetIso(14),
    },
  ],
};

export function getMockSubagentRuns(flowId: string): SubagentRunRecord[] {
  return v3SubagentRunsState
    .filter((r) => r.flow_id === flowId)
    .map((r) => ({ ...r }));
}

export function getMockSubagentTranscript(
  flowId: string,
  subagentId: string
): TranscriptItemRecord[] {
  const list = v3SubagentTranscripts[subagentId] ?? [];
  return list.filter((item) => item.flow_id === flowId).map((item) => ({ ...item }));
}

export function stopMockSubagent(flowId: string, subagentId: string): void {
  const target = v3SubagentRunsState.find(
    (r) => r.flow_id === flowId && r.subagent_id === subagentId
  );
  if (!target) return;
  const now = new Date().toISOString();
  target.status = "stopped";
  target.current_action = null;
  target.updated_at = now;
  target.finished_at = now;
}

/** 处理预览态实时权限审批裁决并联动更新关联子代理状态。 */
export function resolveMockRuntimePermission(
  approvals: ApprovalRecord[],
  flowId: string,
  approvalId: string,
  decision: PermissionReplyDecision,
  feedback: string | null | undefined,
  emitEvent: (event: string, payload: unknown) => void
): RespondRuntimePermissionResult {
  const target = approvals.find(
    (a) => a.flow_id === flowId && a.approval_id === approvalId
  );
  if (target) {
    target.status = "resolved";
    target.resolved_at = new Date().toISOString();
    target.verdict =
      decision === "deny" || decision === "cancel"
        ? { verdict: "deny", reason: feedback?.trim() || "人工拒绝授权" }
        : decision === "allow_session"
          ? { verdict: "allow_for_flow" }
          : { verdict: "allow_once" };

    const subId =
      target.payload.kind === "permission" ? target.payload.subagent_id?.trim() : null;
    if (subId) {
      const sub = v3SubagentRunsState.find(
        (r) => r.flow_id === flowId && r.subagent_id === subId
      );
      if (sub) {
        const now = new Date().toISOString();
        sub.status = decision === "deny" || decision === "cancel" ? "running" : "completed";
        sub.current_action =
          decision === "deny" || decision === "cancel"
            ? feedback?.trim()
              ? `已收到反馈：${feedback.trim()}`
              : "已拒绝，正在调整方案"
            : null;
        if (sub.status === "completed") {
          sub.summary = "已获批执行并通过清理校验";
          sub.finished_at = now;
        }
        sub.updated_at = now;
      }
    }
  }

  emitEvent("zeroflow://permission-event", {
    event: "resolved",
    flow_id: flowId,
    approval_id: approvalId,
    outbound_decision: decision === "allow_session" ? "allow_once" : decision,
    feedback: feedback?.trim() || null,
    auto_approved: false,
  });
  emitEvent("zeroflow://approval-updated", flowId);

  return {
    primary_approval_id: approvalId,
    outbound_decision: decision === "allow_session" ? "allow_once" : decision,
    recorded_grant_key: decision === "allow_session" ? "preview-grant" : null,
    auto_approved_siblings: [],
  };
}

/** 处理预览态流运行时选项变更（权限模式 / 交互模式 / 思考等级 / 剥离合成后的扩展选项）并落盘偏好记忆。 */
export function applyMockFlowRuntimeOptions(
  state: {
    flows: FlowRecord[];
    workspaces: WorkspaceRecord[];
    transcripts: TranscriptItemRecord[];
    runtimes: RuntimeInfo[];
  },
  input: UpdateFlowRuntimeOptionsInput,
  emitEvent: (event: string, payload: unknown) => void
): FlowRuntimeOptionsResult {
  const flow = state.flows.find((f) => f.flow_id === input.flow_id);
  const workspace = state.workspaces.find(
    (w) => w.id === (input.workspace_id || flow?.workspace_id)
  );
  const targetRuntimeId =
    input.runtime_id?.trim() ||
    [...state.transcripts]
      .reverse()
      .find((t) => t.flow_id === input.flow_id && t.runtime_id)?.runtime_id ||
    workspace?.default_runtime ||
    "";
  const targetRuntime = state.runtimes.find((r) => r.id === targetRuntimeId);
  const nextPermission =
    input.clear_permission_mode || input.permission_mode === null
      ? null
      : input.permission_mode !== undefined
        ? input.permission_mode
        : (flow?.permission_mode ?? null);
  const nextInteraction =
    input.interaction_mode ?? (flow?.interaction_mode as "default" | "plan" | undefined) ?? "default";
  const nextEffort =
    input.clear_reasoning_effort || input.reasoning_effort === null
      ? null
      : input.reasoning_effort !== undefined
        ? input.reasoning_effort
        : (flow?.reasoning_effort ?? null);

  // 严格剥离 `__zf_*` 合成选项后落盘与回传
  let nextExtra: Record<string, string> = { ...(flow?.extra_options ?? {}) };
  if (input.extra_options !== undefined) {
    nextExtra = {};
    for (const item of stripSyntheticExtraOptions(input.extra_options)) {
      nextExtra[item.id] = item.value;
    }
  }

  const now = new Date().toISOString();
  if (flow) {
    flow.permission_mode = nextPermission;
    flow.interaction_mode = nextInteraction;
    flow.reasoning_effort = nextEffort;
    flow.extra_options = nextExtra;
    flow.updated_at = now;
  }

  // 在内存中按 `(runtime_id, canonicalModelMemoryKey)` upsert 模型选项偏好记忆
  const memKey = input.model_id ? canonicalModelMemoryKey(input.model_id) : null;
  if (targetRuntimeId && memKey) {
    const rec: ModelOptionPreferenceRecord = {
      runtime_id: targetRuntimeId,
      canonical_model_id: memKey,
      reasoning_effort: nextEffort,
      extra_options: { ...nextExtra },
      updated_at: now,
    };
    const idx = mockModelOptionPreferences.findIndex(
      (p) => p.runtime_id === targetRuntimeId && p.canonical_model_id === memKey
    );
    if (idx >= 0) {
      mockModelOptionPreferences[idx] = rec;
    } else {
      mockModelOptionPreferences.push(rec);
    }
  }

  const selectedMode = nextPermission
    ? targetRuntime?.permission_modes?.find((m) => m.id === nextPermission)
    : undefined;
  const outcome = selectedMode?.requires_restart ? "requires_restart" : "applied_live";
  const result: FlowRuntimeOptionsResult = {
    flow_id: input.flow_id,
    permission_mode: nextPermission,
    interaction_mode: nextInteraction,
    reasoning_effort: nextEffort,
    extra_options: nextExtra,
    outcome,
  };
  emitEvent("zeroflow://runtime-options-updated", result);
  return result;
}

const mockModelOptionPreferences: ModelOptionPreferenceRecord[] = [];

/** 查询预览态模型选项偏好记忆（与 Rust 一致：`null`/`undefined` 返回全部，显式空白串返回空数组）。 */
export function getMockModelOptionPreferences(
  runtimeId?: string | null
): ModelOptionPreferenceRecord[] {
  if (runtimeId === undefined || runtimeId === null) {
    return mockModelOptionPreferences.map((r) => ({ ...r, extra_options: { ...r.extra_options } }));
  }
  const trimmed = runtimeId.trim();
  if (!trimmed) return [];
  return mockModelOptionPreferences
    .filter((r) => r.runtime_id === trimmed)
    .map((r) => ({ ...r, extra_options: { ...r.extra_options } }));
}

/** 构造预览态多运行时 v3 控制面方法集合，保持 `mockBackend.ts` 整洁且低于行数棘轮。 */
export function createMockRuntimeV3Methods(
  state: {
    flows: FlowRecord[];
    workspaces: WorkspaceRecord[];
    transcripts: TranscriptItemRecord[];
    runtimes: RuntimeInfo[];
    approvals: ApprovalRecord[];
  },
  emitEvent: (event: string, payload: unknown) => void
) {
  return {
    updateFlowRuntimeOptions: async (
      input: UpdateFlowRuntimeOptionsInput
    ): Promise<FlowRuntimeOptionsResult> =>
      applyMockFlowRuntimeOptions(state, input, emitEvent),
    listModelOptionPreferences: async (
      runtimeId?: string | null
    ): Promise<ModelOptionPreferenceRecord[]> => getMockModelOptionPreferences(runtimeId),
    respondRuntimePermission: async (
      flowId: string,
      approvalId: string,
      decision: PermissionReplyDecision,
      feedback?: string | null
    ): Promise<RespondRuntimePermissionResult> =>
      resolveMockRuntimePermission(
        state.approvals,
        flowId,
        approvalId,
        decision,
        feedback,
        emitEvent
      ),
    listSubagentRuns: async (flowId: string): Promise<SubagentRunRecord[]> =>
      getMockSubagentRuns(flowId),
    getSubagentTranscript: async (
      flowId: string,
      subagentId: string
    ): Promise<TranscriptItemRecord[]> => getMockSubagentTranscript(flowId, subagentId),
    stopSubagent: async (flowId: string, subagentId: string): Promise<void> => {
      stopMockSubagent(flowId, subagentId);
    },
  };
}
