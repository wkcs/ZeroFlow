/**
 * 协作群聊 `@提及` 纯函数工具集：
 * - 人与助手角色对等，统一构建含 `owner`、外部同事与群内助手的成员目录；
 * - 始终优先展示成员友好显示名称（而非原始 ID），同时兼容匹配历史消息里的 `@ID`、`@主人`、`@我`；
 * - 支持输入 `@` 触发词定位、模糊筛选、安全边界匹配（防邮箱误伤）与消息文本分段高亮。
 */
import type {
  BotSummaryRecord,
  RoomDetailView,
  RoomMemberRecord,
  RoomMentionRef,
  RoomMessageRecord,
} from "../../types";

export const OWNER_MEMBER_ID = "owner";
export const OWNER_SELF_DISPLAY = "我";

export interface RoomMentionCandidate {
  kind: "human" | "bot";
  id: string;
  displayName: string;
  /** 可匹配的全部别名（显示名称、ID、外部 ID，以及 owner 的「我 / 主人 / owner」）。 */
  aliases: string[];
  isSelf: boolean;
  avatar?: string | null;
  roleLabel: string;
  /** 仅远端跨机 Bot 成员填充来源主机 ID，本机成员留空。 */
  hostId?: string;
}

export interface ActiveMentionQuery {
  /** `@` 符号在文本中的起始索引。 */
  start: number;
  /** 当前光标位置（不包含）。 */
  end: number;
  /** `@` 之后到光标前的过滤关键词。 */
  query: string;
}

export type MentionSegment =
  | { type: "text"; text: string }
  | {
      type: "mention";
      raw: string;
      displayName: string;
      memberKind: "human" | "bot";
      memberId: string;
      isSelf: boolean;
    };

/**
 * 构建当前群聊的统一成员目录（人与助手角色对等）。
 * 即使旧群聊数据库中尚未记录 `human:owner`，也自动兜底补入「我」。
 */
export function buildRoomMemberDirectory(
  members: RoomMemberRecord[],
  bots: BotSummaryRecord[]
): RoomMentionCandidate[] {
  const botMap = new Map<string, BotSummaryRecord>();
  for (const b of bots) {
    botMap.set(b.id, b);
  }

  const out: RoomMentionCandidate[] = [];
  const seen = new Set<string>();

  const pushUnique = (aliases: string[], val: string | null | undefined) => {
    const t = val?.trim() ?? "";
    if (t && !aliases.includes(t)) {
      aliases.push(t);
    }
  };

  for (const m of members) {
    const kind: "human" | "bot" = m.member_kind === "bot" ? "bot" : "human";
    const key = `${kind}:${m.member_id}`;
    if (seen.has(key)) continue;
    seen.add(key);

    if (kind === "human" && m.member_id === OWNER_MEMBER_ID) {
      const aliases: string[] = [];
      pushUnique(aliases, OWNER_SELF_DISPLAY);
      pushUnique(aliases, "主人");
      pushUnique(aliases, OWNER_MEMBER_ID);
      if (m.display_name && m.display_name !== OWNER_SELF_DISPLAY) {
        pushUnique(aliases, m.display_name);
      }
      out.push({
        kind: "human",
        id: OWNER_MEMBER_ID,
        displayName: OWNER_SELF_DISPLAY,
        aliases,
        isSelf: true,
        roleLabel: "你",
      });
      continue;
    }

    if (kind === "bot") {
      const sepIdx = m.member_id.indexOf("::");
      const memberHostId = sepIdx > 0 ? m.member_id.slice(0, sepIdx) : undefined;
      const memberRawBotId = sepIdx > 0 ? m.member_id.slice(sepIdx + 2) : m.member_id;
      const botInfo = botMap.get(m.member_id);
      const displayName =
        botInfo?.name?.trim() ||
        m.display_name?.trim() ||
        (memberHostId ? `${memberRawBotId}@${memberHostId}` : m.member_id);
      const aliases: string[] = [];
      pushUnique(aliases, displayName);
      pushUnique(aliases, m.display_name);
      pushUnique(aliases, m.member_id);
      if (memberHostId && memberHostId !== "local") {
        pushUnique(aliases, `${memberRawBotId}@${memberHostId}`);
      }
      pushUnique(aliases, m.external_id);
      out.push({
        kind: "bot",
        id: m.member_id,
        displayName,
        aliases,
        isSelf: false,
        avatar: botInfo?.avatar ?? null,
        roleLabel: memberHostId && memberHostId !== "local" ? "远端助手" : "助手",
        hostId: memberHostId && memberHostId !== "local" ? memberHostId : undefined,
      });
      continue;
    }

    const displayName = m.display_name?.trim() || m.member_id;
    const aliases: string[] = [];
    pushUnique(aliases, displayName);
    pushUnique(aliases, m.member_id);
    pushUnique(aliases, m.external_id);
    out.push({
      kind: "human",
      id: m.member_id,
      displayName,
      aliases,
      isSelf: false,
      roleLabel: "成员",
    });
  }

  // 兜底确保人类自己始终是群内对等成员
  if (!seen.has(`human:${OWNER_MEMBER_ID}`)) {
    out.unshift({
      kind: "human",
      id: OWNER_MEMBER_ID,
      displayName: OWNER_SELF_DISPLAY,
      aliases: [OWNER_SELF_DISPLAY, "主人", OWNER_MEMBER_ID],
      isSelf: true,
      roleLabel: "你",
    });
  }

  return out;
}

/** 快捷根据 `RoomDetailView` 构建群成员目录。 */
export function buildDirectoryFromRoomDetail(
  roomDetail: RoomDetailView,
  bots: BotSummaryRecord[]
): RoomMentionCandidate[] {
  return buildRoomMemberDirectory(roomDetail.members, bots);
}

/** 根据发送者类型与 ID 解析友好显示名称（避免在 UI 裸露原始 ID）。 */
export function resolveRoomMemberDisplayName(
  directory: RoomMentionCandidate[],
  kind: string,
  id: string,
  bots?: BotSummaryRecord[]
): string {
  if (kind === "human" && id === OWNER_MEMBER_ID) {
    return OWNER_SELF_DISPLAY;
  }
  const matched = directory.find((c) => c.kind === kind && c.id === id);
  if (matched) return matched.displayName;
  if (kind === "bot" && bots) {
    const bot = bots.find((b) => b.id === id);
    if (bot?.name?.trim()) return bot.name.trim();
  }
  return id;
}

/** 校验 `@` 左侧字符边界，防止邮箱（如 `user@example.com`）误触发。 */
function isValidLeftBoundary(prev: string | undefined): boolean {
  if (!prev) return true;
  return !/[a-zA-Z0-9_.]/.test(prev);
}

/** 校验 `@别名` 右侧字符边界：ASCII 别名防止前缀撞名（如 `@bot-a` 误命中 `@bot-ab`）。 */
function isValidRightBoundary(alias: string, next: string | undefined): boolean {
  const last = alias.slice(-1);
  if (!/[a-zA-Z0-9_-]/.test(last)) {
    return true;
  }
  if (!next) return true;
  return !/[a-zA-Z0-9_-]/.test(next);
}

/**
 * 在输入光标前检测当前激活的 `@查询`：
 * - `@` 左侧须为行首或非词字符（排除邮箱）；
 * - `@` 与光标之间不能存在空白符或换行。
 */
export function findActiveMentionQuery(
  text: string,
  cursorPos: number
): ActiveMentionQuery | null {
  const clamped = Math.max(0, Math.min(cursorPos, text.length));
  const beforeCursor = text.slice(0, clamped);
  for (let i = beforeCursor.length - 1; i >= 0; i -= 1) {
    const ch = beforeCursor[i];
    if (/\s/.test(ch)) {
      return null;
    }
    if (ch === "@") {
      const prev = i > 0 ? beforeCursor[i - 1] : undefined;
      if (!isValidLeftBoundary(prev)) {
        return null;
      }
      const query = beforeCursor.slice(i + 1);
      // 若连续输入第二个 @ 视为重开提及，避免无效长匹配
      if (query.includes("@")) return null;
      return { start: i, end: clamped, query };
    }
  }
  return null;
}

/** 按关键词过滤可 `@` 的成员列表（同时覆盖人与助手，默认他人优先、「我」置底）。 */
export function filterMentionCandidates(
  directory: RoomMentionCandidate[],
  query: string
): RoomMentionCandidate[] {
  const q = query.trim().toLowerCase();
  const sorted = [...directory].sort((a, b) => {
    if (a.isSelf !== b.isSelf) return a.isSelf ? 1 : -1;
    return 0;
  });
  if (!q) return sorted;
  return sorted.filter((c) => {
    if (c.displayName.toLowerCase().includes(q)) return true;
    if (c.id.toLowerCase().includes(q)) return true;
    if (c.roleLabel.toLowerCase().includes(q)) return true;
    return c.aliases.some((alias) => alias.toLowerCase().includes(q));
  });
}

/** 将选中的成员以 `@显示名称 ` 形式插入文本，返回更新后的文本与新光标位置。 */
export function insertMentionAtRange(
  text: string,
  range: ActiveMentionQuery,
  candidate: RoomMentionCandidate
): { text: string; cursor: number } {
  const before = text.slice(0, range.start);
  const after = text.slice(range.end);
  const needSpaceAfter = after.length === 0 || !/^\s/.test(after);
  const insertion = `@${candidate.displayName}${needSpaceAfter ? " " : ""}`;
  return {
    text: `${before}${insertion}${after}`,
    cursor: before.length + insertion.length,
  };
}

interface AliasEntry {
  alias: string;
  displayName: string;
  memberKind: "human" | "bot";
  memberId: string;
  isSelf: boolean;
}

function buildAliasEntries(
  directory: RoomMentionCandidate[],
  messageMentions?: RoomMentionRef[]
): AliasEntry[] {
  const map = new Map<string, AliasEntry>();
  const addEntry = (entry: AliasEntry) => {
    const key = entry.alias.trim();
    if (!key) return;
    if (!map.has(key)) {
      map.set(key, { ...entry, alias: key });
    }
  };

  for (const c of directory) {
    for (const alias of c.aliases) {
      addEntry({
        alias,
        displayName: c.displayName,
        memberKind: c.kind,
        memberId: c.id,
        isSelf: c.isSelf,
      });
    }
  }

  // 合并消息结构化 mentions（防止某位历史成员已退群后无法还原显示名）
  if (messageMentions) {
    for (const ref of messageMentions) {
      const memberKind: "human" | "bot" = ref.kind === "bot" ? "bot" : "human";
      const isSelf = memberKind === "human" && ref.id === OWNER_MEMBER_ID;
      const matched = directory.find((c) => c.kind === memberKind && c.id === ref.id);
      const displayName = isSelf
        ? OWNER_SELF_DISPLAY
        : matched?.displayName || ref.display_name || ref.id;
      addEntry({ alias: displayName, displayName, memberKind, memberId: ref.id, isSelf });
      addEntry({ alias: ref.display_name, displayName, memberKind, memberId: ref.id, isSelf });
      addEntry({ alias: ref.id, displayName, memberKind, memberId: ref.id, isSelf });
      if (isSelf) {
        addEntry({ alias: "主人", displayName, memberKind, memberId: ref.id, isSelf: true });
        addEntry({ alias: OWNER_SELF_DISPLAY, displayName, memberKind, memberId: ref.id, isSelf: true });
      }
    }
  }

  // 即使在没有目录上下文时，也确保常见 owner 提及可映射为 `@我`
  for (const ownerAlias of [OWNER_SELF_DISPLAY, "主人", OWNER_MEMBER_ID]) {
    addEntry({
      alias: ownerAlias,
      displayName: OWNER_SELF_DISPLAY,
      memberKind: "human",
      memberId: OWNER_MEMBER_ID,
      isSelf: true,
    });
  }

  // 按别名长度降序排列，防止前缀短别名先命中截断长显示名
  return Array.from(map.values()).sort((a, b) => b.alias.length - a.alias.length);
}

/**
 * 将文本切分为普通文本与 `@成员` 高亮片段：
 * - 命中成员目录或消息结构化 `mentions` 的原始 `@ID` / `@主人` / `@显示名称`，统一输出为显示名称；
 * - 严格校验左右边界，不误伤邮箱或无意义 `@` 字符。
 */
export function tokenizeMentions(
  text: string,
  directory: RoomMentionCandidate[],
  messageMentions?: RoomMentionRef[]
): MentionSegment[] {
  if (!text || !text.includes("@")) {
    return text ? [{ type: "text", text }] : [];
  }
  const entries = buildAliasEntries(directory, messageMentions);
  const out: MentionSegment[] = [];
  let plainBuf = "";
  let i = 0;

  const flushPlain = () => {
    if (plainBuf) {
      out.push({ type: "text", text: plainBuf });
      plainBuf = "";
    }
  };

  while (i < text.length) {
    if (text[i] === "@") {
      const prev = i > 0 ? text[i - 1] : undefined;
      if (isValidLeftBoundary(prev)) {
        const rest = text.slice(i + 1);
        const matched = entries.find((entry) => {
          if (!rest.startsWith(entry.alias)) return false;
          const next = rest[entry.alias.length];
          return isValidRightBoundary(entry.alias, next);
        });
        if (matched) {
          flushPlain();
          const raw = `@${matched.alias}`;
          out.push({
            type: "mention",
            raw,
            displayName: matched.displayName,
            memberKind: matched.memberKind,
            memberId: matched.memberId,
            isSelf: matched.isSelf,
          });
          i += raw.length;
          continue;
        }
      }
    }
    plainBuf += text[i];
    i += 1;
  }

  flushPlain();
  return out;
}

/** 将一段文本里的 `@ID` / `@主人` 统一替换为 `@显示名称`（用于左侧会话列表预览）。 */
export function formatMentionsAsPlainDisplay(
  text: string,
  directory: RoomMentionCandidate[],
  messageMentions?: RoomMentionRef[]
): string {
  return tokenizeMentions(text, directory, messageMentions)
    .map((seg) => (seg.type === "mention" ? `@${seg.displayName}` : seg.text))
    .join("");
}

/** 判断一条群消息是否显式 `@` 了人类自己（`owner`）。 */
export function isRoomMessageMentioningOwner(
  msg: RoomMessageRecord,
  directory: RoomMentionCandidate[]
): boolean {
  if (msg.sender_kind === "human" && msg.sender_id === OWNER_MEMBER_ID) {
    return false;
  }
  if (msg.mentions?.some((m) => m.kind === "human" && m.id === OWNER_MEMBER_ID)) {
    return true;
  }
  return tokenizeMentions(msg.content, directory, msg.mentions).some(
    (seg) => seg.type === "mention" && seg.isSelf
  );
}
