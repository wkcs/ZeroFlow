import type { ReactNode } from "react";

/**
 * 代码生成的扁平温暖角色头像。
 *
 * 画法与手绘预设相同：柔和实色底、微倾、圆耳、豆豆眼、粉腮红。
 * 种子按位拆成调色板、造型和细微变化，因此同一串种子永远画出同一张脸。
 *
 * 调色板与造型数组只能往末尾追加。改顺序或改含义会让已经保存的 `gen:` 头像变脸。
 * 存储格式：`gen:` + 8 位十六进制种子。
 */

const GEN_PREFIX = "gen:";
const EYE = "#2d1f18";
const GLASS = "#3c424d";
const STUD = "#ffffff";

interface Palette {
  hairName: string;
  bg: string;
  skin: string;
  skinEar: string;
  skinShade: string;
  hair: string;
  hairHi: string;
  outfit: string;
  pop: string;
  popDeep: string;
  trim: string;
  blush: string;
}

type HairKind =
  | "short"
  | "bob"
  | "soft"
  | "curly"
  | "bangs"
  | "slick"
  | "bun"
  | "long"
  | "pixie"
  | "puff"
  | "sideburn";

type AccKind = "none" | "glasses" | "round" | "cap" | "beanie" | "headset" | "bow" | "beret";

type NeckKind = "inner" | "collar" | "stripe" | "tie" | "line" | "plain";

interface Recipe {
  label: string;
  hair: HairKind;
  acc: AccKind;
  neck: NeckKind;
  beard: boolean;
  tilt: number;
  hideEars: boolean;
  shade: boolean;
  studs: boolean;
}

const PALETTES: readonly Palette[] = [
  {
    hairName: "暖棕",
    bg: "#f5eadc",
    skin: "#f7d2b4",
    skinEar: "#f2c9a9",
    skinShade: "#e7b997",
    hair: "#5e3a28",
    hairHi: "#764b36",
    outfit: "#e5633f",
    pop: "#d4532f",
    popDeep: "#b84322",
    trim: "#f7f1e8",
    blush: "#f29b92",
  },
  {
    hairName: "栗棕",
    bg: "#f7e6df",
    skin: "#fde0ca",
    skinEar: "#f8d8c1",
    skinShade: "#efcab1",
    hair: "#5b3d31",
    hairHi: "#6b493b",
    outfit: "#415278",
    pop: "#415278",
    popDeep: "#2e3b58",
    trim: "#ffffff",
    blush: "#f29b9c",
  },
  {
    hairName: "银灰",
    bg: "#e6ecf3",
    skin: "#f6d5be",
    skinEar: "#f2cfb6",
    skinShade: "#e6bfa5",
    hair: "#c5ccd6",
    hairHi: "#e4e8ee",
    outfit: "#3a4556",
    pop: "#5c6b82",
    popDeep: "#3c424d",
    trim: "#f3f5f8",
    blush: "#efa09a",
  },
  {
    hairName: "墨黑",
    bg: "#e3eef8",
    skin: "#f9d8be",
    skinEar: "#f4cfb2",
    skinShade: "#e7bea0",
    hair: "#2c2d35",
    hairHi: "#3d3e48",
    outfit: "#f6f8fc",
    pop: "#2c58a8",
    popDeep: "#21468c",
    trim: "#e8eefb",
    blush: "#f39d96",
  },
  {
    hairName: "焦糖",
    bg: "#f2ece1",
    skin: "#f7cea9",
    skinEar: "#f3c5a2",
    skinShade: "#e5b38f",
    hair: "#8b5535",
    hairHi: "#9c613d",
    outfit: "#28313e",
    pop: "#e4b777",
    popDeep: "#c49655",
    trim: "#f6efe4",
    blush: "#f0998f",
  },
  {
    hairName: "暖棕",
    bg: "#eaf0e6",
    skin: "#f2cba9",
    skinEar: "#ebc09e",
    skinShade: "#e0b28e",
    hair: "#7c5439",
    hairHi: "#8e6344",
    outfit: "#324764",
    pop: "#4f6d94",
    popDeep: "#2a3b54",
    trim: "#e7eef6",
    blush: "#eb9b90",
  },
  {
    hairName: "墨黑",
    bg: "#eeeaf6",
    skin: "#f9d8c1",
    skinEar: "#f3c9b0",
    skinShade: "#e6b89a",
    hair: "#2d2c36",
    hairHi: "#45424e",
    outfit: "#464354",
    pop: "#e86f6a",
    popDeep: "#d95f5b",
    trim: "#f7f1f4",
    blush: "#f29b9c",
  },
  {
    hairName: "浅金",
    bg: "#eceef2",
    skin: "#faddc5",
    skinEar: "#f6d2b6",
    skinShade: "#ebc3a4",
    hair: "#e9c888",
    hairHi: "#f5dfa9",
    outfit: "#2c4e8a",
    pop: "#d94e4a",
    popDeep: "#b83d3a",
    trim: "#ffffff",
    blush: "#f29b92",
  },
  {
    hairName: "亚麻",
    bg: "#e7f0ea",
    skin: "#f6d3b8",
    skinEar: "#efc4a6",
    skinShade: "#e2b292",
    hair: "#a68448",
    hairHi: "#d4b56e",
    outfit: "#3e5c4a",
    pop: "#6e8f72",
    popDeep: "#2f4a3c",
    trim: "#f4f7f2",
    blush: "#f0a296",
  },
  {
    hairName: "墨棕",
    bg: "#f6ecee",
    skin: "#f8d4be",
    skinEar: "#f0c4aa",
    skinShade: "#e4b396",
    hair: "#3a2a2c",
    hairHi: "#5a4044",
    outfit: "#7a3e45",
    pop: "#9a4e58",
    popDeep: "#5e2e36",
    trim: "#f8f1f2",
    blush: "#f09aa0",
  },
  {
    hairName: "蜜棕",
    bg: "#f6f1e6",
    skin: "#f3c7a4",
    skinEar: "#e8b48e",
    skinShade: "#d9a47c",
    hair: "#6b3e28",
    hairHi: "#8a5538",
    outfit: "#6b5344",
    pop: "#c47a3a",
    popDeep: "#a3622c",
    trim: "#fffaf3",
    blush: "#e99288",
  },
  {
    hairName: "灰棕",
    bg: "#e8eef3",
    skin: "#f5d0b6",
    skinEar: "#eec2a4",
    skinShade: "#e0b08e",
    hair: "#6d5c52",
    hairHi: "#8a7568",
    outfit: "#3d5a80",
    pop: "#7f96b3",
    popDeep: "#2c4566",
    trim: "#f4f7fb",
    blush: "#ef9d98",
  },
  {
    hairName: "赤棕",
    bg: "#f8eee8",
    skin: "#f8d2b6",
    skinEar: "#f0c2a4",
    skinShade: "#e4b090",
    hair: "#8a3d32",
    hairHi: "#a35242",
    outfit: "#2f3d4a",
    pop: "#d27a4a",
    popDeep: "#a85a32",
    trim: "#f7f3ef",
    blush: "#f09a90",
  },
  {
    hairName: "乌黑",
    bg: "#eef1f4",
    skin: "#e7b898",
    skinEar: "#d9a684",
    skinShade: "#c89270",
    hair: "#1c1e24",
    hairHi: "#3a3d48",
    outfit: "#1f2a36",
    pop: "#e7b15a",
    popDeep: "#c4923e",
    trim: "#f3f4f6",
    blush: "#e89088",
  },
];

const RECIPES: readonly Recipe[] = [
  { label: "短发", hair: "short", acc: "none", neck: "inner", beard: false, tilt: -6, hideEars: false, shade: true, studs: false },
  { label: "齐肩", hair: "bob", acc: "none", neck: "collar", beard: false, tilt: 6, hideEars: false, shade: false, studs: true },
  { label: "眼镜", hair: "soft", acc: "glasses", neck: "collar", beard: false, tilt: -5, hideEars: false, shade: false, studs: false },
  { label: "球帽", hair: "sideburn", acc: "cap", neck: "stripe", beard: false, tilt: 6, hideEars: false, shade: false, studs: false },
  { label: "卷发", hair: "curly", acc: "none", neck: "line", beard: false, tilt: -6, hideEars: false, shade: false, studs: false },
  { label: "络腮", hair: "short", acc: "none", neck: "inner", beard: true, tilt: 5, hideEars: false, shade: false, studs: false },
  { label: "耳机", hair: "bangs", acc: "headset", neck: "stripe", beard: false, tilt: -5, hideEars: true, shade: false, studs: false },
  { label: "背头", hair: "slick", acc: "none", neck: "tie", beard: false, tilt: 6, hideEars: false, shade: false, studs: false },
  { label: "丸子", hair: "bun", acc: "bow", neck: "collar", beard: false, tilt: -4, hideEars: false, shade: true, studs: false },
  { label: "长发", hair: "long", acc: "none", neck: "inner", beard: false, tilt: 4, hideEars: true, shade: true, studs: false },
  { label: "绒帽", hair: "sideburn", acc: "beanie", neck: "plain", beard: false, tilt: -6, hideEars: false, shade: false, studs: false },
  { label: "贝雷", hair: "bob", acc: "beret", neck: "collar", beard: false, tilt: 5, hideEars: false, shade: false, studs: true },
  { label: "圆框", hair: "soft", acc: "round", neck: "collar", beard: false, tilt: -3, hideEars: false, shade: true, studs: false },
  { label: "碎发", hair: "pixie", acc: "none", neck: "stripe", beard: false, tilt: 6, hideEars: false, shade: false, studs: false },
  { label: "蓬发", hair: "puff", acc: "none", neck: "collar", beard: false, tilt: -4, hideEars: true, shade: false, studs: false },
  { label: "刘海", hair: "bangs", acc: "glasses", neck: "tie", beard: false, tilt: 4, hideEars: false, shade: false, studs: false },
];

export interface GeneratedAvatarSpec {
  seed: number;
  bg: string;
  label: string;
}

interface DrawSpec {
  seed: number;
  bg: string;
  label: string;
  tilt: number;
  shade: boolean;
  palette: Palette;
  recipe: Recipe;
}

function decodeAvatarSeed(seed: number): DrawSpec {
  const n = seed >>> 0;
  const palette = PALETTES[(n & 0xff) % PALETTES.length];
  const recipe = RECIPES[((n >>> 8) & 0xff) % RECIPES.length];
  const jitter = [0, -2, 2, 3][(n >>> 16) & 3];
  const tilt = Math.max(-7, Math.min(7, recipe.tilt + jitter));
  const shade = recipe.shade || ((n >>> 18) & 1) === 1;
  return {
    seed: n,
    bg: palette.bg,
    label: `${palette.hairName}${recipe.label}`,
    tilt,
    shade,
    palette,
    recipe,
  };
}

export function parseGeneratedAvatarSeed(avatar?: string | null): number | null {
  const raw = avatar?.trim() ?? "";
  if (!raw.startsWith(GEN_PREFIX)) return null;
  const body = raw.slice(GEN_PREFIX.length);
  if (!/^[0-9a-f]{1,8}$/i.test(body)) return null;
  const n = Number.parseInt(body, 16);
  if (!Number.isFinite(n)) return null;
  return n >>> 0;
}

export function formatGeneratedAvatar(seed: number): string {
  return `${GEN_PREFIX}${(seed >>> 0).toString(16).padStart(8, "0")}`;
}

export function describeGeneratedAvatar(seed: number): GeneratedAvatarSpec {
  const spec = decodeAvatarSeed(seed);
  return { seed: spec.seed, bg: spec.bg, label: spec.label };
}

export function randomAvatarSeed(avoid?: number): number {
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

function Outfit({ palette, neck }: { palette: Palette; neck: NeckKind }) {
  return (
    <>
      <path d="M12 66c2-13 10-18 20-18s18 5 20 18z" fill={palette.outfit} />
      {neck === "inner" && (
        <>
          <path d="M24 49c3 4 13 4 16 0l-3 17h-10z" fill={palette.trim} />
          <ellipse cx="32" cy="48" rx="7" ry="4" fill={palette.skinEar} />
        </>
      )}
      {neck === "collar" && (
        <>
          <path d="M25 48l7 8 7-8z" fill={palette.trim} />
          <ellipse cx="32" cy="48" rx="6" ry="3.5" fill={palette.skinEar} />
        </>
      )}
      {neck === "stripe" && (
        <path d="M22 49c4 5 16 5 20 0" stroke={palette.pop} strokeWidth="2.8" fill="none" />
      )}
      {neck === "tie" && (
        <>
          <path d="M26 48l6 11 6-11z" fill={palette.trim} />
          <path d="M30.4 49h3.2l1.2 12h-5.6z" fill={palette.pop} />
        </>
      )}
      {neck === "line" && (
        <path d="M25 49c3 6 11 6 14 0" stroke={palette.pop} strokeWidth="1.6" fill="none" />
      )}
      {neck === "plain" && <ellipse cx="32" cy="48.5" rx="6" ry="3.2" fill={palette.skinEar} />}
    </>
  );
}

function BackHair({ palette, hair }: { palette: Palette; hair: HairKind }) {
  if (hair === "bob") {
    return <path d="M11 32c0-14 9.5-23 21-23s21 9 21 23v24c-6 3-36 3-42 0z" fill={palette.hair} />;
  }
  if (hair === "long") {
    return <path d="M13 31c.2-13.2 8.6-22 19-22s18.8 8.8 19 22v22c-5.2 2.6-32.8 2.6-38 0z" fill={palette.hair} />;
  }
  if (hair === "curly") {
    return (
      <>
        <circle cx="20" cy="18" r="7.5" fill={palette.hair} />
        <circle cx="28" cy="13.5" r="7.5" fill={palette.hairHi} />
        <circle cx="37" cy="14" r="7.2" fill={palette.hair} />
        <circle cx="44" cy="19.5" r="7.2" fill={palette.hair} />
        <circle cx="15.5" cy="25.5" r="6.5" fill={palette.hair} />
        <circle cx="48.5" cy="27" r="6.2" fill={palette.hair} />
      </>
    );
  }
  if (hair === "puff") {
    return (
      <>
        <circle cx="32" cy="24" r="17.5" fill={palette.hair} />
        <circle cx="20" cy="18" r="8" fill={palette.hairHi} />
        <circle cx="43" cy="17" r="7.2" fill={palette.hair} />
        <circle cx="32" cy="14" r="6.5" fill={palette.hairHi} />
      </>
    );
  }
  return null;
}

function FrontHair({ palette, hair }: { palette: Palette; hair: HairKind }) {
  if (hair === "short") {
    return (
      <>
        <path d="M14.5 31c-.8-10.5 6.5-20.5 18-20.5 10.2 0 17.5 7 17.2 18.8l-3.2 1.8c-1.8-6.8-5.8-10.2-13.2-10-4.2.1-6.5 1.8-8.2 4.6-2-2.2-3.5-1.5-5.4 1.6-2.2 3.2-3.4 4.2-5.2 3.7z" fill={palette.hair} />
        <path d="M21 12.2c4-3.2 9.5-3.8 14-1.8" stroke={palette.hairHi} strokeWidth="2.8" strokeLinecap="round" fill="none" />
      </>
    );
  }
  if (hair === "bob" || hair === "long") {
    const d = hair === "bob"
      ? "M15 30c.5-11 7.8-18.5 17-18.5s16.5 7.5 17 18.5c-4-5.2-8.2-8.8-11.8-9.5-.8 3.2-2.6 5.2-5 6.4 0-3-1-5.2-2.5-6.6-2 3.2-4.8 5.2-8.2 6.2-1.8-2.2-3.5-1-6.5 3.5z"
      : "M16.5 29.2c1.2-8 7-12.6 15.5-12.6s14.2 4.6 15.5 12.6c-4-4.4-8.6-6.6-15.5-6.6s-11.5 2.2-15.5 6.6z";
    return <path d={d} fill={palette.hairHi} />;
  }
  if (hair === "soft") {
    return (
      <>
        <path d="M15 31c-.6-11.5 6.8-20 17.5-20 9.8 0 17 6.8 16.5 19-2.8-5.2-6.5-8.4-12.8-8.8-5.5-.4-10.2 1.8-13.5 5.4-2.8-1.5-5.2-.2-7.7 4.4z" fill={palette.hair} />
        <path d="M19 15.5c5-4 13-5 19-2" stroke={palette.hairHi} strokeWidth="2.6" strokeLinecap="round" fill="none" />
      </>
    );
  }
  if (hair === "curly") {
    return <path d="M17 24c4-4 10-5 15-4.2 5.5.8 11 3.2 14.5 6.8-3-6.5-8.5-9.8-15.5-9.8-6.8 0-11.8 2.8-14 7.2z" fill={palette.hairHi} />;
  }
  if (hair === "bangs") {
    return <path d="M16 29c.5-9.5 7-15 16-15s15.5 5.5 16 15c-4-4.5-9-6.5-16-6.5s-12 2-16 6.5z" fill={palette.hair} />;
  }
  if (hair === "slick") {
    return (
      <>
        <path d="M14.5 28c0-10.5 6.8-18.5 18-18.5 9.2 0 16.5 5.2 17 15.5-2.8-2.5-6.5-4.2-11.5-4.5-6.5-.3-12 1.2-17.2 4.5-2.4 1.5-4.5 2.5-6.3 3z" fill={palette.hair} />
        <path d="M20 13.5c6-3.2 14-3 20 0" stroke={palette.hairHi} strokeWidth="3" strokeLinecap="round" fill="none" />
      </>
    );
  }
  if (hair === "bun") {
    return (
      <>
        <circle cx="32" cy="11.2" r="7.4" fill={palette.hair} />
        <circle cx="29.6" cy="9.8" r="2.3" fill={palette.hairHi} />
        <path d="M15 30c-.4-9.5 6.2-17.5 17-17.5 7.4 0 13.2 3.6 16 9.2-3.4-4.6-8.2-7.2-14.6-7.2-8.2 0-14.2 4.2-16.6 10.2-1.2 2.4-1.6 4-1.8 5.3z" fill={palette.hair} />
        <path d="M20 15c4.5-2.8 10-3.4 15-1.4" stroke={palette.hairHi} strokeWidth="2.2" strokeLinecap="round" fill="none" />
      </>
    );
  }
  if (hair === "pixie") {
    return (
      <>
        <path d="M14.8 30.5c-.2-11 6.4-18.8 17.2-18.8 9.4 0 16.4 6.2 16.8 16.6-3-5.4-7.6-8.4-13.8-8.6-6.4-.2-11.6 2.2-15.6 6.6-1.6 1.6-3 3-4.6 4.2z" fill={palette.hair} />
        <path d="M20 14.2c4.6-2.8 10.4-3.4 15.2-1.2" stroke={palette.hairHi} strokeWidth="2.4" strokeLinecap="round" fill="none" />
        <path d="M15 29.5c1.2 4 2.4 6 3.2 5.6-1.4.4-2.8 0-3.6-1.2-.8-1.4-1-3-.6-4.4z" fill={palette.hair} />
        <path d="M49 29.5c-1.2 4-2.4 6-3.2 5.6 1.4.4 2.8 0 3.6-1.2.8-1.4 1-3 .6-4.4z" fill={palette.hair} />
      </>
    );
  }
  if (hair === "sideburn") {
    return <path d="M15 28h5v8l-5-2zM44 28h5l-1 8-4-2z" fill={palette.hair} />;
  }
  return null;
}

function Accessory({ palette, acc, where }: { palette: Palette; acc: AccKind; where: "back" | "front" | "over" }) {
  if (acc === "headset" && where === "back") {
    return (
      <path
        d="M13 31c0-11.5 8.5-19 19-19s19 7.5 19 19"
        fill="none"
        stroke={palette.pop}
        strokeWidth="4.2"
        strokeLinecap="round"
      />
    );
  }
  if (acc === "headset" && where === "over") {
    return (
      <>
        <rect x="10.2" y="27" width="6.8" height="12.5" rx="3.4" fill={palette.pop} />
        <rect x="47" y="27" width="6.8" height="12.5" rx="3.4" fill={palette.popDeep} />
      </>
    );
  }
  if (where !== "front") return null;
  if (acc === "cap") {
    return (
      <>
        <path d="M14 25c0-10.2 8-16.5 18-16.5s18 6.3 18 16.5z" fill={palette.pop} />
        <path d="M12 24.5c8-2.4 26-2.4 38 .5-2.5 3.6-10 4.6-20 4.2-8.5-.3-14.5-1.5-18-4.7z" fill={palette.popDeep} />
        <circle cx="32" cy="17.2" r="2.2" fill={palette.trim} />
      </>
    );
  }
  if (acc === "beanie") {
    return (
      <>
        <path d="M16 24c0-9.5 7.2-15.2 16-15.2S48 14.5 48 24z" fill={palette.pop} />
        <circle cx="32" cy="10.2" r="3.1" fill={palette.trim} />
        <path d="M14 22.8c2.2 3.6 8.4 5.4 18 5.4s15.8-1.8 18-5.4c-.4 1.2-2 2.2-18 2.2s-17.6-1-18-2.2z" fill={palette.popDeep} />
      </>
    );
  }
  if (acc === "beret") {
    return (
      <>
        <ellipse cx="32" cy="15" rx="15" ry="6.6" fill={palette.pop} />
        <ellipse cx="27.5" cy="15.6" rx="6.4" ry="2.6" fill={palette.popDeep} />
        <circle cx="43" cy="13" r="1.6" fill={palette.trim} />
      </>
    );
  }
  if (acc === "bow") {
    return (
      <g transform="translate(40 12)">
        <ellipse cx="-3.6" cy="0" rx="3.8" ry="2.6" fill={palette.pop} />
        <ellipse cx="3.6" cy="0" rx="3.8" ry="2.6" fill={palette.popDeep} />
        <circle r="1.8" fill={palette.trim} />
      </g>
    );
  }
  return null;
}

function Glasses({ acc }: { acc: AccKind }) {
  if (acc === "glasses") {
    return (
      <>
        <rect x="19.5" y="28.2" width="11.2" height="10.2" rx="3.2" fill="none" stroke={GLASS} strokeWidth="1.9" />
        <rect x="33.3" y="28.2" width="11.2" height="10.2" rx="3.2" fill="none" stroke={GLASS} strokeWidth="1.9" />
        <line x1="30.7" y1="32.8" x2="33.3" y2="32.8" stroke={GLASS} strokeWidth="1.8" />
      </>
    );
  }
  if (acc === "round") {
    return (
      <>
        <circle cx="25.8" cy="33.4" r="5.5" fill="none" stroke={GLASS} strokeWidth="1.7" />
        <circle cx="38.2" cy="33.4" r="5.5" fill="none" stroke={GLASS} strokeWidth="1.7" />
        <line x1="31.3" y1="33.4" x2="32.7" y2="33.4" stroke={GLASS} strokeWidth="1.6" />
      </>
    );
  }
  return null;
}

function FaceMarks({ spec }: { spec: DrawSpec }) {
  const blushY = spec.recipe.beard ? 37.2 : 39.2;
  const blushOpacity = spec.recipe.beard ? 0.42 : 0.58;
  return (
    <>
      {spec.recipe.beard && (
        <path d="M16.2 35.5c.8 7.5 6.8 12.8 15.8 12.8s15-5.3 15.8-12.8l-3.4-.2c-.8 5.2-5 8.2-12.4 8.2s-11.6-3-12.4-8.2z" fill={spec.palette.hair} />
      )}
      <rect x="24.2" y="29.5" width="3.3" height="8" rx="1.65" fill={EYE} />
      <rect x="36.2" y="29.5" width="3.3" height="8" rx="1.65" fill={EYE} />
      <ellipse cx="21.5" cy={blushY} rx="3.4" ry="2" fill={spec.palette.blush} opacity={blushOpacity} />
      <ellipse cx="42.5" cy={blushY} rx="3.4" ry="2" fill={spec.palette.blush} opacity={blushOpacity} />
    </>
  );
}

export function GeneratedBotGlyph({ seed }: { seed: number }): ReactNode {
  const spec = decodeAvatarSeed(seed);
  const { palette, recipe } = spec;
  return (
    <svg viewBox="0 0 64 64" width="100%" height="100%" aria-hidden="true">
      <rect width="64" height="64" fill={palette.bg} />
      <g transform={`rotate(${spec.tilt} 32 36)`}>
        <BackHair palette={palette} hair={recipe.hair} />
        <Outfit palette={palette} neck={recipe.neck} />
        <Accessory palette={palette} acc={recipe.acc} where="back" />
        {!recipe.hideEars && (
          <>
            <circle cx="15.5" cy="33" r="4" fill={palette.skinEar} />
            <circle cx="48.5" cy="33" r="4" fill={palette.skinShade} />
          </>
        )}
        <rect x="16" y="16" width="32" height="32" rx="14.5" fill={palette.skin} />
        {spec.shade && (
          <path
            d="M36 16c7.5 1.5 12 7.2 12 16s-4.5 14.5-12 16c3.5-4 5.2-9.5 5.2-16S39.5 20 36 16z"
            fill={palette.skinShade}
            opacity="0.45"
          />
        )}
        {recipe.studs && (
          <>
            <circle cx="15.2" cy="38.6" r="1.7" fill={STUD} />
            <circle cx="48.8" cy="38.6" r="1.7" fill={STUD} />
          </>
        )}
        <FrontHair palette={palette} hair={recipe.hair} />
        <Accessory palette={palette} acc={recipe.acc} where="front" />
        <FaceMarks spec={spec} />
        <Glasses acc={recipe.acc} />
        <Accessory palette={palette} acc={recipe.acc} where="over" />
      </g>
    </svg>
  );
}
