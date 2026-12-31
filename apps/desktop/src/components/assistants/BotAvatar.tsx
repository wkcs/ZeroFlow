import { useState, type CSSProperties, type ReactNode } from "react";
import { GeneratedBotGlyph, describeGeneratedAvatar, parseGeneratedAvatarSeed } from "./generatedBotAvatar";

export interface BotAvatarPreset {
  id: string;
  label: string;
  bg: string;
  renderGlyph: () => ReactNode;
}

/**
 * 8 款手绘的扁平温暖迷你角色（纯矢量 SVG）：
 * - 柔和实色圆角方底；
 * - 微倾轮廓、圆润小耳朵、垂直胶囊豆豆眼、柔和粉腮红。
 * 更多造型由 `generatedBotAvatar` 按种子拼出，存储为 `gen:<hex>`。
 */
export const BOT_AVATAR_PRESETS: readonly BotAvatarPreset[] = [
  {
    id: "hoodie",
    label: "暖橘短发",
    bg: "#f5eadc",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#f5eadc" />
        <g transform="rotate(-6 32 36)">
          {/* 暖橘卫衣与白内搭 */}
          <path d="M12 66c2-13 10-18 20-18s18 5 20 18z" fill="#e5633f" />
          <path d="M24 49c3 4 13 4 16 0l-3 17h-10z" fill="#f7f1e8" />
          <ellipse cx="32" cy="48" rx="7" ry="4" fill="#e8b896" />
          {/* 脸部与小耳朵 */}
          <circle cx="15.5" cy="33" r="4.2" fill="#f2c9a9" />
          <circle cx="48.5" cy="33" r="4.2" fill="#e7b997" />
          <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#f7d2b4" />
          <path d="M36 16c7.5 1.5 12 7.2 12 16s-4.5 14.5-12 16c3.5-4 5.2-9.5 5.2-16S39.5 20 36 16z" fill="#edc09e" opacity="0.45" />
          {/* 蓬松棕短发 */}
          <path d="M14.5 31c-.8-10.5 6.5-20.5 18-20.5 10.2 0 17.5 7 17.2 18.8l-3.2 1.8c-1.8-6.8-5.8-10.2-13.2-10-4.2.1-6.5 1.8-8.2 4.6-2-2.2-3.5-1.5-5.4 1.6-2.2 3.2-3.4 4.2-5.2 3.7z" fill="#5e3a28" />
          <path d="M21 12.2c4-3.2 9.5-3.8 14-1.8" stroke="#764b36" strokeWidth="2.8" strokeLinecap="round" fill="none" />
          {/* 豆豆眼与粉腮红 */}
          <rect x="24.2" y="29.5" width="3.3" height="8" rx="1.65" fill="#2d1f18" />
          <rect x="36.2" y="29.5" width="3.3" height="8" rx="1.65" fill="#2d1f18" />
          <ellipse cx="21.5" cy="39.2" rx="3.4" ry="2" fill="#f29b92" opacity="0.6" />
          <ellipse cx="42.5" cy="39.2" rx="3.4" ry="2" fill="#f29b92" opacity="0.6" />
        </g>
      </svg>
    ),
  },
  {
    id: "bob",
    label: "栗棕齐肩",
    bg: "#f7e6df",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#f7e6df" />
        <g transform="rotate(6 32 36)">
          {/* 后层栗棕长发 */}
          <path d="M11 32c0-14 9.5-23 21-23s21 9 21 23v24c-6 3-36 3-42 0z" fill="#5b3d31" />
          {/* 靛蓝针织衫与白领 */}
          <path d="M11 66c3-13 11-18 21-18s18 5 21 18z" fill="#415278" />
          <path d="M25 48l7 8 7-8z" fill="#ffffff" />
          <ellipse cx="32" cy="48" rx="6" ry="3.5" fill="#eac2a8" />
          {/* 圆润小脸 */}
          <circle cx="15.5" cy="34" r="3.8" fill="#f8d8c1" />
          <circle cx="48.5" cy="34" r="3.8" fill="#efcab1" />
          <circle cx="15.2" cy="38.8" r="1.7" fill="#ffffff" />
          <circle cx="48.8" cy="38.8" r="1.7" fill="#ffffff" />
          <rect x="16" y="17" width="32" height="31" rx="15" fill="#fde0ca" />
          {/* 刘海 */}
          <path d="M15 30c.5-11 7.8-18.5 17-18.5s16.5 7.5 17 18.5c-4-5.2-8.2-8.8-11.8-9.5-.8 3.2-2.6 5.2-5 6.4 0-3-1-5.2-2.5-6.6-2 3.2-4.8 5.2-8.2 6.2-1.8-2.2-3.5-1-6.5 3.5z" fill="#6b493b" />
          {/* 豆豆眼与粉腮红 */}
          <rect x="24.2" y="30.5" width="3.3" height="7.8" rx="1.65" fill="#2e211c" />
          <rect x="36.2" y="30.5" width="3.3" height="7.8" rx="1.65" fill="#2e211c" />
          <ellipse cx="21.2" cy="39.5" rx="3.8" ry="2.2" fill="#f29b9c" opacity="0.62" />
          <ellipse cx="42.8" cy="39.5" rx="3.8" ry="2.2" fill="#f29b9c" opacity="0.62" />
        </g>
      </svg>
    ),
  },
  {
    id: "glasses",
    label: "银灰眼镜",
    bg: "#e6ecf3",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#e6ecf3" />
        <g transform="rotate(-5 32 36)">
          {/* 炭灰衬衫 */}
          <path d="M12 66c2-12.5 10-17.5 20-17.5s18 5 20 17.5z" fill="#3a4556" />
          <path d="M27 49l5 6 5-6z" fill="#f3f5f8" />
          <circle cx="15.5" cy="33" r="4" fill="#f2cfb6" />
          <circle cx="48.5" cy="33" r="4" fill="#e6bfa5" />
          <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#f6d5be" />
          {/* 银灰柔发 */}
          <path d="M15 31c-.6-11.5 6.8-20 17.5-20 9.8 0 17 6.8 16.5 19-2.8-5.2-6.5-8.4-12.8-8.8-5.5-.4-10.2 1.8-13.5 5.4-2.8-1.5-5.2-.2-7.7 4.4z" fill="#cfd5de" />
          <path d="M19 15.5c5-4 13-5 19-2" stroke="#e4e8ee" strokeWidth="2.6" strokeLinecap="round" fill="none" />
          {/* 细框眼镜 + 豆豆眼 */}
          <rect x="24.2" y="30" width="3.2" height="7.5" rx="1.6" fill="#292420" />
          <rect x="36.2" y="30" width="3.2" height="7.5" rx="1.6" fill="#292420" />
          <rect x="19.5" y="28.2" width="11.2" height="10.2" rx="3.2" fill="none" stroke="#3c424d" strokeWidth="1.9" />
          <rect x="33.3" y="28.2" width="11.2" height="10.2" rx="3.2" fill="none" stroke="#3c424d" strokeWidth="1.9" />
          <line x1="30.7" y1="32.8" x2="33.3" y2="32.8" stroke="#3c424d" strokeWidth="1.8" />
          <ellipse cx="21" cy="40.2" rx="3.2" ry="1.8" fill="#efa09a" opacity="0.52" />
          <ellipse cx="43" cy="40.2" rx="3.2" ry="1.8" fill="#efa09a" opacity="0.52" />
        </g>
      </svg>
    ),
  },
  {
    id: "cap",
    label: "钴蓝球帽",
    bg: "#e3eef8",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#e3eef8" />
        <g transform="rotate(6 32 36)">
          {/* 运动球衣 */}
          <path d="M12 66c2-13 10-18 20-18s18 5 20 18z" fill="#f6f8fc" />
          <path d="M22 49c4 5 16 5 20 0" stroke="#2c58a8" strokeWidth="2.8" fill="none" />
          <circle cx="15.5" cy="34" r="4" fill="#f4cfb2" />
          <circle cx="48.5" cy="34" r="4" fill="#e7bea0" />
          <rect x="16" y="18" width="32" height="30" rx="14" fill="#f9d8be" />
          {/* 黑色鬓发 */}
          <path d="M15 28h5v8l-5-2zM44 28h5l-1 8-4-2z" fill="#2c2d35" />
          {/* 钴蓝棒球帽 */}
          <path d="M14 25c0-10.2 8-16.5 18-16.5s18 6.3 18 16.5z" fill="#2c58a8" />
          <path d="M12 24.5c8-2.4 26-2.4 38 .5-2.5 3.6-10 4.6-20 4.2-8.5-.3-14.5-1.5-18-4.7z" fill="#21468c" />
          <circle cx="32" cy="17.2" r="2.2" fill="#e8eefb" />
          {/* 豆豆眼与腮红 */}
          <rect x="24.2" y="31.2" width="3.3" height="7.6" rx="1.65" fill="#261f1b" />
          <rect x="36.2" y="31.2" width="3.3" height="7.6" rx="1.65" fill="#261f1b" />
          <ellipse cx="21.5" cy="40" rx="3.4" ry="2" fill="#f39d96" opacity="0.58" />
          <ellipse cx="42.5" cy="40" rx="3.4" ry="2" fill="#f39d96" opacity="0.58" />
        </g>
      </svg>
    ),
  },
  {
    id: "curly",
    label: "焦糖卷发",
    bg: "#f2ece1",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#f2ece1" />
        <g transform="rotate(-6 32 36)">
          {/* 深青毛衣 */}
          <path d="M12 66c2-12.5 10-18 20-18s18 5.5 20 18z" fill="#28313e" />
          <path d="M25 49c3 6 11 6 14 0" stroke="#e4b777" strokeWidth="1.6" fill="none" />
          {/* 蓬松焦糖卷发 */}
          <circle cx="20" cy="18" r="7.5" fill="#8b5535" />
          <circle cx="28" cy="13.5" r="7.5" fill="#9c613d" />
          <circle cx="37" cy="14" r="7.2" fill="#8b5535" />
          <circle cx="44" cy="19.5" r="7.2" fill="#7c4a2e" />
          <circle cx="15.5" cy="25.5" r="6.5" fill="#7c4a2e" />
          <circle cx="48.5" cy="27" r="6.2" fill="#7c4a2e" />
          {/* 脸部 */}
          <circle cx="15.5" cy="34" r="3.9" fill="#f3c5a2" />
          <circle cx="48.5" cy="34" r="3.9" fill="#e5b38f" />
          <rect x="16" y="18" width="32" height="30" rx="14.2" fill="#f7cea9" />
          <path d="M17 24c4-4 10-5 15-4.2 5.5.8 11 3.2 14.5 6.8-3-6.5-8.5-9.8-15.5-9.8-6.8 0-11.8 2.8-14 7.2z" fill="#9c613d" />
          {/* 豆豆眼与腮红 */}
          <rect x="24.2" y="30.5" width="3.3" height="7.8" rx="1.65" fill="#2c1d15" />
          <rect x="36.2" y="30.5" width="3.3" height="7.8" rx="1.65" fill="#2c1d15" />
          <ellipse cx="21.5" cy="39.5" rx="3.4" ry="2" fill="#f0998f" opacity="0.56" />
          <ellipse cx="42.5" cy="39.5" rx="3.4" ry="2" fill="#f0998f" opacity="0.56" />
        </g>
      </svg>
    ),
  },
  {
    id: "knit",
    label: "暖棕络腮",
    bg: "#eaf0e6",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#eaf0e6" />
        <g transform="rotate(5 32 36)">
          {/* 藏蓝卫衣 */}
          <path d="M12 66c2-12.5 10-18 20-18s18 5.5 20 18z" fill="#324764" />
          <path d="M24 50l8 9 8-9z" fill="#4f6d94" />
          <circle cx="15.5" cy="33" r="4" fill="#ebc09e" />
          <circle cx="48.5" cy="33" r="4" fill="#e0b28e" />
          <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#f2cba9" />
          {/* 暖棕短发 */}
          <path d="M15 30c0-11 7-19 17.5-19S49.5 19 49 30c-3.5-5.5-8.2-8-14.5-8.2-7.2-.2-12.5 2.5-16.5 7.5z" fill="#7c5439" />
          {/* 柔和胡须 */}
          <path d="M16.2 35.5c.8 7.5 6.8 12.8 15.8 12.8s15-5.3 15.8-12.8l-3.4-.2c-.8 5.2-5 8.2-12.4 8.2s-11.6-3-12.4-8.2z" fill="#8e6344" />
          {/* 豆豆眼与腮红 */}
          <rect x="24.2" y="29" width="3.3" height="7.5" rx="1.65" fill="#2b1f18" />
          <rect x="36.2" y="29" width="3.3" height="7.5" rx="1.65" fill="#2b1f18" />
          <ellipse cx="21.5" cy="37.2" rx="3" ry="1.6" fill="#eb9b90" opacity="0.46" />
          <ellipse cx="42.5" cy="37.2" rx="3" ry="1.6" fill="#eb9b90" opacity="0.46" />
        </g>
      </svg>
    ),
  },
  {
    id: "headset",
    label: "珊瑚耳机",
    bg: "#eeeaf6",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#eeeaf6" />
        <g transform="rotate(-5 32 36)">
          {/* 暖灰上衣 */}
          <path d="M12 66c2-12.5 10-18 20-18s18 5.5 20 18z" fill="#464354" />
          <path d="M26 49c2 4 10 4 12 0" stroke="#e86f6a" strokeWidth="3" fill="none" />
          {/* 头戴耳机弧 */}
          <path d="M13 31c0-11.5 8.5-19 19-19s19 7.5 19 19" fill="none" stroke="#e86f6a" strokeWidth="4.2" strokeLinecap="round" />
          <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#f9d8c1" />
          {/* 深黑刘海 */}
          <path d="M16 29c.5-9.5 7-15 16-15s15.5 5.5 16 15c-4-4.5-9-6.5-16-6.5s-12 2-16 6.5z" fill="#2d2c36" />
          {/* 耳机耳罩 */}
          <rect x="10.2" y="27" width="6.8" height="12.5" rx="3.4" fill="#e86f6a" />
          <rect x="47" y="27" width="6.8" height="12.5" rx="3.4" fill="#d95f5b" />
          {/* 豆豆眼与腮红 */}
          <rect x="24.2" y="29.8" width="3.3" height="7.8" rx="1.65" fill="#261f22" />
          <rect x="36.2" y="29.8" width="3.3" height="7.8" rx="1.65" fill="#261f22" />
          <ellipse cx="21.5" cy="39" rx="3.4" ry="2" fill="#f29b9c" opacity="0.6" />
          <ellipse cx="42.5" cy="39" rx="3.4" ry="2" fill="#f29b9c" opacity="0.6" />
        </g>
      </svg>
    ),
  },
  {
    id: "blond",
    label: "浅金西装",
    bg: "#eceef2",
    renderGlyph: () => (
      <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
        <rect width="64" height="64" fill="#eceef2" />
        <g transform="rotate(6 32 36)">
          {/* 深蓝西装与领带 */}
          <path d="M12 66c2-12.5 10-18 20-18s18 5.5 20 18z" fill="#2c4e8a" />
          <path d="M26 48l6 11 6-11z" fill="#ffffff" />
          <path d="M30.4 49h3.2l1.2 12h-5.6z" fill="#d94e4a" />
          <circle cx="15.5" cy="33" r="4" fill="#f6d2b6" />
          <circle cx="48.5" cy="33" r="4" fill="#ebc3a4" />
          <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#faddc5" />
          {/* 浅金蓬松背头 */}
          <path d="M14.5 28c0-10.5 6.8-18.5 18-18.5 9.2 0 16.5 5.2 17 15.5-2.8-2.5-6.5-4.2-11.5-4.5-6.5-.3-12 1.2-17.2 4.5-2.4 1.5-4.5 2.5-6.3 3z" fill="#e9c888" />
          <path d="M20 13.5c6-3.2 14-3 20 0" stroke="#f5dfa9" strokeWidth="3" strokeLinecap="round" fill="none" />
          {/* 豆豆眼与腮红 */}
          <rect x="24.2" y="29.5" width="3.3" height="7.8" rx="1.65" fill="#2a221c" />
          <rect x="36.2" y="29.5" width="3.3" height="7.8" rx="1.65" fill="#2a221c" />
          <ellipse cx="21.5" cy="38.8" rx="3.4" ry="2" fill="#f29b92" opacity="0.58" />
          <ellipse cx="42.5" cy="38.8" rx="3.4" ry="2" fill="#f29b92" opacity="0.58" />
        </g>
      </svg>
    ),
  },
];

function hashString(input: string): number {
  let h = 0;
  for (let i = 0; i < input.length; i += 1) {
    h = (h * 31 + input.charCodeAt(i)) >>> 0;
  }
  return h;
}

/** 按 `botId` 或自定义 preset 解析稳定的默认角色头像（向下兼容旧版 preset ID）。 */
export function resolveBotAvatarPreset(botId: string, avatar?: string | null): BotAvatarPreset {
  const raw = avatar?.trim() ?? "";
  if (raw.startsWith("preset:")) {
    const id = raw.slice("preset:".length);
    const matched = BOT_AVATAR_PRESETS.find((p) => p.id === id);
    if (matched) return matched;
  }
  const idx = hashString(botId || "bot") % BOT_AVATAR_PRESETS.length;
  return BOT_AVATAR_PRESETS[idx];
}

/** 判断 avatar 是否为可渲染的图片地址（Data URL 或 HTTP(S) URL）。 */
export function isImageAvatar(avatar?: string | null): boolean {
  const raw = avatar?.trim() ?? "";
  return (
    raw.startsWith("data:image/") ||
    raw.startsWith("https://") ||
    raw.startsWith("http://")
  );
}

/**
 * 将用户上传的本地图片居中裁剪并压缩为 128×128 轻量 Data URL，
 * 避免直接把数 MB 原图写入 bot.toml。
 */
export async function compressImageFileToDataUrl(file: File): Promise<string> {
  if (!file.type.startsWith("image/")) {
    throw new Error("请选择图片文件（PNG / JPEG / WebP / SVG）");
  }
  const objectUrl = URL.createObjectURL(file);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("无法读取该图片"));
      el.src = objectUrl;
    });
    const size = 128;
    const canvas = document.createElement("canvas");
    canvas.width = size;
    canvas.height = size;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("浏览器不支持图片裁剪");
    const minSide = Math.min(img.width, img.height);
    const sx = (img.width - minSide) / 2;
    const sy = (img.height - minSide) / 2;
    ctx.drawImage(img, sx, sy, minSide, minSide, 0, 0, size, size);
    return canvas.toDataURL("image/webp", 0.88);
  } finally {
    URL.revokeObjectURL(objectUrl);
  }
}

interface Props {
  botId: string;
  avatar?: string | null;
  size?: number;
  online?: boolean;
  disabled?: boolean;
  title?: string;
}

/**
 * Grokbot 风格扁平温暖角色头像组件：
 * - 自定义图片（上传 Data URL 或 URL）优先渲染；
 * - 未自定义时按 botId 稳定映射内置迷你角色插画 SVG。
 */
export function BotAvatar({
  botId,
  avatar,
  size = 32,
  online = false,
  disabled = false,
  title,
}: Props) {
  const [imgFailed, setImgFailed] = useState(false);
  const generatedSeed = parseGeneratedAvatarSeed(avatar);
  const generated = generatedSeed == null ? null : describeGeneratedAvatar(generatedSeed);
  const preset = resolveBotAvatarPreset(botId, avatar);
  const showImage = isImageAvatar(avatar) && !imgFailed;

  const boxStyle: CSSProperties = {
    width: size,
    height: size,
    borderRadius: size >= 44 ? 14 : 10,
    background: showImage ? "var(--zf-bg-elevated)" : (generated?.bg ?? preset.bg),
    opacity: disabled ? 0.55 : 1,
    overflow: "visible",
  };

  return (
    <div className="zf-bot-avatar" style={boxStyle} title={title}>
      <div className="zf-bot-avatar-inner">
        {showImage ? (
          <img
            src={avatar!.trim()}
            alt={title || botId}
            className="zf-bot-avatar-img"
            onError={() => setImgFailed(true)}
          />
        ) : generated ? (
          <GeneratedBotGlyph seed={generated.seed} />
        ) : (
          preset.renderGlyph()
        )}
      </div>
      {online && <span className="zf-asst-avatar-dot" title="通道已连接" />}
    </div>
  );
}

/** 群聊中「我」的专属扁平温暖角色头像（与助手头像风格统一）。 */
export function HumanSelfAvatar({ size = 32, title = "我" }: { size?: number; title?: string }) {
  const boxStyle: CSSProperties = {
    width: size,
    height: size,
    borderRadius: size >= 44 ? 14 : 10,
    background: "#efe9e0",
  };
  return (
    <div className="zf-bot-avatar" style={boxStyle} title={title}>
      <div className="zf-bot-avatar-inner">
        <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
          <rect width="64" height="64" fill="#efe9e0" />
          <g transform="rotate(5 32 36)">
            <path d="M12 66c2-12.5 10-18 20-18s18 5.5 20 18z" fill="#4b4642" />
            <path d="M25 49c3 4 11 4 14 0" fill="#f7f4ef" />
            <circle cx="15.5" cy="33" r="4" fill="#f5cfb4" />
            <circle cx="48.5" cy="33" r="4" fill="#e9bfa1" />
            <rect x="16" y="16" width="32" height="32" rx="14.5" fill="#fbd9c1" />
            <path d="M15 29c-.5-10.5 6.8-18.5 17-18.5s17.5 8 17 18.5c-3.5-5-8.5-7.8-15.5-8.2-6.8-.4-12.8 2-18.5 8.2z" fill="#3b3430" />
            <rect x="24.2" y="29.5" width="3.3" height="7.8" rx="1.65" fill="#261f1b" />
            <rect x="36.2" y="29.5" width="3.3" height="7.8" rx="1.65" fill="#261f1b" />
            <ellipse cx="21.5" cy="38.8" rx="3.4" ry="2" fill="#f39d96" opacity="0.58" />
            <ellipse cx="42.5" cy="38.8" rx="3.4" ry="2" fill="#f39d96" opacity="0.58" />
          </g>
        </svg>
      </div>
    </div>
  );
}
