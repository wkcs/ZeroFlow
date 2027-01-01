import { Check, Monitor, Moon, SlidersHorizontal, Sun } from "lucide-react";
import {
  Badge,
  Button,
  Card,
  Field,
  Kbd,
  SegmentedControl,
} from "../components/ui";
import { useI18n, type LocalePreference } from "../i18n";
import {
  THEME_PRESETS,
  type AppearanceMode,
  type DensityMode,
} from "../theme/themeConfig";
import { useTheme } from "../theme/ThemeProvider";

export type SettingsSection =
  | "appearance"
  | "runtimes"
  | "channels"
  | "prompts"
  | "extensions";

interface AppearanceSettingsPaneProps {
  onOpenOnboarding?: () => void;
}

/**
 * 外观与主题设置内容区（供独立设置弹窗右侧直接嵌入渲染）：
 * - 明暗模式、界面语言与信息密度三联控制
 * - 5 套主题预设自适应网格（彻底消除 4 列单卡孤儿行）
 * - 快捷键速查与初始化向导入口
 */
export function AppearanceSettingsPane({ onOpenOnboarding }: AppearanceSettingsPaneProps) {
  const { mode, resolvedMode, theme, density, setMode, setTheme, setDensity } = useTheme();
  const { locale, resolvedLocale, setLocale, t } = useI18n();

  return (
    <div className="zf-settings-appearance-pane">
      <div className="zf-settings-appearance-controls">
        <Field
          label={t("settings.colorMode")}
          hint={
            mode === "system"
              ? t("settings.modeSystemHint", {
                  mode:
                    resolvedMode === "dark"
                      ? t("settings.modeDark")
                      : t("settings.modeLight"),
                })
              : undefined
          }
        >
          <SegmentedControl<AppearanceMode>
            fullWidth
            value={mode}
            onChange={setMode}
            options={[
              { value: "dark", label: t("settings.modeDark"), icon: <Moon size={13} strokeWidth={1.5} /> },
              { value: "light", label: t("settings.modeLight"), icon: <Sun size={13} strokeWidth={1.5} /> },
              { value: "system", label: t("settings.modeSystem"), icon: <Monitor size={13} strokeWidth={1.5} /> },
            ]}
          />
        </Field>

        <Field label={t("settings.language")}>
          <SegmentedControl<LocalePreference>
            fullWidth
            value={locale}
            onChange={setLocale}
            options={[
              { value: "system", label: t("settings.langSystem") },
              { value: "zh-Hans", label: t("settings.langZh") },
              { value: "en", label: t("settings.langEn") },
            ]}
          />
        </Field>

        <Field label={t("settings.density")}>
          <SegmentedControl<DensityMode>
            fullWidth
            value={density}
            onChange={setDensity}
            options={[
              { value: "comfortable", label: t("settings.densityComfortable") },
              { value: "compact", label: t("settings.densityCompact") },
            ]}
          />
        </Field>
      </div>

      <Field label={t("settings.themePreset")}>
        <div className="zf-theme-grid">
          {THEME_PRESETS.map((preset) => {
            const active = preset.id === theme;
            const sw = preset.preview[resolvedMode];
            return (
              <Card
                key={preset.id}
                as="button"
                variant="subtle"
                padding="sm"
                selected={active}
                interactive
                className="zf-theme-option"
                onClick={() => setTheme(preset.id)}
              >
                <div
                  className="zf-theme-preview"
                  style={{ borderColor: sw.border, background: sw.app }}
                >
                  <div className="zf-theme-preview-side" style={{ background: sw.app }}>
                    <div
                      style={{
                        height: 4,
                        width: "65%",
                        borderRadius: 2,
                        background: sw.accent,
                      }}
                    />
                    <div
                      style={{
                        height: 3,
                        width: "85%",
                        borderRadius: 2,
                        background: sw.border,
                      }}
                    />
                    <div
                      style={{
                        height: 3,
                        width: "70%",
                        borderRadius: 2,
                        background: sw.border,
                      }}
                    />
                  </div>
                  <div
                    className="zf-theme-preview-main"
                    style={{
                      background: sw.surface,
                      border: `1px solid ${sw.border}`,
                      borderRadius: 6,
                    }}
                  >
                    <div
                      style={{
                        height: 10,
                        borderRadius: 4,
                        background: sw.canvas,
                        border: `1px solid ${sw.border}`,
                      }}
                    />
                    <div style={{ display: "flex", justifyContent: "flex-end" }}>
                      <div
                        style={{
                          height: 7,
                          width: 22,
                          borderRadius: 99,
                          background: sw.accent,
                        }}
                      />
                    </div>
                  </div>
                </div>

                <div className="zf-theme-option-meta">
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                      minWidth: 0,
                    }}
                  >
                    <span className="zf-truncate">
                      {resolvedLocale === "en" ? preset.subtitle : preset.name}
                    </span>
                  </div>
                  {active ? (
                    <Badge variant="accent">
                      <Check size={11} strokeWidth={1.8} />
                    </Badge>
                  ) : (
                    <span style={{ width: 20, height: 20, flexShrink: 0 }} aria-hidden="true" />
                  )}
                </div>
              </Card>
            );
          })}
        </div>
      </Field>

      <div className="zf-settings-shortcuts-bar">
        <span className="zf-settings-shortcuts-list">
          <span className="zf-settings-shortcut-item">
            <Kbd shortcut="commandPalette" /> {t("settings.shortcutCmdk")}
          </span>
          <span className="zf-settings-shortcut-item">
            <Kbd shortcut="openSettings" /> {t("settings.shortcutSettings")}
          </span>
          <span className="zf-settings-shortcut-item">
            <Kbd shortcut="toggleSidebar" /> {t("settings.shortcutSidebar")}
          </span>
          <span className="zf-settings-shortcut-item">
            <Kbd shortcut="remoteConnect" /> {t("settings.shortcutRemote")}
          </span>
        </span>
        {onOpenOnboarding && (
          <Button variant="secondary" size="sm" onClick={onOpenOnboarding}>
            <SlidersHorizontal size={13} strokeWidth={1.5} /> {t("settings.onboarding")}
          </Button>
        )}
      </div>
    </div>
  );
}

/** 过渡兼容导出：供外壳切换到独立 SettingsModal 前保持编译通过。 */
export function SettingsView(props: {
  initialSection?: SettingsSection;
  runtimeConfigs: unknown[];
  onRuntimeConfigsUpdated: (next: never[]) => void;
  plugins: unknown[];
  onPluginsUpdated: (next: never[]) => void;
  onOpenAssetPackages?: () => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
  onOpenOnboarding?: () => void;
}) {
  return <AppearanceSettingsPane onOpenOnboarding={props.onOpenOnboarding} />;
}
