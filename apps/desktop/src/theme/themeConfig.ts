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
        app: "#0f0f10",
        canvas: "#141415",
        surface: "#19191b",
        border: "#2e2e32",
        accent: "#ededed",
        accentFg: "#111112",
      },
      light: {
        app: "#f3f3f4",
        canvas: "#fafafa",
        surface: "#ffffff",
        border: "#dcdce0",
        accent: "#171717",
        accentFg: "#fafafa",
      },
    },
  },
  {
    id: "t3-violet",
    name: "T3 靛紫",
    subtitle: "T3 Indigo",
    description: "冷灰控制台搭配克制的靛紫强调色",
    preview: {
      dark: {
        app: "#0f0f11",
        canvas: "#141417",
        surface: "#19191d",
        border: "#2e2e35",
        accent: "#7c67d6",
        accentFg: "#ffffff",
      },
      light: {
        app: "#f3f3f6",
        canvas: "#fafafc",
        surface: "#ffffff",
        border: "#dddce4",
        accent: "#5e44be",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "zero-emerald",
    name: "Zero 信号绿",
    subtitle: "Zero Signal",
    description: "低饱和石墨灰搭配信号绿强调色",
    preview: {
      dark: {
        app: "#0e100f",
        canvas: "#131514",
        surface: "#181b1a",
        border: "#2c312f",
        accent: "#18a576",
        accentFg: "#031d14",
      },
      light: {
        app: "#f1f3f2",
        canvas: "#f9faf9",
        surface: "#ffffff",
        border: "#d7ddda",
        accent: "#0f7f5a",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "amber-studio",
    name: "暖砂工坊",
    subtitle: "Warm Atelier",
    description: "暖调灰阶搭配琥珀色强调，适合长时阅读",
    preview: {
      dark: {
        app: "#12110f",
        canvas: "#161513",
        surface: "#1c1a18",
        border: "#322f2a",
        accent: "#e09a2b",
        accentFg: "#1b1203",
      },
      light: {
        app: "#f3f0ea",
        canvas: "#f8f6f1",
        surface: "#fdfbf7",
        border: "#dfd9ce",
        accent: "#b45309",
        accentFg: "#ffffff",
      },
    },
  },
  {
    id: "ocean-nord",
    name: "北欧石板",
    subtitle: "Nordic Slate",
    description: "冷灰石板表面搭配晴空蓝强调色",
    preview: {
      dark: {
        app: "#0d1014",
        canvas: "#12161b",
        surface: "#171c22",
        border: "#2c333c",
        accent: "#38a3dc",
        accentFg: "#041926",
      },
      light: {
        app: "#eff2f5",
        canvas: "#f7f9fb",
        surface: "#ffffff",
        border: "#d5dce3",
        accent: "#0369a1",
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
