/** 多语言配置与类型定义。 */

export type LocalePreference = "system" | "zh-Hans" | "en";
export type ResolvedLocale = "zh-Hans" | "en";

export const LOCALE_STORAGE_KEY = "zeroflow.locale";
export const DEFAULT_LOCALE_PREFERENCE: LocalePreference = "system";

export function isValidLocalePreference(raw: string | null): raw is LocalePreference {
  return raw === "system" || raw === "zh-Hans" || raw === "en";
}

export function resolveLocaleFromNavigator(pref: LocalePreference): ResolvedLocale {
  if (pref === "zh-Hans" || pref === "en") return pref;
  if (typeof navigator !== "undefined") {
    const lang = (navigator.language || "").toLowerCase();
    if (lang.startsWith("en")) return "en";
  }
  return "zh-Hans";
}
