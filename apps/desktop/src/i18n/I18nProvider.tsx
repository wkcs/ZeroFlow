import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { api } from "../api";
import { en } from "./messages/en";
import { zhHans, type MessageKey } from "./messages/zh-Hans";
import {
  DEFAULT_LOCALE_PREFERENCE,
  isValidLocalePreference,
  LOCALE_STORAGE_KEY,
  resolveLocaleFromNavigator,
  type LocalePreference,
  type ResolvedLocale,
} from "./types";

const DICTS: Record<ResolvedLocale, Record<MessageKey, string>> = {
  "zh-Hans": zhHans,
  en,
};

export interface I18nContextValue {
  locale: LocalePreference;
  resolvedLocale: ResolvedLocale;
  setLocale: (next: LocalePreference) => void;
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
  formatRelativeTime: (iso: string) => string;
}

const I18nContext = createContext<I18nContextValue | null>(null);

function readStoredLocale(): LocalePreference {
  try {
    const raw = localStorage.getItem(LOCALE_STORAGE_KEY);
    return isValidLocalePreference(raw) ? raw : DEFAULT_LOCALE_PREFERENCE;
  } catch {
    return DEFAULT_LOCALE_PREFERENCE;
  }
}

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocaleState] = useState<LocalePreference>(readStoredLocale);
  const resolvedLocale = useMemo<ResolvedLocale>(
    () => resolveLocaleFromNavigator(locale),
    [locale]
  );

  // 同步文档 lang 属性与 macOS 原生菜单栏文案
  useEffect(() => {
    document.documentElement.lang = resolvedLocale;
    void api.setAppLocale(resolvedLocale);
  }, [resolvedLocale]);

  const setLocale = useCallback((next: LocalePreference) => {
    setLocaleState(next);
    try {
      localStorage.setItem(LOCALE_STORAGE_KEY, next);
    } catch {
      // ignore storage errors
    }
  }, []);

  const t = useCallback(
    (key: MessageKey, params?: Record<string, string | number>): string => {
      const template = DICTS[resolvedLocale][key] ?? DICTS["zh-Hans"][key] ?? key;
      if (!params) return template;
      return template.replace(/\{(\w+)\}/g, (_, k: string) =>
        params[k] !== undefined ? String(params[k]) : `{${k}}`
      );
    },
    [resolvedLocale]
  );

  const formatRelativeTime = useCallback(
    (iso: string): string => {
      const ts = Date.parse(iso);
      if (Number.isNaN(ts)) return "";
      const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
      if (diffSec < 60) return resolvedLocale === "en" ? "now" : "刚刚";
      const mins = Math.floor(diffSec / 60);
      if (mins < 60) return `${mins}m`;
      const hours = Math.floor(mins / 60);
      if (hours < 24) return `${hours}h`;
      const days = Math.floor(hours / 24);
      if (days < 30) return `${days}d`;
      const months = Math.floor(days / 30);
      if (months < 12) return `${months}mo`;
      return `${Math.floor(days / 365)}y`;
    },
    [resolvedLocale]
  );

  const value = useMemo<I18nContextValue>(
    () => ({
      locale,
      resolvedLocale,
      setLocale,
      t,
      formatRelativeTime,
    }),
    [locale, resolvedLocale, setLocale, t, formatRelativeTime]
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  const ctx = useContext(I18nContext);
  if (!ctx) {
    throw new Error("useI18n must be used inside I18nProvider");
  }
  return ctx;
}
