import type { IndexedCommand, SharedSkill, SlashCommandDescriptor } from "../../types";

export type SlashMenuCategory = "builtin" | "provider" | "plugin" | "skill";

export interface SlashMenuItem {
  id: string;
  category: SlashMenuCategory;
  /** The full slash invocation string, e.g. `/compact`, `/model`, `/skill:sp-tdd` */
  command: string;
  /** Bare command or skill name without leading `/` or `skill:` */
  name: string;
  label: string;
  description: string;
  argumentHint?: string;
  sourceLabel?: string;
  /** Built-in workflow commands and provider commands must start at position 0; `/model` and skills work anywhere. */
  mustBeAtStart: boolean;
  /** When true, selecting with Enter inserts `${command} ` into the input instead of immediately submitting. */
  insertOnly?: boolean;
}

export interface SlashTriggerMatch {
  query: string;
  rangeStart: number;
  rangeEnd: number;
}

function clampCursor(text: string, cursorInput: number): number {
  if (!Number.isFinite(cursorInput)) return text.length;
  return Math.max(0, Math.min(text.length, Math.floor(cursorInput)));
}

/** A second `/` or `\` makes the token a file path (e.g. `/src/main.rs`), never a slash command. */
function isPathToken(text: string, tokenStart: number, cursor: number): boolean {
  let tokenEnd = cursor;
  while (tokenEnd < text.length && !/\s/.test(text[tokenEnd] ?? "")) {
    tokenEnd += 1;
  }
  return /[/\\]/.test(text.slice(tokenStart + 1, tokenEnd));
}

export function detectSlashTrigger(
  text: string,
  cursorInput: number
): SlashTriggerMatch | null {
  const cursor = clampCursor(text, cursorInput);
  let idx = cursor - 1;
  while (idx >= 0 && !/\s/.test(text[idx] ?? "")) {
    idx -= 1;
  }
  const tokenStart = idx + 1;
  const token = text.slice(tokenStart, cursor);
  if (!token.startsWith("/")) return null;
  if (isPathToken(text, tokenStart, cursor)) return null;
  return {
    query: token.slice(1),
    rangeStart: tokenStart,
    rangeEnd: cursor,
  };
}

export function replaceTextRange(
  text: string,
  rangeStart: number,
  rangeEnd: number,
  replacement: string
): { text: string; cursor: number } {
  const safeStart = Math.max(0, Math.min(text.length, rangeStart));
  const safeEnd = Math.max(safeStart, Math.min(text.length, rangeEnd));
  const nextText = `${text.slice(0, safeStart)}${replacement}${text.slice(safeEnd)}`;
  return { text: nextText, cursor: safeStart + replacement.length };
}

/** True when the draft invokes a slash command rather than a file path like `/src/a.ts`. */
export function isSlashCommandText(text: string, attachmentsCount: number): boolean {
  if (attachmentsCount > 0) return false;
  const trimmed = text.trim();
  if (!trimmed.startsWith("/")) return false;
  const firstToken = trimmed.split(/\s+/, 1)[0] ?? "";
  if (firstToken.length <= 1) return false;
  if (/[/\\]/.test(firstToken.slice(1))) return false;
  return /^\/[\w:.-]+$/u.test(firstToken);
}

const SKILL_RELOAD_COMMANDS = new Set(["/reload-skills", "/reload-plugins"]);

export function isSkillReloadCommand(text: string): boolean {
  const firstToken = text.trim().split(/\s+/, 1)[0]?.toLowerCase() ?? "";
  return SKILL_RELOAD_COMMANDS.has(firstToken);
}

const BUILTIN_ITEMS: SlashMenuItem[] = [
  {
    id: "builtin:model",
    category: "builtin",
    command: "/model",
    name: "model",
    label: "/model",
    description: "打开模型选择器，切换当前运行时、模型与思考等级",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: false,
  },
  {
    id: "builtin:clear",
    category: "builtin",
    command: "/clear",
    name: "clear",
    label: "/clear",
    description: "开启全新运行时会话（保留上方历史消息与分割线）",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
  },
  {
    id: "builtin:status",
    category: "builtin",
    command: "/status",
    name: "status",
    label: "/status",
    description: "汇报当前工作流节点、运行时会话与阻塞状态",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
  },
  {
    id: "builtin:dispatch",
    category: "builtin",
    command: "/dispatch",
    name: "dispatch",
    label: "/dispatch",
    description: "立即推进并派发下一个就绪工作流节点",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
  },
  {
    id: "builtin:recover",
    category: "builtin",
    command: "/recover",
    name: "recover",
    label: "/recover",
    description: "扫描中断节点与挂起审批，执行断点恢复",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
  },
  {
    id: "builtin:rework",
    category: "builtin",
    command: "/rework",
    name: "rework",
    label: "/rework",
    description: "触发指定节点定向返工",
    argumentHint: "<node_key> <返工原因>",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
    insertOnly: true,
  },
  {
    id: "builtin:diff",
    category: "builtin",
    command: "/diff",
    name: "diff",
    label: "/diff",
    description: "切换至右侧交付件面板查看变更 Diff",
    sourceLabel: "ZeroFlow",
    mustBeAtStart: true,
  },
];

const BUILTIN_COMMAND_SET = new Set(BUILTIN_ITEMS.map((item) => item.command.toLowerCase()));

/** 判断斜杠命令是否属于 ZeroFlow 内置保留命令（单一真相源，防止同名插件命令劫持内置指令）。 */
export function isBuiltinSlashCommand(command: string): boolean {
  const bare = command.trim().replace(/^\/+/, "").toLowerCase();
  if (!bare) return false;
  return BUILTIN_COMMAND_SET.has(`/${bare}`);
}

function commandRequiresInsert(cmd: SlashCommandDescriptor): boolean {
  const hint = cmd.argument_hint?.trim() ?? "";
  if (!hint) return false;
  // Hints like `<required>` require arguments; `[optional]` can be submitted directly or Tab-completed
  return hint.includes("<") && !hint.startsWith("[");
}

function formatSourceLabel(
  source: string | null | undefined,
  runtimeDisplayName: string
): string {
  switch (source?.trim().toLowerCase()) {
    case "project":
    case "workspace":
      return "项目";
    case "user":
    case "personal":
      return "用户";
    case "builtin":
      return runtimeDisplayName;
    case "custom":
      return "自定义";
    default:
      return runtimeDisplayName;
  }
}

export function buildSlashMenuItems(params: {
  runtimeId: string;
  runtimeDisplayName: string;
  providerCommands: SlashCommandDescriptor[];
  pluginCommands?: IndexedCommand[];
  sharedSkills: SharedSkill[];
  supportsCompact: boolean;
  isAtPromptStart: boolean;
}): SlashMenuItem[] {
  const {
    runtimeDisplayName,
    providerCommands,
    pluginCommands = [],
    sharedSkills,
    supportsCompact,
    isAtPromptStart,
  } = params;

  const skillItemsMap = new Map<string, SlashMenuItem>();

  for (const desc of providerCommands) {
    if (desc.kind !== "skill") continue;
    const key = desc.name.trim().toLowerCase();
    if (!key || skillItemsMap.has(key)) continue;
    skillItemsMap.set(key, {
      id: `skill:provider:${key}`,
      category: "skill",
      command: `/skill:${desc.name.trim()}`,
      name: desc.name.trim(),
      label: `/skill:${desc.name.trim()}`,
      description: desc.description?.trim() || "调用运行时技能",
      sourceLabel: formatSourceLabel(desc.source, runtimeDisplayName),
      mustBeAtStart: false,
      insertOnly: true,
    });
  }

  for (const sk of sharedSkills) {
    if (!sk.enabled) continue;
    const rawName = (sk.id || sk.name).trim();
    const key = rawName.toLowerCase();
    if (!key || skillItemsMap.has(key)) continue;
    skillItemsMap.set(key, {
      id: `skill:shared:${key}`,
      category: "skill",
      command: `/skill:${rawName}`,
      name: rawName,
      label: `/skill:${rawName}`,
      description: sk.description?.trim() || sk.name,
      sourceLabel: sk.source === "builtin" ? "ZeroFlow 技能" : "共享技能",
      mustBeAtStart: false,
      insertOnly: true,
    });
  }

  // 对与技能同名的 Provider 斜杠命令去重
  const skillKeys = new Set(skillItemsMap.keys());
  const providerItems: SlashMenuItem[] = [];
  const seenProviderCmds = new Set<string>();

  for (const desc of providerCommands) {
    if (desc.kind === "skill") continue;
    const cleanName = desc.name.trim().replace(/^\/+/, "");
    const lower = cleanName.toLowerCase();
    if (!cleanName || seenProviderCmds.has(lower)) continue;
    if (lower === "clear" || lower === "model") continue;
    if (lower === "compact" && !supportsCompact) continue;
    if (skillKeys.has(lower)) continue;
    seenProviderCmds.add(lower);

    providerItems.push({
      id: `provider:${lower}`,
      category: "provider",
      command: `/${cleanName}`,
      name: cleanName,
      label: `/${cleanName}`,
      description: desc.description?.trim() || "运行运行时原生命令",
      argumentHint: desc.argument_hint?.trim() || undefined,
      sourceLabel: formatSourceLabel(desc.source, runtimeDisplayName),
      mustBeAtStart: true,
      insertOnly: commandRequiresInsert(desc),
    });
  }

  const pluginItems: SlashMenuItem[] = [];
  const seenPluginCmds = new Set<string>();
  for (const cmd of pluginCommands) {
    const bare = cmd.command.trim().replace(/^\/+/, "");
    const lowerBare = bare.toLowerCase();
    if (!lowerBare) continue;
    const normalized = `/${lowerBare}`;
    if (BUILTIN_COMMAND_SET.has(normalized) || seenPluginCmds.has(normalized)) continue;
    seenPluginCmds.add(normalized);
    const hint = cmd.argument_hint?.trim() || undefined;
    pluginItems.push({
      id: `plugin:${lowerBare}`,
      category: "plugin",
      command: normalized,
      name: lowerBare,
      label: normalized,
      description: cmd.description?.trim() || "执行插件扩展指令",
      argumentHint: hint,
      sourceLabel: cmd.plugin_name,
      mustBeAtStart: true,
      insertOnly: Boolean(hint),
    });
  }

  const allItems = [...BUILTIN_ITEMS, ...providerItems, ...pluginItems, ...skillItemsMap.values()];
  return isAtPromptStart ? allItems : allItems.filter((item) => !item.mustBeAtStart);
}

function scoreField(value: string, query: string): number | null {
  if (!value) return null;
  if (value === query) return 0;
  if (value.startsWith(query)) return 2;
  if (
    value
      .split(/[-_:/\s]+/)
      .some((seg) => seg.length > 0 && seg.startsWith(query))
  ) {
    return 4;
  }
  if (value.includes(query)) return 8;
  return null;
}

export function searchSlashMenuItems(
  items: SlashMenuItem[],
  rawQuery: string
): SlashMenuItem[] {
  const query = rawQuery.trim().replace(/^\/+/, "").toLowerCase();
  if (!query) return items;

  const categoryWeight: Record<SlashMenuCategory, number> = {
    builtin: 0,
    provider: 1,
    plugin: 2,
    skill: 3,
  };

  const scored: Array<{ item: SlashMenuItem; score: number }> = [];
  for (const item of items) {
    const primary = item.category === "skill" ? `skill:${item.name}`.toLowerCase() : item.name.toLowerCase();
    const altName = item.name.toLowerCase();
    const desc = item.description.toLowerCase();

    const s1 = scoreField(primary, query);
    const s2 = scoreField(altName, query);
    const s3 = desc.includes(query) ? 24 : null;
    const candidates = [s1, s2, s3].filter((n): n is number => n !== null);
    if (candidates.length === 0) continue;
    scored.push({ item, score: Math.min(...candidates) });
  }

  scored.sort((a, b) => {
    if (a.score !== b.score) return a.score - b.score;
    const cw = categoryWeight[a.item.category] - categoryWeight[b.item.category];
    if (cw !== 0) return cw;
    return a.item.label.localeCompare(b.item.label);
  });

  return scored.map((s) => s.item);
}
