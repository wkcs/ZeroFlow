import { useState, type CSSProperties, type ReactNode } from "react";
import { Shuffle } from "lucide-react";
import { Button } from "../ui";
import { isImageAvatar } from "./BotAvatar";

/**
 * 群聊头像与助手头像刻意区分：
 * - 助手是圆角方底的单人肖像；
 * - 群聊是正圆里的一组人（两人到四人，有前后），点状小眼，不是单人豆豆眼大头。
 * 存储：`mark:<id>` 固定群像，`seal:<8位十六进制>` 按种子换衣色，或图片地址。
 */

const SEAL_PREFIX = "seal:";
const MARK_PREFIX = "mark:";

interface SealPalette {
  bg: string;
  a: string;
  b: string;
  c: string;
}

interface RoomMark {
  id: string;
  label: string;
  palette: number;
  motif: number;
}

const PALETTES: readonly SealPalette[] = [
  { bg: "#f6efe4", a: "#e5633f", b: "#3d5870", c: "#3e5c4a" },
  { bg: "#e7f0ea", a: "#2f4a3c", b: "#c47a4a", c: "#415278" },
  { bg: "#e7eef3", a: "#3d5870", b: "#e5633f", c: "#6b5344" },
  { bg: "#f3eee6", a: "#6b5344", b: "#2c4e8a", c: "#c45c4a" },
  { bg: "#f8eee8", a: "#8a3d32", b: "#e7b15a", c: "#3e5c4a" },
  { bg: "#eeeaf2", a: "#5c4d6a", b: "#d08a62", c: "#3d5870" },
  { bg: "#eef3ea", a: "#5d6b48", b: "#c4885a", c: "#2a3b54" },
  { bg: "#f6f1e6", a: "#c45c4a", b: "#415278", c: "#8a6844" },
];

const ROOM_MARKS: readonly RoomMark[] = [
  { id: "trio", label: "对谈", palette: 0, motif: 0 },
  { id: "pair", label: "并肩", palette: 1, motif: 1 },
  { id: "huddle", label: "三人", palette: 2, motif: 2 },
  { id: "four", label: "靠近", palette: 3, motif: 3 },
  { id: "depth", label: "前后", palette: 4, motif: 4 },
  { id: "steps", label: "错落", palette: 5, motif: 5 },
  { id: "line", label: "相望", palette: 6, motif: 6 },
  { id: "ring", label: "围拢", palette: 7, motif: 7 },
];

function hashString(input: string): number {
  let h = 0;
  for (let i = 0; i < input.length; i += 1) {
    h = (h * 31 + input.charCodeAt(i)) >>> 0;
  }
  return h;
}

export function formatRoomSeal(seed: number): string {
  return `${SEAL_PREFIX}${(seed >>> 0).toString(16).padStart(8, "0")}`;
}

function parseSeal(avatar?: string | null): number | null {
  const raw = avatar?.trim() ?? "";
  if (!raw.startsWith(SEAL_PREFIX)) return null;
  const body = raw.slice(SEAL_PREFIX.length);
  if (!/^[0-9a-f]{1,8}$/i.test(body)) return null;
  const n = Number.parseInt(body, 16);
  return Number.isFinite(n) ? n >>> 0 : null;
}

function randomSeal(avoid?: number): number {
  const buf = new Uint32Array(1);
  if (typeof crypto !== "undefined" && crypto.getRandomValues) {
    crypto.getRandomValues(buf);
  } else {
    buf[0] = Math.floor(Math.random() * 0x1_0000_0000);
  }
  let seed = buf[0] >>> 0;
  if (avoid != null && seed === (avoid >>> 0)) seed = (seed + 0x9e3779b9) >>> 0;
  return seed;
}

const EYE = "#2d1f18";
const BLUSH = "#f0a098";

/** 半身像以脸心为原点。比例对齐助手肖像：圆脸、胶囊眼、腮红，只是缩小后并排。 */
function Bust({
  x,
  y,
  s,
  skin,
  shade,
  hair,
  hairHi,
  shirt,
  hairStyle,
}: {
  x: number;
  y: number;
  s: number;
  skin: string;
  shade: string;
  hair: string;
  hairHi: string;
  shirt: string;
  hairStyle: "short" | "bob" | "bangs";
}) {
  return (
    <g transform={`translate(${x} ${y}) scale(${s})`}>
      {hairStyle === "bob" && (
        <path d="M-13 2c0-12 5.5-18 13-18s13 6 13 18v14c-4 2-22 2-26 0z" fill={hair} />
      )}
      <path d="M-15 16c1.2-9 6-12 15-12s13.8 3 15 12v14h-30z" fill={shirt} />
      <ellipse cx="0" cy="9" rx="5" ry="3" fill={shade} />
      <circle cx="-11" cy="1" r="2.3" fill={shade} />
      <circle cx="11" cy="1" r="2.3" fill={shade} />
      <rect x="-9.5" y="-11" width="19" height="20" rx="9" fill={skin} />
      {hairStyle === "short" && (
        <>
          <path d="M-10.5 1C-11-10-4-15 0-15s11 5 10.5 16c-1.2-4-3.5-6.2-7-6.2-2.6 0-4.2 1-5.4 2.6-1.2-1.4-2.2-1-3.6-.8-1.4 1.4-2.2 2.2-3.5 2.8z" fill={hair} />
          <path d="M-4 -12c2.4-1.8 6-2.2 8.4-1" stroke={hairHi} strokeWidth="1.6" strokeLinecap="round" fill="none" />
        </>
      )}
      {hairStyle === "bob" && (
        <path d="M-9.2 1C-8.6-9-3.5-13.5 0-13.5S9.2-8.5 9.6 1C7-3 4-4.6 1.6-4.8c-1.2 1.6-2.4 2.2-3.4 1.4-.6-1.6-1.4-2.4-2.2-2.2-1.4 1.6-2.8 2.4-4.4 2.2-.6-1-.8-.4-1.8.4z" fill={hairHi} />
      )}
      {hairStyle === "bangs" && (
        <>
          <path d="M-10 2C-9.5-8-4-12 0-12s9.5 4 10 14c-2.4-3.2-5.2-4.8-8.2-4.8S-7.2-1.2-10 2z" fill={hair} />
          <path d="M-3.5 -10c2.2-1.4 5.2-1.6 7.4-.6" stroke={hairHi} strokeWidth="1.5" strokeLinecap="round" fill="none" />
        </>
      )}
      <rect x="-5.4" y="-2.2" width="2.1" height="4.6" rx="1.05" fill={EYE} />
      <rect x="3.2" y="-2.2" width="2.1" height="4.6" rx="1.05" fill={EYE} />
      <ellipse cx="-6.4" cy="3.4" rx="2.1" ry="1.15" fill={BLUSH} opacity="0.7" />
      <ellipse cx="6.4" cy="3.4" rx="2.1" ry="1.15" fill={BLUSH} opacity="0.7" />
    </g>
  );
}

function motifNode(motif: number, palette: SealPalette): ReactNode {
  const bust = (
    x: number,
    y: number,
    s: number,
    skin: string,
    shade: string,
    hair: string,
    hairHi: string,
    shirt: string,
    hairStyle: "short" | "bob" | "bangs",
  ) => (
    <Bust x={x} y={y} s={s} skin={skin} shade={shade} hair={hair} hairHi={hairHi} shirt={shirt} hairStyle={hairStyle} />
  );
  const fair = ["#f7d2b4", "#e7b997"] as const;
  const warm = ["#fde0ca", "#efcab1"] as const;
  const tan = ["#e8b896", "#d4a07a"] as const;
  switch (motif % 8) {
    case 0:
      return (
        <>
          {bust(43, 30, 1.22, warm[0], warm[1], "#5b3d31", "#6b493b", palette.b, "bob")}
          {bust(22, 31, 1.28, fair[0], fair[1], "#5e3a28", "#764b36", palette.a, "short")}
        </>
      );
    case 1:
      return (
        <>
          {bust(22, 31, 1.26, fair[0], fair[1], "#2c2d35", "#3d3e48", palette.a, "bangs")}
          {bust(43, 31, 1.26, tan[0], tan[1], "#c2a36a", "#e2c48a", palette.b, "short")}
        </>
      );
    case 2:
      return (
        <>
          {bust(44, 28, 1.05, warm[0], warm[1], "#3a2a2c", "#5a4044", palette.b, "bob")}
          {bust(20, 28, 1.05, fair[0], fair[1], "#6b3e28", "#8a5538", palette.a, "short")}
          {bust(32, 34, 1.2, tan[0], tan[1], "#2c2d35", "#45424e", palette.c, "bangs")}
        </>
      );
    case 3:
      return (
        <>
          {bust(24, 30, 1.2, fair[0], fair[1], "#8a3d32", "#a35242", palette.a, "bob")}
          {bust(42, 32, 1.16, warm[0], warm[1], "#1c1e24", "#3a3d48", palette.b, "short")}
        </>
      );
    case 4:
      return (
        <>
          {bust(20, 27, 1.12, tan[0], tan[1], "#5e3a28", "#764b36", palette.a, "bangs")}
          {bust(42, 34, 1.28, fair[0], fair[1], "#415278", "#6b493b", palette.c, "bob")}
        </>
      );
    case 5:
      return (
        <>
          {bust(18, 32, 1.08, fair[0], fair[1], "#c2a36a", "#e2c48a", palette.a, "short")}
          {bust(34, 26, 1.16, warm[0], warm[1], "#2c2d35", "#3d3e48", palette.b, "bangs")}
          {bust(48, 33, 1.05, tan[0], tan[1], "#5b3d31", "#6b493b", palette.c, "bob")}
        </>
      );
    case 6:
      return (
        <>
          {bust(22, 31, 1.24, warm[0], warm[1], "#3a2a2c", "#5a4044", palette.a, "bob")}
          {bust(43, 31, 1.24, fair[0], fair[1], "#6b3e28", "#8a5538", palette.c, "short")}
        </>
      );
    default:
      return (
        <>
          {bust(46, 27, 1.02, fair[0], fair[1], "#8a5538", "#c2a36a", palette.b, "short")}
          {bust(18, 27, 1.02, tan[0], tan[1], "#2c2d35", "#3d3e48", palette.a, "bangs")}
          {bust(32, 34, 1.18, warm[0], warm[1], "#5e3a28", "#764b36", palette.c, "bob")}
        </>
      );
  }
}

function SealGlyph({ paletteIndex, motif, turn }: { paletteIndex: number; motif: number; turn: number }) {
  const palette = PALETTES[paletteIndex % PALETTES.length];
  return (
    <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
      <rect width="64" height="64" fill={palette.bg} />
      <g transform={`rotate(${turn} 32 32)`}>{motifNode(motif, palette)}</g>
    </svg>
  );
}

/** 未指定头像时，按群名或群 ID 稳定取一枚群印。 */
export function defaultRoomMark(seed: string): string {
  const mark = ROOM_MARKS[hashString(seed || "room") % ROOM_MARKS.length];
  return `${MARK_PREFIX}${mark.id}`;
}

function resolveSeal(roomId: string, avatar?: string | null): { palette: number; motif: number; turn: number; bg: string } {
  const raw = avatar?.trim() ?? "";
  if (!raw) {
    const mark = ROOM_MARKS.find((item) => `${MARK_PREFIX}${item.id}` === defaultRoomMark(roomId));
    const picked = mark ?? ROOM_MARKS[0];
    return { palette: picked.palette, motif: picked.motif, turn: 0, bg: PALETTES[picked.palette].bg };
  }
  const marked = raw.startsWith(MARK_PREFIX)
    ? ROOM_MARKS.find((m) => m.id === raw.slice(MARK_PREFIX.length))
    : undefined;
  if (marked) {
    const palette = PALETTES[marked.palette];
    return { palette: marked.palette, motif: marked.motif, turn: 0, bg: palette.bg };
  }
  const seed = parseSeal(avatar);
  const n = seed ?? hashString(roomId || "room");
  const paletteIndex = (n & 0xff) % PALETTES.length;
  const motif = ((n >>> 8) & 0xff) % 8;
  return { palette: paletteIndex, motif, turn: 0, bg: PALETTES[paletteIndex].bg };
}

interface AvatarProps {
  roomId: string;
  avatar?: string | null;
  size?: number;
  title?: string;
}

/** 圆形群像。自定义图片也会裁成正圆，和助手的圆角方脸区分开。 */
export function RoomAvatar({ roomId, avatar, size = 32, title }: AvatarProps) {
  const [imgFailed, setImgFailed] = useState(false);
  const showImage = isImageAvatar(avatar) && !imgFailed;
  const seal = resolveSeal(roomId, avatar);
  const boxStyle: CSSProperties = {
    width: size,
    height: size,
    borderRadius: 999,
    background: showImage ? "var(--zf-bg-elevated)" : seal.bg,
    overflow: "hidden",
    flexShrink: 0,
  };
  return (
    <div className="zf-bot-avatar" style={boxStyle} title={title}>
      <div className="zf-bot-avatar-inner">
        {showImage ? (
          <img
            src={avatar!.trim()}
            alt={title || roomId}
            className="zf-bot-avatar-img"
            onError={() => setImgFailed(true)}
          />
        ) : (
          <SealGlyph paletteIndex={seal.palette} motif={seal.motif} turn={seal.turn} />
        )}
      </div>
    </div>
  );
}

function sameRoomAvatar(a: string | null | undefined, b: string): boolean {
  return (a ?? "") === b;
}

export function RoomAvatarPicker({
  roomId,
  value,
  disabled = false,
  onChange,
}: {
  roomId: string;
  value?: string | null;
  disabled?: boolean;
  onChange: (avatar: string) => void;
}) {
  const currentSeal = parseSeal(value);
  const shuffle = () => {
    onChange(formatRoomSeal(randomSeal(currentSeal ?? undefined)));
  };
  return (
    <div className="zf-bot-avatar-picker">
      <div className="zf-bot-avatar-block">
        <div className="zf-bot-avatar-block-head">
          <span className="zf-bot-avatar-block-title">群像</span>
        </div>
        <div className="zf-bot-avatar-grid" role="group" aria-label="群像">
          {ROOM_MARKS.map((mark) => {
            const avatar = `${MARK_PREFIX}${mark.id}`;
            const selected = sameRoomAvatar(value, avatar);
            return (
              <button
                key={mark.id}
                type="button"
                className={`zf-bot-avatar-option ${selected ? "is-selected" : ""}`.trim()}
                title={mark.label}
                aria-label={mark.label}
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => onChange(avatar)}
              >
                <RoomAvatar roomId={roomId} avatar={avatar} size={36} />
                <span className="zf-bot-avatar-option-label">{mark.label}</span>
              </button>
            );
          })}
        </div>
      </div>
      <div className="zf-bot-avatar-block-head">
        <span className="zf-bot-avatar-block-title">随机群像</span>
        <Button variant="ghost" size="sm" disabled={disabled} title="同一串种子始终是同一组人" onClick={shuffle}>
          <Shuffle size={13} strokeWidth={1.5} />
          换一个
        </Button>
      </div>
    </div>
  );
}
