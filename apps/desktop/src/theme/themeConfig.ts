export type AppearanceMode = "dark" | "light" | "system";
export type ResolvedMode = "dark" | "light";
export type ThemeId = "codex" | "t3-violet" | "zero-emerald" | "amber-studio" | "ocean-nord";
export type DensityMode = "comfortable" | "compact";

export interface ThemePresetMeta {
  id: ThemeId;
  name: string;
  subtitle: string;
  description: string;
  preview: {
    dark: {
      app: string;
      canvas: string;
      surface: string;
      border: string;
      accent: string;
      accentFg: string;
    };
    light: {
      app: string;
      canvas: string;
      surface: string;
      border: string;
      accent: string;
      accentFg: string;
    };
  };
}

export const STORAGE_KEYS = {
  appearance: "zeroflow.appearance",
  theme: "zeroflow.theme",
  density: "zeroflow.density",
} as const;

export const DEFAULT_APPEARANCE: AppearanceMode = "dark";
export const DEFAULT_THEME: ThemeId = "codex";
export const DEFAULT_DENSITY: DensityMode = "comfortable";

export const THEME_PRESETS: ThemePresetMeta[] = [
  {
    id: "codex",
    name: "Codex 石墨",
    subtitle: "Codex Graphite",
    description: "冷峻极简石墨灰阶与高对比单色主行动键",
    preview: {
      dark: {
        app: "#0d0e11",
        canvas: "#121419",
        surface: "#181a20",
        border: "#272a33",
        accent: "#f4f4f6",
        accentFg: "#0d0e11",
      },
      light: {
        app: "#f3f4f6",
        canvas: "#fafafa",
        surface: "#ffffff",
        border: "#e4e6eb",
        accent: "#111318",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "t3-violet",
    name: "T3 幻紫",
    subtitle: "T3 Pulse",
    description: "冷调 Zinc 控制台搭配克制的霓虹紫强调色",
    preview: {
      dark: {
        app: "#0b0b10",
        canvas: "#101118",
        surface: "#171823",
        border: "#282a3a",
        accent: "#8b5cf6",
        accentFg: "#ffffff",
      },
      light: {
        app: "#f4f3f8",
        canvas: "#fbfbfe",
        surface: "#ffffff",
        border: "#e4e2ee",
        accent: "#6d28d9",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "zero-emerald",
    name: "Zero 信号绿",
    subtitle: "Zero Signal",
    description: "碳素深灰搭配高精度工程遥测翡翠绿",
    preview: {
      dark: {
        app: "#0a0e0d",
        canvas: "#0f1413",
        surface: "#151c1a",
        border: "#23302c",
        accent: "#10b981",
        accentFg: "#042218",
      },
      light: {
        app: "#f1f5f3",
        canvas: "#f9fbfa",
        surface: "#ffffff",
        border: "#dce5e1",
        accent: "#059669",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "amber-studio",
    name: "暖砂工坊",
    subtitle: "Warm Atelier",
    description: "温润石板灰与琥珀金点缀的长时间编码视感",
    preview: {
      dark: {
        app: "#110f0d",
        canvas: "#171411",
        surface: "#201c17",
        border: "#322b23",
        accent: "#f59e0b",
        accentFg: "#1a1103",
      },
      light: {
        app: "#f6f3ed",
        canvas: "#fcfaf6",
        surface: "#ffffff",
        border: "#e8e1d5",
        accent: "#b45309",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "ocean-nord",
    name: "北欧深海",
    subtitle: "Nordic Slate",
    description: "清冽石板蓝调与晴空青高亮的工程布局",
    preview: {
      dark: {
        app: "#0c1118",
        canvas: "#101722",
        surface: "#16202e",
        border: "#243247",
        accent: "#38bdf8",
        accentFg: "#051926",
      },
      light: {
        app: "#eff4f8",
        canvas: "#f8fbfd",
        surface: "#ffffff",
        border: "#d9e4ee",
        accent: "#0284c7",
        accentFg: "#ffffff",
      },
    },
  },
];

export function isValidAppearanceMode(v: string | null): v is AppearanceMode {
  return v === "dark" || v === "light" || v === "system";
}

export function isValidThemeId(v: string | null): v is ThemeId {
  return THEME_PRESETS.some((p) => p.id === v);
}

export function isValidDensityMode(v: string | null): v is DensityMode {
  return v === "comfortable" || v === "compact";
}
