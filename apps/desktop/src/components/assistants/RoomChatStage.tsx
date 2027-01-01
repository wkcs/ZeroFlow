import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { AlertCircle, Send } from "lucide-react";
import type {
  BotSummaryRecord,
  RoomDetailView,
  RoomMentionRef,
  RoomMessageRecord,
} from "../../types";
import { useImeCompositionGuard } from "../../utils/ime";
import { useHostStore } from "../../stores/hostStore";
import { resolveHostDisplayName } from "../remote/HostSourceBadge";
import { MarkdownContent } from "../chat/MarkdownContent";
import { Badge, Button } from "../ui";
import { BotAvatar, HumanSelfAvatar } from "./BotAvatar";
import type { RoomLiveStream } from "./botChatStore";
import { parseBotKey } from "./botChatStore";
import {
  buildDirectoryFromRoomDetail,
  filterMentionCandidates,
  findActiveMentionQuery,
  insertMentionAtRange,
  isRoomMessageMentioningOwner,
  resolveRoomMemberDisplayName,
  tokenizeMentions,
  type ActiveMentionQuery,
  type RoomMentionCandidate,
} from "./roomMentions";

/**
 * 清理群聊消息中的工具调用轨迹、思考块与中间态输出，
 * 仅保留面向人的最终自然语言 / Markdown 消息。
 */
export function sanitizeFinalRoomContent(raw: string): string {
  let cleaned = raw;
  cleaned = cleaned.replace(
    /<(thinking|thought|tool_call|tool_use|tool_result|function_calls|invoke)>[\s\S]*?<\/\1>/gi,
    ""
  );
  const lines = cleaned.split("\n").filter((line) => {
    const t = line.trim();
    if (!t) return true;
    if (/^\[(tool|call|tool_call|tool_result|debug)\b[^\]]*\]/i.test(t)) return false;
    if (/^(calling tool|tool result|running tool)\s*[:：]/i.test(t)) return false;
    return true;
  });
  return lines.join("\n").replace(/\n{3,}/g, "\n\n").trim();
}

function formatShortTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function isWithinFiveMinutes(prevIso: string, currIso: string): boolean {
  const a = new Date(prevIso).getTime();
  const b = new Date(currIso).getTime();
  if (Number.isNaN(a) || Number.isNaN(b)) return false;
  return Math.abs(b - a) <= 5 * 60 * 1000;
}

function avatarChar(label: string): string {
  const trimmed = label.trim();
  return trimmed ? trimmed.slice(0, 1).toUpperCase() : "成";
}

/** 将纯文本片段内的 `@成员` 渲染为高亮胶囊，并统一替换为成员显示名称（绝不显示原始 ID）。 */
function renderMentionsInSegment(
  text: string,
  directory: RoomMentionCandidate[],
  messageMentions: RoomMentionRef[] | undefined,
  keyPrefix: string,
  highlightSelfMention: boolean
): ReactNode[] {
  const segments = tokenizeMentions(text, directory, messageMentions);
  return segments.map((seg, idx) => {
    if (seg.type === "mention") {
      const cls = [
        "zf-room-mention",
        highlightSelfMention && seg.isSelf ? "is-mention-me" : "",
      ]
        .filter(Boolean)
        .join(" ");
      const title =
        seg.displayName !== seg.memberId
          ? `${seg.displayName} (${seg.memberId})`
          : seg.displayName;
      return (
        <span key={`${keyPrefix}-m-${idx}`} className={cls} title={title}>
          @{seg.displayName}
        </span>
      );
    }
    return <Fragment key={`${keyPrefix}-t-${idx}`}>{seg.text}</Fragment>;
  });
}

interface Props {
  roomDetail: RoomDetailView;
  bots: BotSummaryRecord[];
  draft: string;
  sending: boolean;
  liveStreams?: RoomLiveStream[];
  onDraftChange: (next: string) => void;
  onSend: () => void;
}

/**
 * 现代聊天软件风格的多成员协作群聊舞台：
 * - 人与助手角色对等：Bot 与人类成员均可互相 `@` 提及并高亮显示名称；
 * - 输入 `@` 实时弹出可 `@` 成员列表（支持搜索、键盘上下选择、Enter/Tab 插入显示名称、Esc 关闭）；
 * - 输入框采用零宽度偏移 Highlight Backdrop + 透明文字 `<textarea>`，实时高亮 `@成员`；
 * - 支持消息级表情回复（`👀` 开始处理 / `✅` 已完成 / `⚠️` 异常）与助手实时流式气泡输出；
 * - 只显示最终消息，自动过滤所有工具调用与中间思考过程。
 */
export function RoomChatStage({
  roomDetail,
  bots,
  draft,
  sending,
  liveStreams = [],
  onDraftChange,
  onSend,
}: Props) {
  const feedEndRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const backdropRef = useRef<HTMLDivElement | null>(null);
  const mentionListRef = useRef<HTMLDivElement | null>(null);
  const ime = useImeCompositionGuard();
  const { hosts: savedHosts } = useHostStore();

  const [mentionQuery, setMentionQuery] = useState<ActiveMentionQuery | null>(null);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionDismissed, setMentionDismissed] = useState(false);

  const botMap = useMemo(() => {
    const map = new Map<string, BotSummaryRecord>();
    for (const b of bots) map.set(b.id, b);
    return map;
  }, [bots]);

  // 统一成员目录（同时涵盖人类 owner、外部同事与群内助手，角色对等）
  const memberDirectory = useMemo(
    () => buildDirectoryFromRoomDetail(roomDetail, bots),
    [roomDetail, bots]
  );

  // 输入框镜像层分段高亮（保持原始字符 1:1 对齐，确保 0px 光标偏移）
  const draftHighlightNodes = useMemo(() => {
    if (!draft) return null;
    const segments = tokenizeMentions(draft, memberDirectory);
    return segments.map((seg, idx) => {
      if (seg.type === "mention") {
        return (
          <mark key={`dm-${idx}`} className="zf-room-composer-mention">
            {seg.raw}
          </mark>
        );
      }
      return <Fragment key={`dt-${idx}`}>{seg.text}</Fragment>;
    });
  }, [draft, memberDirectory]);

  // 输入 @ 弹窗内实时过滤后的候选成员列表
  const mentionCandidates = useMemo(() => {
    if (!mentionQuery) return [];
    return filterMentionCandidates(memberDirectory, mentionQuery.query);
  }, [memberDirectory, mentionQuery]);

  const mentionOpen = !mentionDismissed && mentionQuery !== null;

  useEffect(() => {
    setMentionIndex(0);
  }, [mentionQuery?.start, mentionQuery?.query]);

  // 切换群聊时重置 @ 弹窗状态
  useEffect(() => {
    setMentionQuery(null);
    setMentionDismissed(false);
    setMentionIndex(0);
  }, [roomDetail.room.id]);

  // 键盘上下切换高亮项时自动滚动进可视区域
  useEffect(() => {
    if (!mentionOpen || !mentionListRef.current) return;
    const activeEl = mentionListRef.current.querySelector<HTMLElement>(
      `[data-mention-idx="${mentionIndex}"]`
    );
    activeEl?.scrollIntoView({ block: "nearest" });
  }, [mentionOpen, mentionIndex]);

  // 过滤掉工具类消息以及清理后为空的中间态占位消息
  const visibleMessages = useMemo(() => {
    const out: Array<{ msg: RoomMessageRecord; text: string }> = [];
    for (const msg of roomDetail.recent_messages) {
      if (msg.sender_kind === "tool") continue;
      const text = sanitizeFinalRoomContent(msg.content);
      if (!text) continue;
      out.push({ msg, text });
    }
    return out;
  }, [roomDetail.recent_messages]);

  const liveStreamLengthKey = useMemo(
    () => liveStreams.map((s) => `${s.botId}:${s.content.length}:${s.phase}`).join("|"),
    [liveStreams]
  );

  useEffect(() => {
    feedEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [visibleMessages.length, liveStreamLengthKey, roomDetail.room.id]);

  const refreshMentionState = useCallback((value: string, cursorPos: number) => {
    const found = findActiveMentionQuery(value, cursorPos);
    if (!found) {
      setMentionQuery(null);
      setMentionDismissed(false);
      return;
    }
    setMentionQuery(found);
    setMentionDismissed(false);
  }, []);

  const handleSelectMention = useCallback(
    (candidate: RoomMentionCandidate) => {
      if (!mentionQuery) return;
      const { text: nextText, cursor } = insertMentionAtRange(draft, mentionQuery, candidate);
      onDraftChange(nextText);
      setMentionQuery(null);
      setMentionDismissed(false);
      setMentionIndex(0);
      requestAnimationFrame(() => {
        const el = textareaRef.current;
        if (el) {
          el.focus();
          el.setSelectionRange(cursor, cursor);
        }
      });
    },
    [draft, mentionQuery, onDraftChange]
  );

  const renderMentionAvatar = (candidate: RoomMentionCandidate, size = 22) => {
    if (candidate.kind === "bot") {
      return (
        <BotAvatar
          botId={candidate.id}
          avatar={candidate.avatar}
          size={size}
          title={candidate.displayName}
        />
      );
    }
    if (candidate.isSelf) {
      return <HumanSelfAvatar size={size} title={candidate.displayName} />;
    }
    return (
      <div
        className="zf-asst-avatar is-sm"
        style={{ width: size, height: size, fontSize: "var(--zf-text-2xs)" }}
        title={candidate.displayName}
      >
        {avatarChar(candidate.displayName)}
      </div>
    );
  };

  return (
    <>
      <div className="zf-room-feed">
        <div className="zf-room-feed-inner">
          {visibleMessages.length === 0 ? (
            <div className="zf-room-empty">
              发送第一条消息开始协作，输入 @ 可选择并提及群成员或助手
            </div>
          ) : (
            visibleMessages.map(({ msg, text }, idx) => {
              if (msg.sender_kind === "system") {
                const isErrorNote =
                  msg.sender_id === "error" ||
                  Boolean(msg.card_state_json?.includes('"kind":"error"')) ||
                  /调用失败[:：]|推理超时/i.test(text);
                if (isErrorNote) {
                  return (
                    <div key={msg.id} className="zf-room-error-banner" role="alert">
                      <AlertCircle size={14} strokeWidth={1.5} className="zf-room-error-icon" />
                      <div className="zf-room-error-text">
                        {renderMentionsInSegment(
                          text,
                          memberDirectory,
                          msg.mentions,
                          `err-${msg.id}`,
                          true
                        )}
                      </div>
                    </div>
                  );
                }
                return (
                  <div key={msg.id} className="zf-room-system-note">
                    {renderMentionsInSegment(
                      text,
                      memberDirectory,
                      msg.mentions,
                      `sys-${msg.id}`,
                      true
                    )}
                  </div>
                );
              }
              const isSelf = msg.sender_kind === "human" && msg.sender_id === "owner";
              const isBot = msg.sender_kind === "bot";
              const mentionsMe = !isSelf && isRoomMessageMentioningOwner(msg, memberDirectory);
              const prev = idx > 0 ? visibleMessages[idx - 1].msg : null;
              const isGrouped =
                prev !== null &&
                prev.sender_kind !== "system" &&
                prev.sender_kind === msg.sender_kind &&
                prev.sender_id === msg.sender_id &&
                (prev.reply_to_id ?? "") === (msg.reply_to_id ?? "") &&
                isWithinFiveMinutes(prev.created_at, msg.created_at);

              const botInfo = isBot ? botMap.get(msg.sender_id) ?? null : null;
              const senderHostId = isBot ? parseBotKey(msg.sender_id).hostId : "local";
              const isRemoteSender = isBot && senderHostId !== "local";
              const displayName = resolveRoomMemberDisplayName(
                memberDirectory,
                msg.sender_kind,
                msg.sender_id,
                bots
              );
              const roleLabel = isRemoteSender
                ? resolveHostDisplayName(senderHostId, savedHosts)
                : isBot
                  ? "助手"
                  : "成员";

              return (
                <div
                  key={msg.id}
                  className={[
                    "zf-room-row",
                    isSelf ? "is-self" : "",
                    isGrouped ? "is-grouped" : "",
                    mentionsMe ? "is-mentioning-me" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  <div className="zf-room-avatar-slot">
                    {!isGrouped &&
                      (isBot ? (
                        <BotAvatar
                          botId={msg.sender_id}
                          avatar={botInfo?.avatar}
                          size={34}
                          title={displayName}
                        />
                      ) : isSelf ? (
                        <HumanSelfAvatar size={34} title={displayName} />
                      ) : (
                        <div className="zf-asst-avatar" title={displayName}>
                          {avatarChar(displayName)}
                        </div>
                      ))}
                  </div>

                  <div className="zf-room-content-col">
                    {!isGrouped && (
                      <div className="zf-room-sender-line">
                        {!isSelf && <span className="zf-room-sender-name">{displayName}</span>}
                        {!isSelf &&
                          (isRemoteSender ? (
                            <Badge variant="info" title={`远端主机：${senderHostId}`}>
                              {roleLabel}
                            </Badge>
                          ) : (
                            <span className="zf-room-sender-role">{roleLabel}</span>
                          ))}
                        {mentionsMe && (
                          <span className="zf-room-mention-me-tag">提及了你</span>
                        )}
                        <span className="zf-tabular">{formatShortTime(msg.created_at)}</span>
                      </div>
                    )}
                    <div className="zf-room-bubble">
                      {isSelf ? (
                        <div className="zf-room-bubble-text">
                          {renderMentionsInSegment(
                            text,
                            memberDirectory,
                            msg.mentions,
                            `msg-${msg.id}`,
                            false
                          )}
                        </div>
                      ) : (
                        <MarkdownContent
                          content={text}
                          compact
                          transformText={(seg, keyPrefix) =>
                            renderMentionsInSegment(
                              seg,
                              memberDirectory,
                              msg.mentions,
                              `${msg.id}-${keyPrefix}`,
                              true
                            )
                          }
                        />
                      )}
                    </div>
                    {msg.reactions && msg.reactions.length > 0 && (
                      <div className="zf-room-reactions" aria-label="成员处理反馈">
                        {msg.reactions.map((rx) => {
                          const statusTitle =
                            rx.status === "working"
                              ? `${rx.actor_name} 已看到并开始处理`
                              : rx.status === "error"
                                ? `${rx.actor_name} 处理失败`
                                : `${rx.actor_name} 已处理完成`;
                          return (
                            <span
                              key={`${rx.actor_kind}:${rx.actor_id}`}
                              className={`zf-room-reaction-pill is-${rx.status}`}
                              title={statusTitle}
                            >
                              <span className="zf-room-reaction-emoji" aria-hidden="true">
                                {rx.emoji}
                              </span>
                              <span className="zf-room-reaction-actor">{rx.actor_name}</span>
                            </span>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </div>
              );
            })
          )}
          {liveStreams.map((stream) => {
            const botInfo = botMap.get(stream.botId) ?? null;
            const streamHostId = parseBotKey(stream.botId).hostId;
            const isRemoteStream = streamHostId !== "local";
            const displayName = resolveRoomMemberDisplayName(
              memberDirectory,
              "bot",
              stream.botId,
              bots
            );
            const cleaned = sanitizeFinalRoomContent(stream.content);
            return (
              <div key={`stream-${stream.botId}`} className="zf-room-row is-streaming">
                <div className="zf-room-avatar-slot">
                  <BotAvatar
                    botId={stream.botId}
                    avatar={botInfo?.avatar}
                    size={34}
                    title={displayName}
                  />
                </div>
                <div className="zf-room-content-col">
                  <div className="zf-room-sender-line">
                    <span className="zf-room-sender-name">{displayName}</span>
                    {isRemoteStream ? (
                      <Badge variant="info" title={`远端主机：${streamHostId}`}>
                        {resolveHostDisplayName(streamHostId, savedHosts)}
                      </Badge>
                    ) : (
                      <span className="zf-room-sender-role">助手</span>
                    )}
                    <span className="zf-room-streaming-badge">
                      {cleaned ? "正在输出…" : stream.statusText || "正在思考…"}
                    </span>
                  </div>
                  <div className="zf-room-bubble is-streaming">
                    {cleaned ? (
                      <MarkdownContent
                        content={cleaned}
                        compact
                        transformText={(seg, keyPrefix) =>
                          renderMentionsInSegment(
                            seg,
                            memberDirectory,
                            undefined,
                            `stream-${stream.botId}-${keyPrefix}`,
                            true
                          )
                        }
                      />
                    ) : (
                      <div className="zf-room-streaming-status">
                        <span>{stream.statusText || "正在思考…"}</span>
                        <span className="zf-room-streaming-dots" aria-hidden="true">
                          <i />
                          <i />
                          <i />
                        </span>
                      </div>
                    )}
                  </div>
                </div>
              </div>
            );
          })}
          <div ref={feedEndRef} />
        </div>
      </div>

      {/* 底部一体化悬浮输入壳（对齐 ChatComposer 视觉语言，内含 @ 成员弹出列表与输入框高亮层） */}
      <div className="zf-room-composer-outer">
        <div className="zf-room-composer-wrap">
          <div className="zf-room-composer-anchor">
            {mentionOpen && (
              <div
                ref={mentionListRef}
                className="zf-composer-popover zf-room-mention-popover"
                role="listbox"
                aria-label="选择要提及的群成员"
              >
                <div className="zf-room-mention-popover-head">
                  <span>群成员</span>
                  <span className="zf-tabular">{mentionCandidates.length}</span>
                </div>
                {mentionCandidates.length === 0 ? (
                  <div className="zf-room-mention-empty">没有匹配的群成员</div>
                ) : (
                  mentionCandidates.map((cand, idx) => {
                    const isActive = idx === mentionIndex;
                    const tooltip =
                      cand.displayName !== cand.id
                        ? `${cand.displayName} (${cand.id})`
                        : cand.displayName;
                    return (
                      <button
                        key={`${cand.kind}:${cand.id}`}
                        type="button"
                        role="option"
                        data-mention-idx={idx}
                        aria-selected={isActive}
                        className={`zf-room-mention-option ${isActive ? "is-active" : ""}`.trim()}
                        title={tooltip}
                        onMouseDown={(e) => {
                          // 阻止 textarea 失焦，确保点击后直接插入并保持编辑焦点
                          e.preventDefault();
                        }}
                        onMouseEnter={() => setMentionIndex(idx)}
                        onClick={() => handleSelectMention(cand)}
                      >
                        {renderMentionAvatar(cand, 24)}
                        <span className="zf-room-mention-option-name">{cand.displayName}</span>
                        <span className="zf-room-mention-option-role">
                          {cand.hostId
                            ? resolveHostDisplayName(cand.hostId, savedHosts)
                            : cand.roleLabel}
                        </span>
                      </button>
                    );
                  })
                )}
              </div>
            )}

            <div className="zf-room-composer-box">
              <div className="zf-room-composer-editor">
                <div
                  ref={backdropRef}
                  className="zf-room-composer-backdrop"
                  aria-hidden="true"
                >
                  {draftHighlightNodes}
                  {draft.endsWith("\n") ? "\n\u200b" : "\u200b"}
                </div>
                <textarea
                  ref={textareaRef}
                  className="zf-room-composer-input"
                  rows={2}
                  value={draft}
                  onChange={(e) => {
                    const val = e.target.value;
                    const cursor = e.target.selectionStart ?? val.length;
                    onDraftChange(val);
                    refreshMentionState(val, cursor);
                  }}
                  onScroll={(e) => {
                    if (backdropRef.current) {
                      backdropRef.current.scrollTop = e.currentTarget.scrollTop;
                      backdropRef.current.scrollLeft = e.currentTarget.scrollLeft;
                    }
                  }}
                  onClick={(e) => {
                    const target = e.currentTarget;
                    refreshMentionState(target.value, target.selectionStart ?? target.value.length);
                  }}
                  onKeyUp={(e) => {
                    // 避免方向键 / 回车 / Escape 刚操作完菜单后立刻重新覆盖
                    if (
                      e.key === "ArrowDown" ||
                      e.key === "ArrowUp" ||
                      e.key === "Enter" ||
                      e.key === "Escape" ||
                      e.key === "Tab"
                    ) {
                      return;
                    }
                    const target = e.currentTarget;
                    refreshMentionState(target.value, target.selectionStart ?? target.value.length);
                  }}
                  onBlur={() => {
                    setMentionQuery(null);
                    setMentionDismissed(false);
                  }}
                  placeholder="发送群消息，输入 @ 可提及成员或助手…"
                  onCompositionStart={ime.onCompositionStart}
                  onCompositionEnd={(e) => {
                    ime.onCompositionEnd();
                    const target = e.currentTarget;
                    refreshMentionState(target.value, target.selectionStart ?? target.value.length);
                  }}
                  onKeyDown={(e) => {
                    if (ime.isImeEvent(e)) return;

                    if (mentionOpen) {
                      if (e.key === "ArrowDown") {
                        if (mentionCandidates.length > 0) {
                          e.preventDefault();
                          setMentionIndex((prev) => (prev + 1) % mentionCandidates.length);
                        }
                        return;
                      }
                      if (e.key === "ArrowUp") {
                        if (mentionCandidates.length > 0) {
                          e.preventDefault();
                          setMentionIndex(
                            (prev) => (prev - 1 + mentionCandidates.length) % mentionCandidates.length
                          );
                        }
                        return;
                      }
                      if (e.key === "Enter" || e.key === "Tab") {
                        if (mentionCandidates.length > 0) {
                          e.preventDefault();
                          const chosen = mentionCandidates[mentionIndex] ?? mentionCandidates[0];
                          if (chosen) handleSelectMention(chosen);
                          return;
                        }
                      }
                      if (e.key === "Escape") {
                        e.preventDefault();
                        setMentionDismissed(true);
                        return;
                      }
                    }

                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      if (draft.trim() && !sending) onSend();
                    }
                  }}
                />
              </div>
              <div className="zf-room-composer-foot">
                <span className="zf-room-composer-hint">
                  输入 @ 提及成员或助手 · Enter 发送
                </span>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={sending || !draft.trim()}
                  title="发送群消息"
                  aria-label="发送群消息"
                  onClick={onSend}
                >
                  <Send size={13} strokeWidth={1.5} /> {sending ? "发送中…" : "发送"}
                </Button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </>
  );
}
