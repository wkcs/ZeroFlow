import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import {
  DEFAULT_APPEARANCE,
  DEFAULT_DENSITY,
  DEFAULT_THEME,
  isValidAppearanceMode,
  isValidDensityMode,
  isValidThemeId,
  STORAGE_KEYS,
  type AppearanceMode,
  type DensityMode,
  type ResolvedMode,
  type ThemeId,
} from "./themeConfig";

interface ThemeContextValue {
  mode: AppearanceMode;
  resolvedMode: ResolvedMode;
  theme: ThemeId;
  density: DensityMode;
  setMode: (mode: AppearanceMode) => void;
  toggleMode: () => void;
  setTheme: (theme: ThemeId) => void;
  setDensity: (density: DensityMode) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

function readSystemDark(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return true;
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function readStoredAppearance(): AppearanceMode {
  try {
    const raw = localStorage.getItem(STORAGE_KEYS.appearance);
    return isValidAppearanceMode(raw) ? raw : DEFAULT_APPEARANCE;
  } catch {
    return DEFAULT_APPEARANCE;
  }
}

function readStoredTheme(): ThemeId {
  try {
    const raw = localStorage.getItem(STORAGE_KEYS.theme);
    return isValidThemeId(raw) ? raw : DEFAULT_THEME;
  } catch {
    return DEFAULT_THEME;
  }
}

function readStoredDensity(): DensityMode {
  try {
    const raw = localStorage.getItem(STORAGE_KEYS.density);
    return isValidDensityMode(raw) ? raw : DEFAULT_DENSITY;
  } catch {
    return DEFAULT_DENSITY;
  }
}

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [mode, setModeState] = useState<AppearanceMode>(readStoredAppearance);
  const [theme, setThemeState] = useState<ThemeId>(readStoredTheme);
  const [density, setDensityState] = useState<DensityMode>(readStoredDensity);
  const [systemDark, setSystemDark] = useState<boolean>(readSystemDark);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = (ev: MediaQueryListEvent) => setSystemDark(ev.matches);
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, []);

  const resolvedMode: ResolvedMode =
    mode === "system" ? (systemDark ? "dark" : "light") : mode;

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.mode = resolvedMode;
    root.dataset.theme = theme;
    root.dataset.density = density;
    root.style.colorScheme = resolvedMode;
  }, [resolvedMode, theme, density]);

  const setMode = useCallback((next: AppearanceMode) => {
    setModeState(next);
    try {
      localStorage.setItem(STORAGE_KEYS.appearance, next);
    } catch {
      // ignore storage errors
    }
  }, []);

  const toggleMode = useCallback(() => {
    const next: AppearanceMode = resolvedMode === "dark" ? "light" : "dark";
    setMode(next);
  }, [resolvedMode, setMode]);

  const setTheme = useCallback((next: ThemeId) => {
    setThemeState(next);
    try {
      localStorage.setItem(STORAGE_KEYS.theme, next);
    } catch {
      // ignore storage errors
    }
  }, []);

  const setDensity = useCallback((next: DensityMode) => {
    setDensityState(next);
    try {
      localStorage.setItem(STORAGE_KEYS.density, next);
    } catch {
      // ignore storage errors
    }
  }, []);

  const value = useMemo<ThemeContextValue>(
    () => ({
      mode,
      resolvedMode,
      theme,
      density,
      setMode,
      toggleMode,
      setTheme,
      setDensity,
    }),
    [mode, resolvedMode, theme, density, setMode, toggleMode, setTheme, setDensity]
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  const ctx = useContext(ThemeContext);
  if (!ctx) {
    throw new Error("useTheme must be used inside ThemeProvider");
  }
  return ctx;
}
