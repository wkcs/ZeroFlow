import { describe, expect, test } from "bun:test";
import {
  buildSlashMenuItems,
  extractSlashCommandName,
  findFirstTemplateSlotRange,
  isBuiltinSlashCommand,
  isRuntimeNativeSlashCommand,
  searchSlashMenuItems,
} from "../src/components/chat/composerSlashSearch";
import type { IndexedCommand, SharedSkill, SlashCommandDescriptor } from "../src/types";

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
});
