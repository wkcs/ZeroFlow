import { describe, expect, test } from "bun:test";
import {
  buildSlashMenuItems,
  extractSlashCommandName,
  findFirstTemplateSlotRange,
  isBuiltinSlashCommand,
  isRuntimeNativeSlashCommand,
  searchSlashMenuItems,
} from "../src/components/chat/composerSlashSearch";
import { executeSlashCommandWithPriority } from "../src/components/chat/useFlowModelAndSlash";
import { en } from "../src/i18n/messages/en";
import type { MessageKey } from "../src/i18n/messages/zh-Hans";
import type {
  IndexedCommand,
  RuntimeCapability,
  SharedSkill,
  SlashCommandDescriptor,
} from "../src/types";

const EMPTY_SKILLS: SharedSkill[] = [];

function makePluginCmd(command: string, description: string, pluginName = "demo"): IndexedCommand {
  return {
    command,
    description,
    plugin_name: pluginName,
    handler: `cmd:${command}`,
    argument_hint: null,
  } as unknown as IndexedCommand;
}

describe("composerSlashSearch 作用域隔离、5 组与 4 级同名去重", () => {
  test("flowScope === plain 时隐藏工作流专属内置指令，但保留原生声明的 /status", () => {
    const providerCommands: SlashCommandDescriptor[] = [
      {
        name: "status",
        description: "Provider status",
        kind: "command",
        source: "builtin",
      },
    ];

    const plainItems = buildSlashMenuItems({
      runtimeId: "codex",
      runtimeDisplayName: "Codex",
      flowScope: "plain",
      providerCommands,
      pluginCommands: [],
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });

    const builtinNames = plainItems.filter((i) => i.category === "builtin").map((i) => i.command);
    expect(builtinNames).toEqual(["/model", "/clear"]);

    // 工作流专属指令在 plain 作用域下且未被原生声明时必须隐藏
    for (const hidden of ["/dispatch", "/recover", "/rework", "/diff"]) {
      expect(plainItems.some((i) => i.command === hidden)).toBe(false);
    }

    // 原生声明的 /status 在 plain 作用域下以 provider 分组出现
    const statusItem = plainItems.find((i) => i.command === "/status");
    expect(statusItem?.category).toBe("provider");
    expect(statusItem?.description).toBe("Provider status");

    expect(isBuiltinSlashCommand("/status", "plain")).toBe(false);
    expect(isBuiltinSlashCommand("/clear", "plain")).toBe(true);
    expect(isBuiltinSlashCommand("/status", "workflow")).toBe(true);
    expect(isBuiltinSlashCommand("/dispatch", "workflow")).toBe(true);
  });

  test("严格遵循 4 级同名让权：builtin > provider > mcp_prompt/skill > plugin", () => {
    const providerCommands: SlashCommandDescriptor[] = [
      { name: "clear", description: "Provider clear", kind: "command", source: "builtin" },
      { name: "compact", description: "Provider compact", kind: "command", source: "builtin" },
      { name: "review", description: "Provider review", kind: "command", source: "project" },
      { name: "mcp__gh__pr", description: "MCP PR prompt", kind: "mcp_prompt", source: "mcp" },
      { name: "review", description: "Skill review", kind: "skill", source: "project" },
      { name: "deploy", description: "MCP deploy", kind: "mcp_prompt", source: "mcp:ops" },
    ];
    const pluginCommands: IndexedCommand[] = [
      makePluginCmd("/clear", "Plugin clear"),
      makePluginCmd("/compact", "Plugin compact"),
      makePluginCmd("/review", "Plugin review"),
      makePluginCmd("/mcp__gh__pr", "Plugin mcp pr"),
      makePluginCmd("/deploy", "Plugin deploy"),
      makePluginCmd("/hello", "Plugin hello"),
    ];

    const items = buildSlashMenuItems({
      runtimeId: "claude-code",
      runtimeDisplayName: "Claude Code",
      flowScope: "workflow",
      providerCommands,
      pluginCommands,
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });

    expect(items.find((i) => i.command === "/clear")?.category).toBe("builtin");
    expect(items.find((i) => i.command === "/compact")?.category).toBe("provider");
    expect(items.find((i) => i.command === "/review")?.category).toBe("provider");
    expect(items.find((i) => i.command === "/mcp__gh__pr")?.category).toBe("mcp_prompt");
    expect(items.find((i) => i.command === "/deploy")?.category).toBe("mcp_prompt");
    expect(items.find((i) => i.command === "/hello")?.category).toBe("plugin");

    // plugin 的同名 /compact 和 /review 绝不能重复出现或覆盖 provider
    expect(items.filter((i) => i.command === "/compact").length).toBe(1);
    expect(items.filter((i) => i.command === "/review").length).toBe(1);
  });

  test("支持 aliases 检索命中、mcp_prompt 独立分组与 insertOnly 透传", () => {
    const providerCommands: SlashCommandDescriptor[] = [
      {
        name: "sub:review",
        description: "深度代码审查",
        kind: "command",
        source: "project",
        aliases: ["rv", "code-rev"],
        insert_only: true,
      },
      {
        name: "mcp:github:issues",
        description: "查看仓库议题",
        kind: "command",
        source: "acp",
      },
    ];

    const items = buildSlashMenuItems({
      runtimeId: "claude-code",
      runtimeDisplayName: "Claude Code",
      flowScope: "workflow",
      providerCommands,
      pluginCommands: [],
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });

    const review = items.find((i) => i.command === "/sub:review");
    expect(review?.insertOnly).toBe(true);
    expect(review?.aliases).toEqual(["rv", "code-rev"]);

    // 自动按 mcp:<srv>:<prompt> 归入 mcp_prompt 独立分组
    const mcpItem = items.find((i) => i.command === "/mcp:github:issues");
    expect(mcpItem?.category).toBe("mcp_prompt");

    // 通过 alias 命中检索
    const hits = searchSlashMenuItems(items, "rv");
    expect(hits[0]?.command).toBe("/sub:review");
  });

  test("extractSlashCommandName 与 isRuntimeNativeSlashCommand 严格排除文件路径与空白误判", () => {
    expect(extractSlashCommandName("/compact focus")).toBe("compact");
    expect(extractSlashCommandName("   /mcp__gh__pr:list --open")).toBe("mcp__gh__pr:list");
    expect(extractSlashCommandName("/usr/bin")).toBeNull();
    expect(extractSlashCommandName("/usr/bin/env")).toBeNull();
    expect(extractSlashCommandName("/ path")).toBeNull();
    expect(extractSlashCommandName("/-flag")).toBeNull();
    expect(extractSlashCommandName("/")).toBeNull();

    const natives: SlashCommandDescriptor[] = [
      { name: "status", kind: "command", aliases: ["st"] },
      { name: "mcp__gh__pr", kind: "mcp_prompt" },
      { name: "tdd", kind: "skill" },
    ];
    expect(isRuntimeNativeSlashCommand("/status", natives)).toBe(true);
    expect(isRuntimeNativeSlashCommand("st", natives)).toBe(true);
    expect(isRuntimeNativeSlashCommand("/mcp__gh__pr", natives)).toBe(false);
    expect(isRuntimeNativeSlashCommand("/tdd", natives)).toBe(false);
    expect(isRuntimeNativeSlashCommand("/dispatch", natives)).toBe(false);
  });

  test("findFirstTemplateSlotRange 精确返回首个 {{slot}} 起止偏移", () => {
    const sample = "/review {{file}} --focus {{area}}";
    const range = findFirstTemplateSlotRange(sample);
    expect(range).toEqual({
      start: 8,
      end: 16,
      token: "{{file}}",
    });
    expect(sample.slice(range!.start, range!.end)).toBe("{{file}}");
    expect(findFirstTemplateSlotRange("/compact now")).toBeNull();
    expect(findFirstTemplateSlotRange("/open {{   }}")).toBeNull();
    expect(findFirstTemplateSlotRange("/open {{unclosed")).toBeNull();
  });

  test("PlainChat 下拦截全分组 dispatch/recover/rework 及非 provider 的 status/diff", () => {
    const providerCommands: SlashCommandDescriptor[] = [
      { name: "dispatch", description: "Provider dispatch", kind: "command", source: "builtin" },
      { name: "recover", description: "Provider recover", kind: "command", source: "project" },
      { name: "rework", description: "Provider rework", kind: "command", source: "project" },
      { name: "status", description: "Provider status", kind: "command", source: "builtin" },
      { name: "diff", description: "Provider diff", kind: "command", source: "builtin" },
      { name: "status", description: "Skill status", kind: "skill", source: "project" },
    ];
    const plainItemsWithNative = buildSlashMenuItems({
      runtimeId: "codex",
      runtimeDisplayName: "Codex",
      flowScope: "plain",
      providerCommands,
      pluginCommands: [
        makePluginCmd("/dispatch", "Plugin dispatch"),
        makePluginCmd("/recover", "Plugin recover"),
        makePluginCmd("/rework", "Plugin rework"),
      ],
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });
    for (const blocked of ["/dispatch", "/recover", "/rework"]) {
      expect(plainItemsWithNative.some((i) => i.command === blocked)).toBe(false);
    }
    expect(plainItemsWithNative.find((i) => i.command === "/status")?.category).toBe("provider");
    expect(plainItemsWithNative.find((i) => i.command === "/diff")?.category).toBe("provider");

    // 非 provider（mcp_prompt / skill / plugin）提供的 status/diff 在 plain 下必须拦截
    const plainItemsNonNative = buildSlashMenuItems({
      runtimeId: "codex",
      runtimeDisplayName: "Codex",
      flowScope: "plain",
      providerCommands: [
        { name: "status", description: "MCP status", kind: "mcp_prompt", source: "mcp" },
        { name: "diff", description: "Skill diff", kind: "skill", source: "project" },
      ],
      pluginCommands: [
        makePluginCmd("/status", "Plugin status"),
        makePluginCmd("/diff", "Plugin diff"),
      ],
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });
    expect(plainItemsNonNative.some((i) => i.command === "/status")).toBe(false);
    expect(plainItemsNonNative.some((i) => i.command === "/diff")).toBe(false);
  });

  test("菜单顺序与检索权重一致：builtin > provider > mcp_prompt / skill > plugin", () => {
    const items = buildSlashMenuItems({
      runtimeId: "claude-code",
      runtimeDisplayName: "Claude Code",
      flowScope: "workflow",
      providerCommands: [
        { name: "alpha-rt", description: "rt", kind: "command", source: "builtin" },
        { name: "mcp__s__p", description: "mcp", kind: "mcp_prompt", source: "mcp" },
        { name: "demo-sk", description: "sk", kind: "skill", source: "project" },
      ],
      pluginCommands: [makePluginCmd("/demo-pl", "pl")],
      sharedSkills: EMPTY_SKILLS,
      supportsCompact: true,
      isAtPromptStart: true,
    });
    const order = items.map((i) => i.category);
    const firstIdx = (cat: string) => order.indexOf(cat as (typeof order)[number]);
    expect(firstIdx("builtin")).toBeLessThan(firstIdx("provider"));
    expect(firstIdx("provider")).toBeLessThan(firstIdx("mcp_prompt"));
    expect(firstIdx("mcp_prompt")).toBeLessThan(firstIdx("skill"));
    expect(firstIdx("skill")).toBeLessThan(firstIdx("plugin"));

    // 同分检索下 skill 必须排在 plugin 之前
    const hits = searchSlashMenuItems(items, "demo");
    const skillHitIdx = hits.findIndex((i) => i.category === "skill");
    const pluginHitIdx = hits.findIndex((i) => i.category === "plugin");
    expect(skillHitIdx).toBeGreaterThanOrEqual(0);
    expect(pluginHitIdx).toBeGreaterThan(skillHitIdx);
  });

  test("队列 Steer 门控基于 extractSlashCommandName，携带附件时同样拦截斜杠命令", () => {
    // 队列「立即插入」与后端 guard_steer_slash_command 对齐：无论是否附带附件均拒绝 `/` 命令
    expect(extractSlashCommandName("/compact focus")).toBe("compact");
    expect(extractSlashCommandName("  /review src/main.rs")).toBe("review");
    expect(extractSlashCommandName("/src/main.rs")).toBeNull();
    expect(extractSlashCommandName("请检查附件")).toBeNull();
  });
});

function makeCaps(overrides: Partial<RuntimeCapability>): RuntimeCapability {
  return {
    transport: "acp",
    supports_resume: true,
    supports_fork: false,
    supports_followup: true,
    steering: "none",
    supports_mcp: true,
    supports_tool_policy: true,
    supports_reasoning_effort: false,
    supports_compact: false,
    supports_compact_instructions: false,
    supports_context_usage: false,
    skill_delivery: "native-roots",
    instructions_each_start: false,
    hooks: {
      pre_tool_use: false,
      post_tool_use: false,
      session_start: false,
      pre_compact: false,
    },
    rewind: "none",
    supports_staged_rewind: false,
    side_question: "none",
    supports_turn_diff: false,
    supports_auto_compaction_toggle: false,
    supports_native_followup_queue: false,
    supports_queue_mode: false,
    ...overrides,
  };
}

describe("composerSlashSearch Phase 3A 能力门控与斜杠拦截", () => {
  const dshCaps = makeCaps({
    supports_compact: false,
    supports_compact_instructions: false,
    side_question: "none",
    supports_turn_diff: false,
  });

  const claudeCaps = makeCaps({
    transport: "native-stream",
    supports_compact: true,
    supports_compact_instructions: true,
    supports_fork: true,
    side_question: "native",
    supports_turn_diff: false,
  });

  const codexCaps = makeCaps({
    transport: "app-server",
    supports_compact: true,
    supports_compact_instructions: false,
    supports_fork: true,
    side_question: "ephemeral-fork",
    supports_turn_diff: true,
  });

  test("DSH（全不支持）在 Workflow 与 PlainChat 均彻底隐藏 /compact、/btw、/diff", () => {
    const leakyProviderCmds: SlashCommandDescriptor[] = [
      { name: "compact", description: "compact", kind: "command", source: "builtin" },
      { name: "btw", description: "btw", kind: "command", source: "builtin" },
      { name: "diff", description: "diff", kind: "command", source: "builtin" },
    ];
    const leakyPluginCmds: IndexedCommand[] = [
      makePluginCmd("/compact", "plugin compact"),
      makePluginCmd("/btw", "plugin btw"),
      makePluginCmd("/diff", "plugin diff"),
    ];

    for (const flowScope of ["workflow", "plain"] as const) {
      const items = buildSlashMenuItems({
        runtimeId: "dsh",
        runtimeDisplayName: "DSH",
        flowScope,
        providerCommands: leakyProviderCmds,
        pluginCommands: leakyPluginCmds,
        sharedSkills: EMPTY_SKILLS,
        capabilities: dshCaps,
        hasNativeSession: true,
        hasTurnDiffs: false,
        isAtPromptStart: true,
      });
      expect(items.some((i) => i.command === "/compact")).toBe(false);
      expect(items.some((i) => i.command === "/btw")).toBe(false);
      expect(items.some((i) => i.command === "/diff")).toBe(false);
    }
  });

  test("Claude 展示 /compact 与 /btw（仅限有原生会话时）并隐藏 /diff（存在历史 Diff 时放行 /diff）", () => {
    // 尚无原生会话：隐藏 /btw，展示 /compact，隐藏 /diff
    const withoutSession = buildSlashMenuItems({
      runtimeId: "claude-code",
      runtimeDisplayName: "Claude Code",
      flowScope: "plain",
      providerCommands: [],
      pluginCommands: [],
      sharedSkills: EMPTY_SKILLS,
      capabilities: claudeCaps,
      hasNativeSession: false,
      hasTurnDiffs: false,
      isAtPromptStart: true,
    });
    expect(withoutSession.some((i) => i.command === "/compact")).toBe(true);
    expect(withoutSession.some((i) => i.command === "/btw")).toBe(false);
    expect(withoutSession.some((i) => i.command === "/diff")).toBe(false);

    // 已有原生会话：在 Workflow 与 PlainChat 均展示 /compact 与 /btw，仍隐藏 /diff
    for (const flowScope of ["workflow", "plain"] as const) {
      const withSession = buildSlashMenuItems({
        runtimeId: "claude-code",
        runtimeDisplayName: "Claude Code",
        flowScope,
        providerCommands: [],
        pluginCommands: [],
        sharedSkills: EMPTY_SKILLS,
        capabilities: claudeCaps,
        hasNativeSession: true,
        hasTurnDiffs: false,
        isAtPromptStart: true,
      });
      const compactItem = withSession.find((i) => i.command === "/compact");
      expect(compactItem).toBeDefined();
      expect(compactItem?.argumentHint).toBeTruthy();
      expect(withSession.some((i) => i.command === "/btw")).toBe(true);
      expect(withSession.some((i) => i.command === "/diff")).toBe(false);
    }

    // 已有历史 turnDiffs 时允许打开 /diff 查看历史记录
    const withHistoricalDiff = buildSlashMenuItems({
      runtimeId: "claude-code",
      runtimeDisplayName: "Claude Code",
      flowScope: "plain",
      providerCommands: [],
      pluginCommands: [],
      sharedSkills: EMPTY_SKILLS,
      capabilities: claudeCaps,
      hasNativeSession: true,
      hasTurnDiffs: true,
      isAtPromptStart: true,
    });
    expect(withHistoricalDiff.some((i) => i.command === "/diff")).toBe(true);
  });

  test("Codex 在 PlainChat 与 Workflow 下均同时展示 /compact、/btw 与 /diff", () => {
    for (const flowScope of ["workflow", "plain"] as const) {
      const items = buildSlashMenuItems({
        runtimeId: "codex",
        runtimeDisplayName: "Codex",
        flowScope,
        providerCommands: [],
        pluginCommands: [],
        sharedSkills: EMPTY_SKILLS,
        capabilities: codexCaps,
        hasNativeSession: true,
        hasTurnDiffs: false,
        isAtPromptStart: true,
      });
      const compactItem = items.find((i) => i.command === "/compact");
      expect(compactItem).toBeDefined();
      // Codex 不支持自定义压缩指令，不应提示可选指令占位
      expect(compactItem?.argumentHint).toBeUndefined();
      expect(items.some((i) => i.command === "/btw")).toBe(true);
      expect(items.some((i) => i.command === "/diff")).toBe(true);
    }
  });

  test("executeSlashCommandWithPriority 严格拦截 /compact、/btw、/diff 且绝不回退原始 prompt", async () => {
    const compactCalls: Array<{ flowId: string; instructions: string | null }> = [];
    const sideQuestions: Array<string | undefined> = [];
    const warns: string[] = [];
    let diffOpened = 0;

    const fakeHostApi = {
      compactOrchestratorSession: async (flowId: string, instructions?: string | null) => {
        compactCalls.push({ flowId, instructions: instructions ?? null });
      },
      executePluginCommand: async () => {
        throw new Error("should not call plugin command");
      },
    };

    // 1. Claude `/compact 保留关键架构决策` 直调原生压缩 RPC
    const handledClaudeCompact = await executeSlashCommandWithPriority({
      cmd: { command: "/compact", label: "/compact", description: "" },
      args: "保留关键架构决策",
      flowId: "flow-1",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: claudeCaps,
      hasNativeSession: true,
      hasTurnDiffs: false,
      mergedProviderCommands: [{ name: "compact", kind: "command", source: "builtin" }],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onOpenSideQuestion: (q) => sideQuestions.push(q),
      onOpenTurnDiff: () => {
        diffOpened += 1;
      },
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledClaudeCompact).toBe(true);
    expect(compactCalls).toEqual([{ flowId: "flow-1", instructions: "保留关键架构决策" }]);

    // 2. Codex 不支持压缩指令时传入参数必须拦截拒绝，绝不回退成原始 prompt
    const handledCodexCompactWithArgs = await executeSlashCommandWithPriority({
      cmd: { command: "/compact", label: "/compact", description: "" },
      args: "只要最近错误",
      flowId: "flow-1",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: codexCaps,
      hasNativeSession: true,
      hasTurnDiffs: false,
      mergedProviderCommands: [{ name: "compact", kind: "command", source: "builtin" }],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledCodexCompactWithArgs).toBe(true);
    expect(compactCalls).toHaveLength(1);
    expect(warns.length).toBeGreaterThan(0);

    // 3. `/btw` 拦截并打开支线浮层自动带入问题；DSH 下同样拦截拒绝不写入主会话
    const handledBtw = await executeSlashCommandWithPriority({
      cmd: { command: "/btw", label: "/btw", description: "" },
      args: "这个报错是什么意思",
      flowId: "flow-1",
      workspaceId: "ws-1",
      flowScope: "workflow",
      capabilities: claudeCaps,
      hasNativeSession: true,
      hasTurnDiffs: false,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onOpenSideQuestion: (q) => sideQuestions.push(q),
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledBtw).toBe(true);
    expect(sideQuestions).toEqual(["这个报错是什么意思"]);

    const handledDshBtw = await executeSlashCommandWithPriority({
      cmd: { command: "/btw", label: "/btw", description: "" },
      args: "不允许泄漏",
      flowId: "flow-1",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: dshCaps,
      hasNativeSession: true,
      hasTurnDiffs: false,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onOpenSideQuestion: (q) => sideQuestions.push(q),
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledDshBtw).toBe(true);
    expect(sideQuestions).toEqual(["这个报错是什么意思"]);

    // 4. `/diff` 在 PlainChat 与 Workflow 对 Codex 均生效
    for (const flowScope of ["plain", "workflow"] as const) {
      const handledDiff = await executeSlashCommandWithPriority({
        cmd: { command: "/diff", label: "/diff", description: "" },
        args: "",
        flowId: "flow-1",
        workspaceId: "ws-1",
        flowScope,
        capabilities: codexCaps,
        hasNativeSession: true,
        hasTurnDiffs: false,
        mergedProviderCommands: [],
        pluginCommands: [],
        hostApi: fakeHostApi,
        onPluginCommandResult: () => {},
        onOpenTurnDiff: () => {
          diffOpened += 1;
        },
        notifyWarn: (m) => warns.push(m),
        notifyOk: () => {},
        notifyErr: () => {},
        notifyInfo: () => {},
      });
      expect(handledDiff).toBe(true);
    }
    expect(diffOpened).toBe(2);
  });

  test("未传 capabilities 时 /diff 绝不误拒，且 onBeforeExecutePlugin 拦截 /diff 并给出提示", async () => {
    const warns: string[] = [];
    let artifactsOpened = 0;
    let diffOpened = 0;
    const fakeHostApi = {
      compactOrchestratorSession: async () => {},
      executePluginCommand: async () => {
        throw new Error("should not call plugin command");
      },
    };

    // 1. Workflow 未传 capabilities 但传入 hasTurnDiffs=false（模拟 store 兜底空数组）时，走兼容回退打开交付件而非误拒
    const handledCompatWorkflow = await executeSlashCommandWithPriority({
      cmd: { command: "/diff", label: "/diff", description: "" },
      args: "",
      flowId: "flow-compat",
      workspaceId: "ws-1",
      flowScope: "workflow",
      capabilities: undefined,
      hasTurnDiffs: false,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onOpenArtifacts: () => {
        artifactsOpened += 1;
      },
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledCompatWorkflow).toBe(true);
    expect(artifactsOpened).toBe(1);
    expect(warns).toEqual([]);

    // 2. 未传 capabilities 但已有历史 turnDiffs 时直接放行打开原生 Diff
    const handledHasDiffs = await executeSlashCommandWithPriority({
      cmd: { command: "/diff", label: "/diff", description: "" },
      args: "",
      flowId: "flow-compat",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: null,
      hasTurnDiffs: true,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onOpenTurnDiff: () => {
        diffOpened += 1;
      },
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledHasDiffs).toBe(true);
    expect(diffOpened).toBe(1);
    expect(warns).toEqual([]);

    // 3. onBeforeExecutePlugin 返回 false 时，/diff 必须同样被拦截并提示，绝不漏发为普通 prompt
    const handledNotReady = await executeSlashCommandWithPriority({
      cmd: { command: "/diff", label: "/diff", description: "" },
      args: "",
      flowId: "flow-compat",
      workspaceId: "ws-1",
      flowScope: "workflow",
      capabilities: codexCaps,
      hasTurnDiffs: false,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      onBeforeExecutePlugin: () => false,
      onOpenTurnDiff: () => {
        diffOpened += 1;
      },
      notifyWarn: (m) => warns.push(m),
      notifyOk: () => {},
      notifyErr: () => {},
      notifyInfo: () => {},
    });
    expect(handledNotReady).toBe(true);
    expect(diffOpened).toBe(1);
    expect(warns.length).toBe(1);
  });

  test("executeSlashCommandWithPriority 注入英文翻译器时全部门控与执行提示均输出英文且无硬编码中文", async () => {
    const warns: string[] = [];
    const infos: string[] = [];
    const oks: string[] = [];
    const enT = (key: MessageKey, params?: Record<string, string | number>) => {
      const tpl = en[key];
      if (!params) return tpl;
      return tpl.replace(/\{(\w+)\}/g, (_, k: string) =>
        params[k] !== undefined ? String(params[k]) : `{${k}}`
      );
    };
    const fakeHostApi = {
      compactOrchestratorSession: async () => {},
      executePluginCommand: async () => ({
        command: "/hello",
        output: "",
        exit_code: 0,
      }),
    };

    await executeSlashCommandWithPriority({
      cmd: { command: "/compact", label: "/compact", description: "" },
      args: "",
      flowId: "flow-en",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: dshCaps,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      t: enT,
      notifyWarn: (m) => warns.push(m),
      notifyOk: (m) => oks.push(m),
      notifyErr: () => {},
      notifyInfo: (m) => infos.push(m),
    });

    await executeSlashCommandWithPriority({
      cmd: { command: "/btw", label: "/btw", description: "" },
      args: "",
      flowId: "flow-en",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: claudeCaps,
      hasNativeSession: true,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      t: enT,
      notifyWarn: (m) => warns.push(m),
      notifyOk: (m) => oks.push(m),
      notifyErr: () => {},
      notifyInfo: (m) => infos.push(m),
    });

    await executeSlashCommandWithPriority({
      cmd: { command: "/diff", label: "/diff", description: "" },
      args: "",
      flowId: "flow-en",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: dshCaps,
      hasTurnDiffs: false,
      mergedProviderCommands: [],
      pluginCommands: [],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      t: enT,
      notifyWarn: (m) => warns.push(m),
      notifyOk: (m) => oks.push(m),
      notifyErr: () => {},
      notifyInfo: (m) => infos.push(m),
    });

    await executeSlashCommandWithPriority({
      cmd: { command: "/hello", label: "/hello", description: "" },
      args: "",
      flowId: "flow-en",
      workspaceId: "ws-1",
      flowScope: "plain",
      capabilities: claudeCaps,
      mergedProviderCommands: [],
      pluginCommands: [makePluginCmd("/hello", "Hello plugin")],
      hostApi: fakeHostApi,
      onPluginCommandResult: () => {},
      t: enT,
      notifyWarn: (m) => warns.push(m),
      notifyOk: (m) => oks.push(m),
      notifyErr: () => {},
      notifyInfo: (m) => infos.push(m),
    });

    expect(warns).toEqual([
      en["runtimeV3.slash.compactUnsupported"],
      en["runtimeV3.slash.turnDiffUnsupported"],
    ]);
    expect(infos).toEqual([en["runtimeV3.slash.sideQuestionNotReady"]]);
    expect(oks).toEqual(["Executed plugin command /hello"]);
    for (const msg of [...warns, ...infos, ...oks]) {
      expect(/[\u4e00-\u9fff]/.test(msg)).toBe(false);
    }
  });
});
