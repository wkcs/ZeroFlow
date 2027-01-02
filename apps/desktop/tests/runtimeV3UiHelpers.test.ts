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
  formatCompactTokenCount,
  formatContextRingLevel,
  parseContextBreakdown,
  resolveTimelineActionAvailability,
} from "../src/components/chat/runtimeV3Capabilities";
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
});
