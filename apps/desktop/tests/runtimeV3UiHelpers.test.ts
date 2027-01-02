import { describe, expect, test } from "bun:test";
import {
  applyOptionSelectionWithConflicts,
  findFirstCommandPlaceholderRange,
  isProviderDeclaredSlashCommand,
  mergeLiveAndProbedCommands,
  mergeModelDisplayOptions,
  mergePreservedExtraOptions,
  resolveBooleanOptionValues,
  resolveRuntimeAuthView,
} from "../src/utils/runtimeAuthView";
import {
  deriveMockRuntimeStatus,
  guardMockPlainChatSlash,
  resolveMockChatRuntimeId,
} from "../src/preview/mockRuntimeV3Fixtures";
import { PLAIN_CHAT_WORKFLOW_ID } from "../src/utils/plainChat";
import {
  canPromoteQueuedItemToSteer,
  createStickyForceTracker,
  findAdjacentDialogTurns,
  findLatestSessionBoundaryIndex,
  formatCompactTokenCount,
  formatContextRingLevel,
  parseContextBreakdown,
  resolveTimelineActionAvailability,
  resolveTimelineTurnActions,
  shouldAutoDrainQueuedMessages,
  shouldRouteSubmitToNativeFollowup,
  shouldShowTurnDiffEntry,
} from "../src/components/chat/runtimeV3Capabilities";
import {
  normalizeTurnDiffFiles,
  parseEntryDiffLines,
  resolveTurnDiffFiles,
} from "../src/components/chat/TurnDiffSheet";
import { isNativeImeKeyEvent } from "../src/utils/ime";
import type {
  FlowRecord,
  OptionDescriptor,
  RuntimeCapability,
  RuntimeView,
  SlashCommandDescriptor,
  TranscriptItemRecord,
} from "../src/types";

const AUTH_LABELS = {
  ready: "就绪",
  needLogin: "需登录",
  offline: "离线",
  disabled: "禁用",
  authUnknown: "认证待验证",
};

function makeRuntimeView(partial: Partial<RuntimeView>): RuntimeView {
  return {
    runtime_id: "opencode",
    display_name: "OpenCode CLI",
    adapter_id: "opencode",
    enabled: true,
    status: "ready",
    binary_path: "/usr/local/bin/opencode",
    default_model: null,
    default_reasoning_effort: null,
    env: {},
    extra_args: [],
    last_scanned_at: null,
    scan: null,
    ...partial,
  };
}

describe("resolveRuntimeAuthView", () => {
  test("兼容顶层与 scan 嵌套的三态认证字段，unknown 保持中性待验证且带 login_hint", () => {
    const nested = makeRuntimeView({
      scan: {
        id: "opencode",
        display_name: "OpenCode CLI",
        cli_version: "0.2.15",
        binary_path: "/opt/homebrew/bin/opencode",
        online: true,
        authenticated: false,
        auth_state: "unknown",
        login_hint: "opencode auth login",
        account_label: "workspace-user",
        status_message: null,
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
    });
    const viewNested = resolveRuntimeAuthView(nested, AUTH_LABELS);
    expect(viewNested.authState).toBe("unknown");
    expect(viewNested.badgeVariant).toBe("neutral");
    expect(viewNested.label).toBe("认证待验证");
    expect(viewNested.loginHint).toBe("opencode auth login");
    expect(viewNested.accountLabel).toBe("workspace-user");
    expect(viewNested.tooltip).toContain("opencode auth login");

    // 顶层覆盖 scan 嵌套值
    const overridden = makeRuntimeView({
      ...nested,
      auth_state: "authenticated",
      login_hint: "top-hint",
    });
    const viewTop = resolveRuntimeAuthView(overridden, AUTH_LABELS);
    expect(viewTop.authState).toBe("authenticated");
    expect(viewTop.badgeVariant).toBe("ok");
    expect(viewTop.loginHint).toBe("top-hint");
  });

  test("deriveMockRuntimeStatus 保持 unknown 为 ready 不误报 need_login", () => {
    expect(
      deriveMockRuntimeStatus({ online: true, authenticated: false, auth_state: "unknown" }, true)
    ).toBe("ready");
    expect(
      deriveMockRuntimeStatus(
        { online: true, authenticated: false, auth_state: "unauthenticated" },
        true
      )
    ).toBe("need_login");
    expect(
      deriveMockRuntimeStatus({ online: false, authenticated: true, auth_state: "authenticated" }, true)
    ).toBe("offline");
  });
});

describe("mergeLiveAndProbedCommands & isProviderDeclaredSlashCommand", () => {
  const probed: SlashCommandDescriptor[] = [
    { name: "compact", kind: "command", source: "builtin", description: "静态描述" },
    { name: "code-review", kind: "command", source: "builtin", aliases: ["cr"] },
  ];
  const live: SlashCommandDescriptor[] = [
    { name: "compact", kind: "command", source: "builtin", description: "实时描述" },
    { name: "mcp__github__review_pr", kind: "mcp_prompt", source: "mcp:github", aliases: ["pr"] },
  ];

  test("同名命令以实时推送为准，同时保留静态探测独有项", () => {
    const merged = mergeLiveAndProbedCommands(probed, live);
    expect(merged.length).toBe(3);
    expect(merged.find((c) => c.name === "compact")?.description).toBe("实时描述");
    expect(merged.some((c) => c.name === "mcp__github__review_pr")).toBe(true);
    expect(merged.some((c) => c.name === "code-review")).toBe(true);
  });

  test("provider / mcp_prompt / skill 与别名均被识别为优先于插件命令", () => {
    const merged = mergeLiveAndProbedCommands(probed, live);
    expect(isProviderDeclaredSlashCommand("/compact", merged)).toBe(true);
    expect(isProviderDeclaredSlashCommand("/cr", merged)).toBe(true);
    expect(isProviderDeclaredSlashCommand("/pr", merged)).toBe(true);
    expect(isProviderDeclaredSlashCommand("/mcp__github__review_pr", merged)).toBe(true);
    expect(isProviderDeclaredSlashCommand("/skill:sp-tdd", merged)).toBe(true);
    expect(isProviderDeclaredSlashCommand("/custom-plugin-cmd", merged)).toBe(false);
  });
});

describe("findFirstCommandPlaceholderRange", () => {
  test("优先定位 {{slot}}，无花括号占位符时回退定位 $ARGUMENTS", () => {
    const slot = findFirstCommandPlaceholderRange("/mcp__github__review_pr {{pr_number}}");
    expect(slot).toEqual({ start: 24, end: 37, token: "{{pr_number}}" });

    const arg = findFirstCommandPlaceholderRange("/custom $ARGUMENTS");
    expect(arg).toEqual({ start: 8, end: 18, token: "$ARGUMENTS" });

    expect(findFirstCommandPlaceholderRange("/compact")).toBeNull();
  });
});

describe("mergeModelDisplayOptions & applyOptionSelectionWithConflicts", () => {
  const options: OptionDescriptor[] = [
    {
      id: "fast_mode",
      label: "快速模式",
      kind: "boolean",
      role: "speed",
      choices: [
        { value: "false", label: "标准" },
        {
          value: "true",
          label: "快速",
          conflicts_with: [{ option_id: "context_mode", value: "1m" }],
        },
      ],
    },
    {
      id: "context_mode",
      label: "上下文模式",
      kind: "select",
      role: "other",
      choices: [
        { value: "200k", label: "200K" },
        { value: "1m", label: "1M" },
      ],
    },
  ];

  test("双向 conflicts_with 自动解除冲突选项并返回提示标签", () => {
    const res1 = applyOptionSelectionWithConflicts(
      options,
      { fast_mode: "false", context_mode: "1m" },
      "fast_mode",
      "true"
    );
    expect(res1.values).toEqual({ fast_mode: "true", context_mode: "200k" });
    expect(res1.clearedLabels).toEqual(["上下文模式"]);

    const res2 = applyOptionSelectionWithConflicts(
      options,
      { fast_mode: "true", context_mode: "200k" },
      "context_mode",
      "1m"
    );
    expect(res2.values).toEqual({ fast_mode: "false", context_mode: "1m" });
    expect(res2.clearedLabels).toEqual(["快速模式"]);
  });

  test("mergeModelDisplayOptions 去重并跳过重复 reasoning 角色选项", () => {
    const merged = mergeModelDisplayOptions(
      [
        { id: "reasoning", label: "Effort", kind: "select", role: "reasoning", choices: [] },
        options[0]!,
      ],
      [{ ...options[0]!, current_value: "true" }],
      true
    );
    expect(merged.length).toBe(1);
    expect(merged[0]?.id).toBe("fast_mode");
    expect(merged[0]?.current_value).toBe("true");
  });
});

describe("guardMockPlainChatSlash", () => {
  const plainFlow = { workflow_id: PLAIN_CHAT_WORKFLOW_ID } as FlowRecord;
  const wfFlow = { workflow_id: "standard-delivery" } as FlowRecord;

  test("普通对话拦截 /dispatch、/recover、/rework，工作流会话放行", () => {
    expect(() => guardMockPlainChatSlash(plainFlow, "/dispatch")).toThrow();
    expect(() => guardMockPlainChatSlash(plainFlow, "/recover")).toThrow();
    expect(() => guardMockPlainChatSlash(plainFlow, "/rework node-a reason")).toThrow();
    expect(() => guardMockPlainChatSlash(plainFlow, "/compact")).not.toThrow();
    expect(() => guardMockPlainChatSlash(wfFlow, "/dispatch")).not.toThrow();
  });
});

describe("mergePreservedExtraOptions / resolveBooleanOptionValues / resolveMockChatRuntimeId", () => {
  test("同模型组修改选项时保留暂时缺席的非合成扩展键并剥离 __zf_*", () => {
    const merged = mergePreservedExtraOptions(
      { hidden_acp_opt: "strict", fast_mode: "false", __zf_context_tier: "1m" },
      { fast_mode: "true", __zf_speed: "true", " ": "ignored" }
    );
    expect(merged).toEqual([
      { id: "hidden_acp_opt", value: "strict" },
      { id: "fast_mode", value: "true" },
    ]);
  });

  test("传入 managedOptionIds 时不复活被互斥规则删除的受管键，仅保留未受管外部键", () => {
    const merged = mergePreservedExtraOptions(
      {
        hidden_acp_opt: "strict",
        exclusive_flag: "on",
        speed_mode: "standard",
        __zf_speed: "fast",
      },
      { speed_mode: "fast" },
      ["speed_mode", "exclusive_flag"]
    );
    expect(merged).toEqual([
      { id: "hidden_acp_opt", value: "strict" },
      { id: "speed_mode", value: "fast" },
    ]);
  });

  test("boolean 选项优先读取 choices 声明的开关值", () => {
    expect(
      resolveBooleanOptionValues({
        choices: [
          { value: "standard", label: "Standard" },
          { value: "fast", label: "Fast" },
        ],
      })
    ).toEqual({ offValue: "standard", onValue: "fast" });
    expect(
      resolveBooleanOptionValues({
        choices: [
          { value: "mode_a", label: "A" },
          { value: "mode_b", label: "B" },
        ],
      })
    ).toEqual({ offValue: "mode_a", onValue: "mode_b" });
    expect(resolveBooleanOptionValues({ choices: [] })).toEqual({
      offValue: "false",
      onValue: "true",
    });
  });

  test("resolveMockChatRuntimeId 正确从 modelId、inputs_json 与历史消息推导运行时", () => {
    const claudeFlow = {
      flow_id: "f-claude",
      inputs_json: JSON.stringify({ runtime: "claude-code" }),
    } as FlowRecord;
    const emptyFlow = {
      flow_id: "f-hist",
      inputs_json: "{}",
    } as FlowRecord;
    const transcripts = [
      { flow_id: "f-hist", runtime_id: "claude-code" } as TranscriptItemRecord,
    ];
    expect(resolveMockChatRuntimeId(claudeFlow, [], "gpt-5-codex")).toBe("claude-code");
    expect(resolveMockChatRuntimeId(emptyFlow, [], "claude-sonnet-4-6")).toBe("claude-code");
    expect(resolveMockChatRuntimeId(emptyFlow, [], "opencode/big-pickle")).toBe("opencode");
    expect(resolveMockChatRuntimeId(emptyFlow, transcripts, "gpt-5-codex")).toBe("claude-code");
    expect(resolveMockChatRuntimeId(emptyFlow, [], "gpt-5-codex")).toBe("codex");
  });
});

function makeCapabilities(partial: Partial<RuntimeCapability> = {}): RuntimeCapability {
  return {
    transport: "native-stream",
    supports_resume: true,
    supports_fork: false,
    supports_followup: true,
    supports_mcp: true,
    supports_tool_policy: true,
    supports_reasoning_effort: true,
    supports_compact: false,
    supports_compact_instructions: false,
    supports_context_usage: false,
    skill_delivery: "native-roots",
    instructions_each_start: false,
    hooks: {
      pre_tool_use: true,
      post_tool_use: true,
      session_start: true,
      pre_compact: false,
    },
    rewind: "none",
    supports_staged_rewind: false,
    side_question: "none",
    supports_turn_diff: false,
    supports_auto_compaction_toggle: false,
    supports_native_followup_queue: false,
    supports_queue_mode: false,
    ...partial,
  };
}

describe("resolveTimelineActionAvailability", () => {
  test("rewind=none 或能力缺失时彻底关闭回退与历史编辑重发", () => {
    const noneCaps = makeCapabilities({ rewind: "none", supports_fork: false });
    const resNone = resolveTimelineActionAvailability(noneCaps, true);
    expect(resNone.rewindMode).toBe("none");
    expect(resNone.canRewind).toBe(false);
    expect(resNone.canRevertFiles).toBe(false);
    expect(resNone.canStageRewind).toBe(false);
    expect(resNone.canEditHumanTurn).toBe(false);
    expect(resNone.canFork).toBe(false);
    expect(resNone.canAskSideQuestion).toBe(false);
    expect(resNone.showContextRing).toBe(false);
    expect(resNone.canRewindTranscript(101)).toBe(false);

    // 能力尚未探测到（null/undefined）同样默认保守隐藏，严禁暴露假按钮
    const resNull = resolveTimelineActionAvailability(null, true);
    expect(resNull.canRewind).toBe(false);
    expect(resNull.canEditHumanTurn).toBe(false);
    expect(resNull.canFork).toBe(false);
    expect(resNull.showContextRing).toBe(false);
  });

  test("rewind=history-only 开放回退与编辑重发但禁止文件恢复与暂存回滚", () => {
    const codexCaps = makeCapabilities({
      rewind: "history-only",
      supports_staged_rewind: true,
      supports_fork: true,
      side_question: "ephemeral-fork",
      supports_context_usage: true,
      supports_compact: true,
      supports_compact_instructions: false,
    });
    const res = resolveTimelineActionAvailability(codexCaps, true);
    expect(res.rewindMode).toBe("history-only");
    expect(res.canRewind).toBe(true);
    expect(res.canRevertFiles).toBe(false);
    expect(res.canStageRewind).toBe(false);
    expect(res.canEditHumanTurn).toBe(true);
    expect(res.canFork).toBe(true);
    expect(res.sideQuestionMode).toBe("ephemeral-fork");
    expect(res.canAskSideQuestion).toBe(true);
    expect(res.showContextRing).toBe(true);
    expect(res.canCompact).toBe(true);
    expect(res.canCompactWithInstructions).toBe(false);
  });

  test("rewind=history-and-files 开放文件恢复，且仅 supports_staged_rewind 时开放两阶段暂存", () => {
    const claudeCaps = makeCapabilities({
      rewind: "history-and-files",
      supports_staged_rewind: false,
      supports_fork: true,
      side_question: "native",
      supports_context_usage: true,
      supports_compact: true,
      supports_compact_instructions: true,
    });
    const resClaude = resolveTimelineActionAvailability(claudeCaps, true);
    expect(resClaude.canRewind).toBe(true);
    expect(resClaude.canRevertFiles).toBe(true);
    expect(resClaude.canStageRewind).toBe(false);
    expect(resClaude.canEditHumanTurn).toBe(true);
    expect(resClaude.canCompactWithInstructions).toBe(true);

    const stagedCaps = makeCapabilities({
      rewind: "history-and-files",
      supports_staged_rewind: true,
      supports_auto_compaction_toggle: true,
    });
    const resStaged = resolveTimelineActionAvailability(stagedCaps, true);
    expect(resStaged.canStageRewind).toBe(true);
    expect(resStaged.canToggleAutoCompaction).toBe(true);
  });

  test("side_question 为 none 或缺少原生会话时必须隐藏支线问答", () => {
    const nativeBtw = makeCapabilities({ side_question: "native" });
    expect(resolveTimelineActionAvailability(nativeBtw, false).canAskSideQuestion).toBe(false);
    expect(resolveTimelineActionAvailability(nativeBtw, true).canAskSideQuestion).toBe(true);

    const noBtw = makeCapabilities({ side_question: "none" });
    expect(resolveTimelineActionAvailability(noBtw, true).canAskSideQuestion).toBe(false);
  });

  test("传入 checkpointByTranscriptId 时按每轮锚点与原生会话精确门控回退和分叉", () => {
    const caps = makeCapabilities({
      rewind: "history-and-files",
      supports_fork: true,
    });
    const withCheckpoints = resolveTimelineActionAvailability(caps, true, {
      "10": "cp-10",
      "11": "cp-11",
    });
    expect(withCheckpoints.canRewindTranscript(10)).toBe(true);
    expect(withCheckpoints.canRewindTranscript(99)).toBe(false);
    expect(withCheckpoints.canRewindTranscript(99, 10)).toBe(true);
    // 历史中间轮次缺少锚点不可分叉，最新轮次只要有原生会话允许从末尾分叉
    expect(withCheckpoints.canForkTranscript(11, { isLatestTurn: false })).toBe(true);
    expect(withCheckpoints.canForkTranscript(5, { isLatestTurn: false })).toBe(false);
    expect(withCheckpoints.canForkTranscript(99, { isLatestTurn: true })).toBe(true);

    // /clear 之后 hasNativeSession=false，必须同步禁止旧轮次操作
    const cleared = resolveTimelineActionAvailability(caps, false, {});
    expect(cleared.canRewindTranscript(10)).toBe(false);
    expect(cleared.canForkTranscript(11, { isLatestTurn: true })).toBe(false);
  });
});

describe("formatContextRingLevel", () => {
  test("按占比与可选自动压缩阈值准确划分 normal / warn / danger 与百分比", () => {
    const normal = formatContextRingLevel(84_000, 200_000, null);
    expect(normal.level).toBe("normal");
    expect(normal.percent).toBe(42);
    expect(normal.percentLabel).toBe("42%");
    expect(normal.autoCompactRatio).toBeNull();

    // 无自动压缩线时 >=80% 进入 warn，>=95% 进入 danger
    const warnNoThreshold = formatContextRingLevel(164_000, 200_000, null);
    expect(warnNoThreshold.level).toBe("warn");
    expect(warnNoThreshold.percentLabel).toBe("82%");

    const danger = formatContextRingLevel(192_000, 200_000, 165_000);
    expect(danger.level).toBe("danger");
    expect(danger.percent).toBe(96);
    expect(danger.percentLabel).toBe("96%");

    // 有自动压缩线（165k）时，接近压缩线（>=90% 即 148.5k，即使总窗口仅 75%）应提前进入 warn
    const nearCompact = formatContextRingLevel(150_000, 200_000, 165_000);
    expect(nearCompact.level).toBe("warn");
    expect(nearCompact.percentLabel).toBe("75%");
    expect(nearCompact.autoCompactRatio).toBeCloseTo(0.825, 4);
  });

  test("异常数值与超限值安全钳制不出现 NaN 或超过 100%", () => {
    const zero = formatContextRingLevel(10_000, 0, null);
    expect(zero.level).toBe("normal");
    expect(zero.percent).toBe(0);
    expect(zero.percentLabel).toBe("0%");
    expect(zero.ratio).toBe(0);

    const overflow = formatContextRingLevel(250_000, 200_000, null);
    expect(overflow.level).toBe("danger");
    expect(overflow.percent).toBe(100);
    expect(overflow.percentLabel).toBe("100%");
    expect(overflow.ratio).toBe(1);
  });
});

describe("formatCompactTokenCount & parseContextBreakdown", () => {
  test("简洁格式化 Token 数值并兼容多种 breakdown_json 结构", () => {
    expect(formatCompactTokenCount(850)).toBe("850");
    expect(formatCompactTokenCount(12_400)).toBe("12.4K");
    expect(formatCompactTokenCount(200_000)).toBe("200K");
    expect(formatCompactTokenCount(1_048_576)).toBe("1.05M");

    const flat = parseContextBreakdown(
      JSON.stringify({ system: 14_200, tools: 28_600, messages: 53_200, zero: 0 })
    );
    expect(flat.length).toBe(3);
    expect(flat[0]?.key).toBe("messages");
    expect(flat[0]?.tokens).toBe(53_200);

    const nested = parseContextBreakdown(
      JSON.stringify({ usageByCategory: { system: 1200, mcp: 800 } })
    );
    expect(nested.map((item) => item.key)).toEqual(["system", "mcp"]);

    expect(parseContextBreakdown("{invalid-json")).toEqual([]);
    expect(parseContextBreakdown(null)).toEqual([]);
  });

  test("parseContextBreakdown 过滤非 Token 的 cost/元数据键并排除四舍五入为 0 的小数", () => {
    const entries = parseContextBreakdown(
      JSON.stringify({
        systemPrompt: 1200,
        conversation: 4000,
        cost: 1.25,
        costUsd: 0.42,
        total_cost: 3.5,
        currency: 1,
        amount: 2,
        usd: 0.99,
        price: 5,
        tinyNoise: 0.4,
      })
    );
    expect(entries.map((e) => e.key)).toEqual(["conversation", "systemPrompt"]);
    expect(entries.map((e) => e.tokens)).toEqual([4000, 1200]);
  });
});

describe("findAdjacentDialogTurns & resolveTimelineTurnActions", () => {
  test("nextPersisted 跳过 runtime_switch 分割线，且在 session_boundary 处截断不跨 /clear 纪元", () => {
    const turns = [
      { id: 1, role: "human" as const },
      { id: 2, role: "assistant" as const },
      { id: 3, role: "assistant" as const, runtime_switch: { from_runtime: "codex", to_runtime: "claude-code", reason: "manual_switch" } },
      { id: 4, role: "human" as const },
      { id: 5, role: "assistant" as const },
      { id: 6, role: "assistant" as const, session_boundary: true },
      { id: 7, role: "human" as const },
      { id: 8, role: "assistant" as const },
    ];

    // 索引 1（id=2）后面紧跟 runtime_switch（id=3），必须跳过它找到真实对话轮 id=4
    const adjAfterSwitch = findAdjacentDialogTurns(turns, 1);
    expect(adjAfterSwitch.nextPersisted?.id).toBe(4);
    expect(adjAfterSwitch.prevHuman?.id).toBe(1);

    // 索引 4（id=5）后面紧跟 session_boundary（id=6），不得跨越 /clear 指向新纪元的 id=7
    const adjBeforeBoundary = findAdjacentDialogTurns(turns, 4);
    expect(adjBeforeBoundary.nextPersisted).toBeNull();
    expect(adjBeforeBoundary.prevHuman?.id).toBe(4);

    // 索引 7（id=8）在新纪元，prevHuman 仅命中 id=7，不会越过 session_boundary
    const adjNewEpoch = findAdjacentDialogTurns(turns, 7);
    expect(adjNewEpoch.prevHuman?.id).toBe(7);
    expect(adjNewEpoch.nextPersisted).toBeNull();

    // 若新纪元首条为 assistant（无前置 human），不得跨越 session_boundary 抓住旧纪元 human
    const orphanAfterBoundary = [
      { id: 1, role: "human" as const },
      { id: 2, role: "assistant" as const, session_boundary: true },
      { id: 3, role: "assistant" as const },
    ];
    expect(findAdjacentDialogTurns(orphanAfterBoundary, 2).prevHuman).toBeNull();
  });

  test("hasNativeSession=false 时即使快照尚未到达也不闪烁任何回退/编辑/分叉按钮", () => {
    const preLoadHuman = resolveTimelineTurnActions({
      role: "human",
      turnId: 10,
      hasEditHandler: true,
      hasUndoHandler: false,
      hasForkHandler: false,
      hasNativeSession: false,
      checkpointByTranscriptId: undefined,
    });
    expect(preLoadHuman.allowEdit).toBe(false);

    const preLoadAssistant = resolveTimelineTurnActions({
      role: "assistant",
      turnId: 11,
      prevHumanId: 10,
      nextTurnId: null,
      hasEditHandler: false,
      hasUndoHandler: true,
      hasForkHandler: true,
      hasNativeSession: false,
      checkpointByTranscriptId: undefined,
    });
    expect(preLoadAssistant.allowUndo).toBe(false);
    expect(preLoadAssistant.allowFork).toBe(false);
  });

  test("复用单一真相源按锚点精确门控回退、编辑与分叉", () => {
    const checkpoints = { "10": "cp-10", "12": "cp-12" };
    // 中间轮（id=11），下一轮真实对话 id=12 有锚点 → 允许回退与分叉
    const mid = resolveTimelineTurnActions({
      role: "assistant",
      turnId: 11,
      prevHumanId: 10,
      nextTurnId: 12,
      hasEditHandler: false,
      hasUndoHandler: true,
      hasForkHandler: true,
      hasNativeSession: true,
      checkpointByTranscriptId: checkpoints,
    });
    expect(mid.allowUndo).toBe(true);
    expect(mid.allowFork).toBe(true);

    // 下一轮无锚点（id=99）且自身无锚点 → 回退被拦；最新轮分叉仍放行
    const missingNext = resolveTimelineTurnActions({
      role: "assistant",
      turnId: 88,
      prevHumanId: 87,
      nextTurnId: 99,
      hasEditHandler: false,
      hasUndoHandler: true,
      hasForkHandler: true,
      hasNativeSession: true,
      checkpointByTranscriptId: checkpoints,
    });
    expect(missingNext.allowUndo).toBe(false);
    expect(missingNext.allowFork).toBe(false);
  });

  test("/clear 分割线之前的旧纪元消息即使新纪元已建立原生会话也不得暴露 Fork/Undo/Edit", () => {
    const turns = [
      { id: 1, role: "human" as const },
      { id: 2, role: "assistant" as const },
      { id: 3, role: "assistant" as const, session_boundary: true },
      { id: 4, role: "human" as const },
      { id: 5, role: "assistant" as const },
    ];
    const latestBoundaryIdx = findLatestSessionBoundaryIndex(turns);
    expect(latestBoundaryIdx).toBe(2);

    // 即使旧纪元在 map 中尚有历史锚点或新纪元 hasNativeSession=true，旧纪元 assistant(2) 仍禁止分叉/回退/编辑
    const checkpoints = { "1": "cp-old-1", "2": "cp-old-2", "4": "cp-new-4", "5": "cp-new-5" };
    const oldAssistantAdj = findAdjacentDialogTurns(turns, 1);
    expect(oldAssistantAdj.nextPersisted).toBeNull();
    const oldAssistantActions = resolveTimelineTurnActions({
      role: "assistant",
      turnId: 2,
      prevHumanId: oldAssistantAdj.prevHuman?.id ?? null,
      nextTurnId: oldAssistantAdj.nextPersisted?.id ?? null,
      isInCurrentEpoch: 1 > latestBoundaryIdx,
      hasEditHandler: true,
      hasUndoHandler: true,
      hasForkHandler: true,
      hasNativeSession: true,
      checkpointByTranscriptId: checkpoints,
    });
    expect(oldAssistantActions).toEqual({ allowEdit: false, allowUndo: false, allowFork: false });

    const oldHumanActions = resolveTimelineTurnActions({
      role: "human",
      turnId: 1,
      isInCurrentEpoch: 0 > latestBoundaryIdx,
      hasEditHandler: true,
      hasUndoHandler: false,
      hasForkHandler: false,
      hasNativeSession: true,
      checkpointByTranscriptId: checkpoints,
    });
    expect(oldHumanActions).toEqual({ allowEdit: false, allowUndo: false, allowFork: false });

    // 新纪元最新轮 assistant(5) 正常放行分叉与回退
    const newAssistantAdj = findAdjacentDialogTurns(turns, 4);
    const newAssistantActions = resolveTimelineTurnActions({
      role: "assistant",
      turnId: 5,
      prevHumanId: newAssistantAdj.prevHuman?.id ?? null,
      nextTurnId: newAssistantAdj.nextPersisted?.id ?? null,
      isInCurrentEpoch: 4 > latestBoundaryIdx,
      hasEditHandler: false,
      hasUndoHandler: true,
      hasForkHandler: true,
      hasNativeSession: true,
      checkpointByTranscriptId: checkpoints,
    });
    expect(newAssistantActions.allowFork).toBe(true);
    expect(newAssistantActions.allowUndo).toBe(true);
  });
});

describe("createStickyForceTracker & isNativeImeKeyEvent", () => {
  test("并发 force=false 不会冲掉挂起的 force=true 强制水合标记", () => {
    const tracker = createStickyForceTracker();
    // 1. /clear 发起 force=true（seq=1）
    const req1 = tracker.begin(true);
    expect(req1.effectiveForce).toBe(true);

    // 2. 并发 flow-updated 发起 force=false（seq=2），必须继承挂起的 force=true
    const req2 = tracker.begin(false);
    expect(req2.effectiveForce).toBe(true);

    // 3. 旧请求 req1 晚归但不是最新 seq，不消费标记
    expect(tracker.consumeIfLatest(req1.seq)).toBeNull();

    // 4. 最新请求 req2 成功落地，带着 force=true 消费并复位标记
    expect(tracker.consumeIfLatest(req2.seq)).toBe(true);

    // 5. 后续普通刷新恢复为 force=false
    const req3 = tracker.begin(false);
    expect(req3.effectiveForce).toBe(false);
    expect(tracker.consumeIfLatest(req3.seq)).toBe(false);
  });

  test("isNativeImeKeyEvent 准确识别输入法组合态事件防止 Esc 误关浮层", () => {
    expect(isNativeImeKeyEvent({ isComposing: true, key: "Escape", keyCode: 27 } as KeyboardEvent)).toBe(true);
    expect(isNativeImeKeyEvent({ isComposing: false, key: "Process", keyCode: 229 } as KeyboardEvent)).toBe(true);
    expect(isNativeImeKeyEvent({ isComposing: false, key: "Escape", keyCode: 229 } as KeyboardEvent)).toBe(true);
    expect(isNativeImeKeyEvent({ isComposing: false, key: "Escape", keyCode: 27 } as KeyboardEvent)).toBe(false);
  });
});

describe("Task 10 队列 Hold / 原生 Follow-up / Steer 门控与 TurnDiff 诚实显隐", () => {
  test("shouldShowTurnDiffEntry 仅在 supports_turn_diff 或已有历史 turnDiffs 时显式开放", () => {
    const codexCaps = makeCapabilities({ supports_turn_diff: true });
    const claudeCaps = makeCapabilities({ supports_turn_diff: false });
    expect(shouldShowTurnDiffEntry(codexCaps, 0)).toBe(true);
    expect(shouldShowTurnDiffEntry(claudeCaps, 0)).toBe(false);
    expect(shouldShowTurnDiffEntry(claudeCaps, 2)).toBe(true);
    expect(shouldShowTurnDiffEntry(null, 0)).toBe(false);
    expect(shouldShowTurnDiffEntry(null, 1)).toBe(true);
  });

  test("shouldAutoDrainQueuedMessages 在 queueHeld=true 时严禁自动消费待发队列", () => {
    expect(
      shouldAutoDrainQueuedMessages({
        isBusy: false,
        isSending: false,
        queueHeld: true,
        queuedCount: 2,
      })
    ).toBe(false);
    expect(
      shouldAutoDrainQueuedMessages({
        isBusy: false,
        isSending: false,
        queueHeld: false,
        queuedCount: 2,
      })
    ).toBe(true);
    expect(
      shouldAutoDrainQueuedMessages({
        isBusy: true,
        isSending: false,
        queueHeld: false,
        queuedCount: 2,
      })
    ).toBe(false);
    expect(
      shouldAutoDrainQueuedMessages({
        isBusy: false,
        isSending: false,
        queueHeld: false,
        queuedCount: 0,
      })
    ).toBe(false);
  });

  test("canPromoteQueuedItemToSteer 与 shouldRouteSubmitToNativeFollowup 按真实能力位严格门控", () => {
    const piCaps = makeCapabilities({
      steering: "inject-live",
      supports_native_followup_queue: true,
      supports_queue_mode: true,
    });
    const dshCaps = makeCapabilities({
      steering: "none",
      supports_native_followup_queue: false,
      supports_queue_mode: false,
    });
    const piAvail = resolveTimelineActionAvailability(piCaps, true);
    const dshAvail = resolveTimelineActionAvailability(dshCaps, true);

    expect(piAvail.canSteer).toBe(true);
    expect(piAvail.canNativeFollowup).toBe(true);
    expect(piAvail.canConfigureQueueMode).toBe(true);
    expect(dshAvail.canSteer).toBe(false);
    expect(dshAvail.canNativeFollowup).toBe(false);
    expect(dshAvail.canConfigureQueueMode).toBe(false);

    // 提拔 Steer 仅允许 busy && steering !== "none" && 非斜杠命令
    expect(canPromoteQueuedItemToSteer({ isBusy: true, canSteer: true, text: "先检查测试" })).toBe(true);
    expect(canPromoteQueuedItemToSteer({ isBusy: true, canSteer: false, text: "先检查测试" })).toBe(false);
    expect(canPromoteQueuedItemToSteer({ isBusy: false, canSteer: true, text: "先检查测试" })).toBe(false);
    expect(canPromoteQueuedItemToSteer({ isBusy: true, canSteer: true, text: "/compact 精简" })).toBe(false);
    expect(canPromoteQueuedItemToSteer({ isBusy: true, canSteer: true, text: "/src/main.rs 改这里" })).toBe(true);

    // 忙碌期直通原生 follow-up 仅在 supports_native_followup_queue 且非斜杠命令时生效
    expect(
      shouldRouteSubmitToNativeFollowup({
        isBusy: true,
        isSending: false,
        canNativeFollowup: true,
        isSlash: false,
      })
    ).toBe(true);
    expect(
      shouldRouteSubmitToNativeFollowup({
        isBusy: true,
        isSending: false,
        canNativeFollowup: true,
        isSlash: true,
      })
    ).toBe(false);
    expect(
      shouldRouteSubmitToNativeFollowup({
        isBusy: false,
        isSending: false,
        canNativeFollowup: true,
        isSlash: false,
      })
    ).toBe(false);
    expect(
      shouldRouteSubmitToNativeFollowup({
        isBusy: true,
        isSending: false,
        canNativeFollowup: false,
        isSlash: false,
      })
    ).toBe(false);
  });

  test("resolveTurnDiffFiles 优先读取 files，缺失时兼容解析 files_json 与 unified_diff", () => {
    const withFiles = resolveTurnDiffFiles({
      flow_id: "f1",
      scope_key: "_orchestrator",
      turn_id: "t1",
      runtime_id: "codex",
      unified_diff: null,
      files: [
        {
          path: "src/app.ts",
          old_path: null,
          status: "modified",
          unified_diff: "@@ -1,1 +1,2 @@\n a\n+b",
          additions: 1,
          deletions: 0,
        },
      ],
      is_cumulative: false,
      updated_at: "2027-01-02T00:00:00Z",
    });
    expect(withFiles.length).toBe(1);
    expect(withFiles[0]?.path).toBe("src/app.ts");
    expect(withFiles[0]?.additions).toBe(1);

    const fromFilesJson = resolveTurnDiffFiles({
      flow_id: "f1",
      scope_key: "_orchestrator",
      turn_id: "t2",
      runtime_id: "grok-build",
      unified_diff: null,
      files: [],
      files_json: JSON.stringify([
        {
          path: "src/new.ts",
          status: "added",
          unified_diff: "@@ -0,0 +1,1 @@\n+export const x = 1;",
          additions: 1,
          deletions: 0,
        },
      ]),
      is_cumulative: false,
      updated_at: "2027-01-02T00:00:01Z",
    });
    expect(fromFilesJson.length).toBe(1);
    expect(fromFilesJson[0]?.status).toBe("added");

    const fromUnified = resolveTurnDiffFiles({
      flow_id: "f1",
      scope_key: "_orchestrator",
      turn_id: "t3",
      runtime_id: "codex",
      unified_diff:
        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n keep",
      files: [],
      is_cumulative: true,
      updated_at: "2027-01-02T00:00:02Z",
    });
    expect(fromUnified.length).toBe(1);
    expect(fromUnified[0]?.path).toBe("src/lib.rs");
    expect(fromUnified[0]?.additions).toBe(1);
    expect(fromUnified[0]?.deletions).toBe(1);
  });

  test("parseEntryDiffLines 不得剥离无 @@ 头首行上下文的引导空格（零丢行）", () => {
    const lines = parseEntryDiffLines({
      path: "src/sample.ts",
      old_path: null,
      status: "modified",
      unified_diff: " const a = 1;\n+const b = 2;\n const c = 3;\n",
      additions: 1,
      deletions: 0,
    });
    expect(lines.length).toBe(3);
    expect(lines[0]?.kind).toBe("context");
    expect(lines[0]?.text).toBe("const a = 1;");
    expect(lines[1]?.kind).toBe("add");
    expect(lines[1]?.text).toBe("const b = 2;");
    expect(lines[2]?.kind).toBe("context");
    expect(lines[2]?.text).toBe("const c = 3;");

    // 仅含空白字符的空 diff 返回空数组
    expect(
      parseEntryDiffLines({
        path: "src/empty.ts",
        old_path: null,
        status: "modified",
        unified_diff: "   \n\n  ",
        additions: 0,
        deletions: 0,
      })
    ).toEqual([]);
  });

  test("normalizeTurnDiffFiles 在原始增删数为 0 时统一按解析行计算有效统计，避免顶栏与卡片不一致", () => {
    const normalized = normalizeTurnDiffFiles([
      {
        path: "src/fallback.ts",
        old_path: null,
        status: "modified",
        unified_diff: "@@ -1,2 +1,3 @@\n keep\n-old\n+new1\n+new2",
        additions: 0,
        deletions: 0,
      },
      {
        path: "src/explicit.ts",
        old_path: null,
        status: "modified",
        unified_diff: "@@ -1 +1 @@\n-a\n+b",
        additions: 7,
        deletions: 2,
      },
    ]);
    expect(normalized[0]?.additions).toBe(2);
    expect(normalized[0]?.deletions).toBe(1);
    expect(normalized[1]?.additions).toBe(7);
    expect(normalized[1]?.deletions).toBe(2);
  });
});
