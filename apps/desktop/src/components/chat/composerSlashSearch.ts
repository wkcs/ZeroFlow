/**
 * 斜杠命令作用域隔离（PlainChat vs Workflow）、5 组分类、4 级同名去重与模板槽位解析。
 *
 * 与 Rust 端 `crates/zf-contracts/src/slash_policy.rs` 及 `crates/zf-runtime-kit/src/command_scan.rs` 保持 1:1 对齐。
 */

import type {
  IndexedCommand,
  RuntimeCapability,
  SharedSkill,
  SlashCommandDescriptor,
} from "../../types";

/** 会话斜杠命令作用域。 */
export type SlashFlowScope = "plain" | "workflow";

/** 斜杠菜单 5 组分类（`mcp_prompt` 与 `skill` 同级，均让位于 `builtin` 与 `provider`）。 */
export type SlashMenuCategory = "builtin" | "provider" | "mcp_prompt" | "plugin" | "skill";

export interface SlashMenuItem {
  id: string;
  category: SlashMenuCategory;
  /** 完整斜杠调用串，如 `/compact`、`/model`、`/skill:sp-tdd` */
  command: string;
  /** 裸命令或技能名（无前导 `/` 或 `skill:`） */
  name: string;
  label: string;
  description: string;
  argumentHint?: string;
  sourceLabel?: string;
  /** 可选别名列表，参与检索打分 */
  aliases?: string[];
  /** 内置工作流命令与 Provider 命令必须位于行首；`/model` 与技能可出现在任意位置 */
  mustBeAtStart: boolean;
  /** 为 true 时按 Enter 仅将命令插入输入框并聚焦占位槽位，不直接提交 */
  insertOnly?: boolean;
}

export interface SlashTriggerMatch {
  query: string;
  rangeStart: number;
  rangeEnd: number;
}

export interface TemplateSlotRange {
  start: number;
  end: number;
  token: string;
}

function clampCursor(text: string, cursorInput: number): number {
  if (!Number.isFinite(cursorInput)) return text.length;
  return Math.max(0, Math.min(text.length, Math.floor(cursorInput)));
}

/** 出现第二个 `/` 或 `\` 时视作文件路径（如 `/src/main.rs`），不视作斜杠命令。 */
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

/** 提取前导 `/` 命令名（仅匹配 `[A-Za-z0-9][A-Za-z0-9_:-]*`，排除 `/usr/bin` 与 `/ foo`）。 */
export function extractSlashCommandName(text: string): string | null {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("/")) return null;
  const rest = trimmed.slice(1);
  // 严禁先跳过前导空白，避免 `/ foo` 误匹配为 `foo`
  const wsIdx = rest.search(/\s/);
  const token = wsIdx === -1 ? rest : rest.slice(0, wsIdx);
  if (!/^[A-Za-z0-9][A-Za-z0-9_:-]*$/.test(token)) {
    return null;
  }
  return token;
}

/** 判断草稿是否调用斜杠命令（而非 `/src/a.ts` 文件路径）。 */
export function isSlashCommandText(text: string, attachmentsCount: number): boolean {
  if (attachmentsCount > 0) return false;
  return extractSlashCommandName(text) !== null;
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

const BUILTIN_BTW_ITEM: SlashMenuItem = {
  id: "builtin:btw",
  category: "builtin",
  command: "/btw",
  name: "btw",
  label: "/btw",
  description: "发起独立支线问答，不写入主会话",
  argumentHint: "<问题>",
  sourceLabel: "ZeroFlow",
  mustBeAtStart: true,
  insertOnly: true,
};

const BUILTIN_NATIVE_DIFF_ITEM: SlashMenuItem = {
  id: "builtin:diff",
  category: "builtin",
  command: "/diff",
  name: "diff",
  label: "/diff",
  description: "查看运行时原生轮次变更 Diff",
  sourceLabel: "ZeroFlow",
  mustBeAtStart: true,
};

const PLAIN_BUILTIN_NAMES = new Set(["model", "clear"]);
const WORKFLOW_BUILTIN_NAMES = new Set(BUILTIN_ITEMS.map((item) => item.name.toLowerCase()));
const WORKFLOW_ONLY_ALWAYS_BLOCKED = new Set(["dispatch", "recover", "rework"]);
const WORKFLOW_ONLY_NATIVE_ALLOWED = new Set(["status", "diff"]);

/** 判断斜杠命令是否属于指定作用域的 ZeroFlow 内置保留指令（默认 `"workflow"` 兼容存量调用方）。 */
export function isBuiltinSlashCommand(
  command: string,
  flowScope: SlashFlowScope = "workflow"
): boolean {
  const bare = command.trim().replace(/^\/+/, "").toLowerCase();
  if (!bare) return false;
  return flowScope === "plain" ? PLAIN_BUILTIN_NAMES.has(bare) : WORKFLOW_BUILTIN_NAMES.has(bare);
}

/** 判断名称是否符合 `mcp__<srv>__<prompt>` 或 `mcp:<srv>:<prompt>` 规范。 */
function isMcpPromptName(normName: string): boolean {
  if (normName.startsWith("mcp__")) {
    const rest = normName.slice("mcp__".length);
    const sep = rest.indexOf("__");
    return sep > 0 && sep + 2 < rest.length;
  }
  if (normName.startsWith("mcp:")) {
    const rest = normName.slice("mcp:".length);
    const sep = rest.indexOf(":");
    return sep > 0 && sep + 1 < rest.length;
  }
  return false;
}

/** 与 Rust `classify_slash_command_kind` 对齐的命令来源分类归一化。 */
function classifySlashDescriptorKind(desc: SlashCommandDescriptor): "provider" | "mcp_prompt" | "skill" {
  const normName = desc.name.trim().replace(/^\/+/, "").toLowerCase();
  const s = desc.source?.trim().toLowerCase() ?? "";
  const sourceIsMcp =
    s === "mcp" ||
    s.startsWith("mcp:") ||
    s.startsWith("mcp_") ||
    s.startsWith("mcp-") ||
    s.startsWith("mcp/") ||
    s.endsWith(":mcp");
  if (sourceIsMcp || isMcpPromptName(normName)) {
    return "mcp_prompt";
  }
  const kind = desc.kind?.trim().toLowerCase() ?? "command";
  if (kind === "mcp_prompt" || kind === "mcp-prompt" || kind === "mcp") {
    return "mcp_prompt";
  }
  if (kind === "skill") {
    return "skill";
  }
  return "provider";
}

/** 判断指定命令是否由当前运行时原生声明（非 `skill`、非 `mcp_prompt`），匹配名称或别名。 */
export function isRuntimeNativeSlashCommand(
  command: string,
  providerCommands: readonly SlashCommandDescriptor[]
): boolean {
  const norm = command.trim().replace(/^\/+/, "").toLowerCase();
  if (!norm) return false;
  return providerCommands.some((desc) => {
    if (classifySlashDescriptorKind(desc) !== "provider") return false;
    const name = desc.name.trim().replace(/^\/+/, "").toLowerCase();
    if (name === norm) return true;
    return (desc.aliases ?? []).some(
      (alias) => alias.trim().replace(/^\/+/, "").toLowerCase() === norm
    );
  });
}

/** 查找文本中首个闭合且非空的 `{{slot}}` 模板占位符起止偏移。 */
export function findFirstTemplateSlotRange(text: string): TemplateSlotRange | null {
  let offset = 0;
  while (offset < text.length) {
    const open = text.indexOf("{{", offset);
    if (open === -1) return null;
    const close = text.indexOf("}}", open + 2);
    if (close === -1) return null;
    const inner = text.slice(open + 2, close);
    if (inner.trim().length > 0 && !inner.includes("\n")) {
      return {
        start: open,
        end: close + 2,
        token: text.slice(open, close + 2),
      };
    }
    offset = close + 2;
  }
  return null;
}

function commandRequiresInsert(cmd: SlashCommandDescriptor): boolean {
  if (cmd.insert_only) return true;
  const hint = cmd.argument_hint?.trim() ?? "";
  if (!hint) return false;
  if (findFirstTemplateSlotRange(hint) !== null) return true;
  // `<required>` 需填参数；`[optional]` 允许直接提交或 Tab 补全
  return hint.includes("<") && !hint.startsWith("[");
}

function normalizeAliases(raw: readonly string[] | undefined, selfName: string): string[] | undefined {
  if (!raw || raw.length === 0) return undefined;
  const selfLower = selfName.toLowerCase();
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of raw) {
    const cleaned = item.trim().replace(/^\/+/, "");
    const lower = cleaned.toLowerCase();
    if (!cleaned || lower === selfLower || seen.has(lower)) continue;
    seen.add(lower);
    out.push(cleaned);
  }
  return out.length > 0 ? out : undefined;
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
    case "mcp":
      return "MCP";
    default:
      return runtimeDisplayName;
  }
}

export function buildSlashMenuItems(params: {
  runtimeId: string;
  runtimeDisplayName: string;
  flowScope?: SlashFlowScope;
  providerCommands: SlashCommandDescriptor[];
  pluginCommands?: IndexedCommand[];
  sharedSkills: SharedSkill[];
  /** 旧版兼容标志；提供 `capabilities` 时以 `capabilities.supports_compact` 为准 */
  supportsCompact?: boolean;
  /** Phase 3A 运行时能力声明，严格门控 `/compact`、`/btw`、`/diff` */
  capabilities?: Partial<RuntimeCapability> | null;
  /** 当前会话是否具备活跃/绑定的原生厂商会话（`/btw` 必要前提） */
  hasNativeSession?: boolean;
  /** 当前会话是否已有运行时原生轮次 Diff 记录 */
  hasTurnDiffs?: boolean;
  isAtPromptStart: boolean;
}): SlashMenuItem[] {
  const {
    runtimeDisplayName,
    flowScope = "workflow",
    providerCommands,
    pluginCommands = [],
    sharedSkills,
    supportsCompact,
    capabilities,
    hasNativeSession = false,
    hasTurnDiffs,
    isAtPromptStart,
  } = params;

  const hasExplicitCaps = capabilities !== undefined && capabilities !== null;
  const hasExplicitDiffGate = hasExplicitCaps || hasTurnDiffs !== undefined;
  const allowCompact = hasExplicitCaps
    ? Boolean(capabilities.supports_compact)
    : Boolean(supportsCompact);
  const allowCompactInstructions = hasExplicitCaps
    ? Boolean(capabilities.supports_compact_instructions)
    : false;
  const allowBtw =
    hasExplicitCaps &&
    capabilities.side_question !== undefined &&
    capabilities.side_question !== "none" &&
    Boolean(hasNativeSession);
  const allowTurnDiff = hasExplicitDiffGate
    ? Boolean(capabilities?.supports_turn_diff) || Boolean(hasTurnDiffs)
    : false;

  // 严格能力门控拦截：不支持的能力绝不通过任何分组泄漏无效入口
  const isBlockedByCapability = (nameLower: string): boolean => {
    if (nameLower === "compact" && !allowCompact) return true;
    if (nameLower === "btw" && !allowBtw) return true;
    if (nameLower === "diff" && hasExplicitDiffGate && !allowTurnDiff) return true;
    return false;
  };

  // 严格 4 级同名去重优先级：builtin > provider > mcp_prompt / skill > plugin
  const claimedNames = new Set<string>();

  // 1. builtin（按 flowScope 与 Phase 3A 能力门控装配；Workflow 与 PlainChat 对 /btw、/diff 一致）
  const baseBuiltins =
    flowScope === "plain"
      ? BUILTIN_ITEMS.filter((item) => PLAIN_BUILTIN_NAMES.has(item.name.toLowerCase()))
      : hasExplicitDiffGate
        ? BUILTIN_ITEMS.filter((item) => item.name.toLowerCase() !== "diff")
        : BUILTIN_ITEMS;

  const builtinItems: SlashMenuItem[] = [...baseBuiltins];
  if (allowBtw) {
    builtinItems.push(BUILTIN_BTW_ITEM);
  }
  if (hasExplicitDiffGate && allowTurnDiff) {
    builtinItems.push(BUILTIN_NATIVE_DIFF_ITEM);
  }
  for (const item of builtinItems) {
    claimedNames.add(item.name.toLowerCase());
  }

  // 2. provider（优先于同名的 mcp_prompt / skill / plugin）
  const providerItems: SlashMenuItem[] = [];
  for (const desc of providerCommands) {
    if (classifySlashDescriptorKind(desc) !== "provider") continue;
    const cleanName = desc.name.trim().replace(/^\/+/, "");
    const lower = cleanName.toLowerCase();
    if (!cleanName || claimedNames.has(lower) || isBlockedByCapability(lower)) continue;
    if (flowScope === "plain" && WORKFLOW_ONLY_ALWAYS_BLOCKED.has(lower)) continue;
    claimedNames.add(lower);

    const argumentHint =
      lower === "compact" && hasExplicitCaps && !allowCompactInstructions
        ? undefined
        : desc.argument_hint?.trim() || undefined;
    providerItems.push({
      id: `provider:${lower}`,
      category: "provider",
      command: `/${cleanName}`,
      name: cleanName,
      label: `/${cleanName}`,
      description: desc.description?.trim() || "运行运行时原生命令",
      argumentHint,
      sourceLabel: formatSourceLabel(desc.source, runtimeDisplayName),
      aliases: normalizeAliases(desc.aliases, cleanName),
      mustBeAtStart: true,
      insertOnly:
        lower === "compact" && hasExplicitCaps && !allowCompactInstructions
          ? false
          : commandRequiresInsert(desc),
    });
  }

  // 当运行时声明 supports_compact 且静态扫描列表未显式包含 compact 时，自动注入受控原生 /compact 项
  if (allowCompact && hasExplicitCaps && !claimedNames.has("compact")) {
    claimedNames.add("compact");
    providerItems.push({
      id: "provider:compact",
      category: "provider",
      command: "/compact",
      name: "compact",
      label: "/compact",
      description: "压缩当前原生会话上下文",
      argumentHint: allowCompactInstructions ? "[压缩重点]" : undefined,
      sourceLabel: runtimeDisplayName,
      mustBeAtStart: true,
      insertOnly: false,
    });
  }

  // 3a. mcp_prompt（与 skill 同级，让位于 builtin 与 provider）
  const mcpPromptItems: SlashMenuItem[] = [];
  for (const desc of providerCommands) {
    if (classifySlashDescriptorKind(desc) !== "mcp_prompt") continue;
    const cleanName = desc.name.trim().replace(/^\/+/, "");
    const lower = cleanName.toLowerCase();
    if (!cleanName || claimedNames.has(lower) || isBlockedByCapability(lower)) continue;
    if (
      flowScope === "plain" &&
      (WORKFLOW_ONLY_ALWAYS_BLOCKED.has(lower) || WORKFLOW_ONLY_NATIVE_ALLOWED.has(lower))
    ) {
      continue;
    }
    claimedNames.add(lower);

    mcpPromptItems.push({
      id: `mcp_prompt:${lower}`,
      category: "mcp_prompt",
      command: `/${cleanName}`,
      name: cleanName,
      label: `/${cleanName}`,
      description: desc.description?.trim() || "调用 MCP 提示模板",
      argumentHint: desc.argument_hint?.trim() || undefined,
      sourceLabel: desc.source?.trim() || "MCP",
      aliases: normalizeAliases(desc.aliases, cleanName),
      mustBeAtStart: true,
      insertOnly: commandRequiresInsert(desc),
    });
  }

  // 3b. skill（provider skill 优先于 sharedSkills，让位于 builtin 与 provider）
  const skillItems: SlashMenuItem[] = [];
  const seenSkillKeys = new Set<string>();
  const isBlockedInPlainNonProvider = (nameLower: string): boolean =>
    flowScope === "plain" &&
    (WORKFLOW_ONLY_ALWAYS_BLOCKED.has(nameLower) ||
      WORKFLOW_ONLY_NATIVE_ALLOWED.has(nameLower));

  for (const desc of providerCommands) {
    if (classifySlashDescriptorKind(desc) !== "skill") continue;
    const cleanName = desc.name.trim();
    const key = cleanName.toLowerCase();
    if (
      !cleanName ||
      seenSkillKeys.has(key) ||
      claimedNames.has(key) ||
      isBlockedByCapability(key) ||
      isBlockedInPlainNonProvider(key)
    ) {
      continue;
    }
    seenSkillKeys.add(key);
    claimedNames.add(key);
    skillItems.push({
      id: `skill:provider:${key}`,
      category: "skill",
      command: `/skill:${cleanName}`,
      name: cleanName,
      label: `/skill:${cleanName}`,
      description: desc.description?.trim() || "调用运行时技能",
      sourceLabel: formatSourceLabel(desc.source, runtimeDisplayName),
      aliases: normalizeAliases(desc.aliases, cleanName),
      mustBeAtStart: false,
      insertOnly: true,
    });
  }

  for (const sk of sharedSkills) {
    if (!sk.enabled) continue;
    const rawName = (sk.id || sk.name).trim();
    const key = rawName.toLowerCase();
    if (
      !rawName ||
      seenSkillKeys.has(key) ||
      claimedNames.has(key) ||
      isBlockedByCapability(key) ||
      isBlockedInPlainNonProvider(key)
    ) {
      continue;
    }
    seenSkillKeys.add(key);
    claimedNames.add(key);
    skillItems.push({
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

  // 4. plugin（最低优先级，绝不覆盖 builtin / provider / mcp_prompt / skill）
  const pluginItems: SlashMenuItem[] = [];
  for (const cmd of pluginCommands) {
    const bare = cmd.command.trim().replace(/^\/+/, "");
    const lowerBare = bare.toLowerCase();
    if (
      !lowerBare ||
      claimedNames.has(lowerBare) ||
      isBlockedByCapability(lowerBare) ||
      isBlockedInPlainNonProvider(lowerBare)
    ) {
      continue;
    }
    claimedNames.add(lowerBare);
    const hint = cmd.argument_hint?.trim() || undefined;
    pluginItems.push({
      id: `plugin:${lowerBare}`,
      category: "plugin",
      command: `/${lowerBare}`,
      name: lowerBare,
      label: `/${lowerBare}`,
      description: cmd.description?.trim() || "执行插件扩展指令",
      argumentHint: hint,
      sourceLabel: cmd.plugin_name,
      mustBeAtStart: true,
      insertOnly: Boolean(hint),
    });
  }

  const allItems = [
    ...builtinItems,
    ...providerItems,
    ...mcpPromptItems,
    ...skillItems,
    ...pluginItems,
  ];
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
    mcp_prompt: 2,
    skill: 2,
    plugin: 3,
  };

  const scored: Array<{ item: SlashMenuItem; score: number }> = [];
  for (const item of items) {
    const primary =
      item.category === "skill" ? `skill:${item.name}`.toLowerCase() : item.name.toLowerCase();
    const altName = item.name.toLowerCase();
    const desc = item.description.toLowerCase();

    const candidates: number[] = [];
    for (const s of [scoreField(primary, query), scoreField(altName, query)]) {
      if (s !== null) candidates.push(s);
    }
    for (const alias of item.aliases ?? []) {
      const sa = scoreField(alias.toLowerCase(), query);
      if (sa !== null) candidates.push(sa);
    }
    if (desc.includes(query)) {
      candidates.push(24);
    }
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
