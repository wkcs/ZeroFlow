import { Fragment, useEffect, useMemo, useRef, type ReactNode } from "react";
import { Send } from "lucide-react";
import type { BotSummaryRecord, RoomDetailView, RoomMessageRecord } from "../../types";
import { useImeCompositionGuard } from "../../utils/ime";
import { MarkdownContent } from "../chat/MarkdownContent";
import { Button } from "../ui";
import { BotAvatar, HumanSelfAvatar } from "./BotAvatar";

/**
 * 清理群聊消息中的工具调用轨迹、思考块与中间态输出，
 * 仅保留面向人的最终自然语言 / Markdown 消息。
 */
export function sanitizeFinalRoomContent(raw: string): string {
  let cleaned = raw;
  // 剥离成对的思考与工具调用 XML 标签块
  cleaned = cleaned.replace(/<(thinking|thought|tool_call|tool_use|tool_result|function_calls|invoke)>[\s\S]*?<\/\1>/gi, "");
  // 过滤明显的纯工具执行日志行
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

/** 在纯文本气泡（自己发出的消息）中高亮 `@成员` 提及片段。 */
function renderPlainWithMentions(text: string): ReactNode[] {
  const parts = text.split(/(@[a-zA-Z0-9_-]+)/g);
  return parts.map((part, idx) => {
    if (part.startsWith("@") && part.length > 1) {
      return (
        <span key={idx} className="zf-room-mention">
          {part}
        </span>
      );
    }
    return <Fragment key={idx}>{part}</Fragment>;
  });
}

function avatarChar(label: string): string {
  const trimmed = label.trim();
  return trimmed ? trimmed.slice(0, 1).toUpperCase() : "助";
}

interface Props {
  roomDetail: RoomDetailView;
  bots: BotSummaryRecord[];
  draft: string;
  sending: boolean;
  onDraftChange: (next: string) => void;
  onSend: () => void;
}

/**
 * 微信 / 飞书风格的多助手协作群聊舞台：
 * - 只显示最终消息，自动过滤所有工具调用与中间思考过程；
 * - 连续同发送者（5 分钟内）消息归并，减少视觉噪点；
 * - 自己消息右对齐，他人与助手左对齐（圆角头像 + 昵称 + 柔和气泡 + Markdown 渲染）。
 */
export function RoomChatStage({
  roomDetail,
  bots,
  draft,
  sending,
  onDraftChange,
  onSend,
}: Props) {
  const feedEndRef = useRef<HTMLDivElement | null>(null);
  const ime = useImeCompositionGuard();

  const botMap = useMemo(() => {
    const map = new Map<string, BotSummaryRecord>();
    for (const b of bots) map.set(b.id, b);
    return map;
  }, [bots]);

  const roomBotOptions = useMemo(
    () =>
      roomDetail.members
        .filter((m) => m.member_kind === "bot")
        .map((m) => ({
          id: m.member_id,
          name: botMap.get(m.member_id)?.name ?? m.member_id,
        })),
    [roomDetail.members, botMap]
  );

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

  useEffect(() => {
    feedEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [visibleMessages.length, roomDetail.room.id]);

  const handleAppendMention = (botId: string) => {
    const token = `@${botId} `;
    const next =
      draft.length === 0 || draft.endsWith(" ") ? `${draft}${token}` : `${draft} ${token}`;
    onDraftChange(next);
  };

  return (
    <>
      <div className="zf-room-feed">
        <div className="zf-room-feed-inner">
          {visibleMessages.length === 0 ? (
            <div className="zf-room-empty">
              发送第一条消息开始协作，使用 @ 可点名指定助手回复
            </div>
          ) : (
            visibleMessages.map(({ msg, text }, idx) => {
              if (msg.sender_kind === "system") {
                return (
                  <div key={msg.id} className="zf-room-system-note">
                    {text}
                  </div>
                );
              }
              const isSelf = msg.sender_kind === "human" && msg.sender_id === "owner";
              const isBot = msg.sender_kind === "bot";
              const prev = idx > 0 ? visibleMessages[idx - 1].msg : null;
              const isGrouped =
                prev !== null &&
                prev.sender_kind !== "system" &&
                prev.sender_kind === msg.sender_kind &&
                prev.sender_id === msg.sender_id &&
                isWithinFiveMinutes(prev.created_at, msg.created_at);

              const botInfo = isBot ? botMap.get(msg.sender_id) ?? null : null;
              const displayName = isSelf
                ? "我"
                : isBot
                  ? botInfo?.name ?? msg.sender_id
                  : msg.sender_id;

              return (
                <div
                  key={msg.id}
                  className={`zf-room-row ${isSelf ? "is-self" : ""} ${isGrouped ? "is-grouped" : ""}`.trim()}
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
                        {isBot && <span className="zf-room-sender-role">助手</span>}
                        <span className="zf-tabular">{formatShortTime(msg.created_at)}</span>
                      </div>
                    )}
                    <div className="zf-room-bubble">
                      {isSelf ? (
                        <div className="zf-room-bubble-text">{renderPlainWithMentions(text)}</div>
                      ) : (
                        <MarkdownContent content={text} compact />
                      )}
                    </div>
                  </div>
                </div>
              );
            })
          )}
          <div ref={feedEndRef} />
        </div>
      </div>

      {/* 底部一体化悬浮输入壳（对齐 ChatComposer 视觉语言） */}
      <div className="zf-room-composer-outer">
        <div className="zf-room-composer-wrap">
          {roomBotOptions.length > 0 && (
            <div className="zf-room-mentions-bar">
              <span className="zf-room-mentions-label">点名</span>
              {roomBotOptions.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className="zf-room-mention-chip"
                  title={`插入 @${opt.id}`}
                  onClick={() => handleAppendMention(opt.id)}
                >
                  @{opt.name}
                </button>
              ))}
            </div>
          )}
          <div className="zf-room-composer-box">
            <textarea
              className="zf-room-composer-input"
              rows={2}
              value={draft}
              onChange={(e) => onDraftChange(e.target.value)}
              placeholder="发送群消息，输入 @ 可点名助手…"
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !ime.isImeEvent(e)) {
                  e.preventDefault();
                  if (draft.trim() && !sending) onSend();
                }
              }}
            />
            <div className="zf-room-composer-foot">
              <span className="zf-room-composer-hint">仅展示助手最终回复 · Enter 发送</span>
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
    </>
  );
}
