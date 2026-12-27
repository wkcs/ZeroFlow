import { type ReactNode, useState } from "react";
import {
  BookOpen,
  Bot,
  Check,
  Cpu,
  Monitor,
  Moon,
  Palette,
  Plug,
  Puzzle,
  SlidersHorizontal,
  Sun,
} from "lucide-react";
import {
  Badge,
  Button,
  Card,
  Field,
  Kbd,
  Panel,
  PanelBody,
  PanelFooter,
  SegmentedControl,
  Tabs,
  TitlebarPortal,
  HorizontalScrollStrip,
} from "../components/ui";
import { useI18n, type LocalePreference } from "../i18n";
import {
  THEME_PRESETS,
  type AppearanceMode,
  type DensityMode,
} from "../theme/themeConfig";
import { useTheme } from "../theme/ThemeProvider";
import type {
  AgentProfile,
  PluginDescriptor,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../types";
import { AgentsView } from "./AgentsView";
import { McpView } from "./McpView";
import { PluginsView } from "./PluginsView";
import { RuntimesView } from "./RuntimesView";
import { SkillsView } from "./SkillsView";

export type SettingsSection =
  | "appearance"
  | "runtimes"
  | "agents"
  | "skills"
  | "mcps"
  | "plugins";

interface Props {
  initialSection?: SettingsSection;
  runtimeConfigs: RuntimeView[];
  onRuntimeConfigsUpdated: (next: RuntimeView[]) => void;
  agents: AgentProfile[];
  onAgentsUpdated: (next: AgentProfile[]) => void;
  sharedSkills: SharedSkill[];
  onSharedSkillsUpdated: (next: SharedSkill[]) => void;
  sharedMcps: SharedMcpServer[];
  onSharedMcpsUpdated: (next: SharedMcpServer[]) => void;
  plugins: PluginDescriptor[];
  onPluginsUpdated: (next: PluginDescriptor[]) => void;
  onAssetsChanged?: () => Promise<void>;
  isRemote?: boolean;
  remoteLabel?: string | null;
  onOpenOnboarding?: () => void;
}

export function SettingsView({
  initialSection = "appearance",
  runtimeConfigs,
  onRuntimeConfigsUpdated,
  agents,
  onAgentsUpdated,
  sharedSkills,
  onSharedSkillsUpdated,
  sharedMcps,
  onSharedMcpsUpdated,
  plugins,
  onPluginsUpdated,
  onAssetsChanged,
  isRemote = false,
  remoteLabel,
  onOpenOnboarding,
}: Props) {
  const [section, setSection] = useState<SettingsSection>(initialSection);
  const { mode, resolvedMode, theme, density, setMode, setTheme, setDensity } = useTheme();
  const { locale, resolvedLocale, setLocale, t } = useI18n();

  const readyRuntimesCount = runtimeConfigs.filter((r) => r.status === "ready").length;
  const enabledRuntimesCount = runtimeConfigs.filter((r) => r.enabled).length;

  const navItems: Array<{
    id: SettingsSection;
    label: string;
    icon: ReactNode;
    badge?: string;
  }> = [
    {
      id: "appearance",
      label: t("settings.tabAppearance"),
      icon: <Palette size={14} strokeWidth={1.5} />,
    },
    {
      id: "runtimes",
      label: t("settings.tabRuntimes"),
      icon: <Cpu size={14} strokeWidth={1.5} />,
      badge:
        runtimeConfigs.length > 0
          ? `${readyRuntimesCount}/${enabledRuntimesCount}`
          : undefined,
    },
    {
      id: "agents",
      label: t("settings.tabAgents"),
      icon: <Bot size={14} strokeWidth={1.5} />,
      badge: agents.length > 0 ? String(agents.length) : undefined,
    },
    {
      id: "skills",
      label: t("settings.tabSkills"),
      icon: <BookOpen size={14} strokeWidth={1.5} />,
      badge: sharedSkills.length > 0 ? String(sharedSkills.length) : undefined,
    },
    {
      id: "mcps",
      label: t("settings.tabMcps"),
      icon: <Plug size={14} strokeWidth={1.5} />,
      badge: sharedMcps.length > 0 ? String(sharedMcps.length) : undefined,
    },
    {
      id: "plugins",
      label: t("settings.tabPlugins"),
      icon: <Puzzle size={14} strokeWidth={1.5} />,
      badge: plugins.length > 0 ? String(plugins.length) : undefined,
    },
  ];

  return (
    <div className="zf-settings-shell">
      <TitlebarPortal>
        <div className="zf-titlebar-page-bar zf-titlebar-settings-bar" data-tauri-drag-region>
          <HorizontalScrollStrip fitContent className="zf-settings-tabs-strip" ariaLabel="设置分类导航">
            <Tabs<SettingsSection>
              variant="pill"
              ariaLabel="设置分类"
              className="zf-settings-tabs-bar"
              value={section}
              onChange={setSection}
              items={navItems.map((item) => ({
                value: item.id,
                label: item.label,
                icon: item.icon,
                count: item.badge,
              }))}
            />
          </HorizontalScrollStrip>
        </div>
      </TitlebarPortal>

      <div className="zf-settings-body">
        {section === "appearance" && (
          <div className="zf-settings-appearance-wrap">
            <Panel>
              <PanelBody style={{ gap: 22, padding: 24 }}>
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
                        { value: "dark", label: t("settings.modeDark"), icon: <Moon size={13} /> },
                        { value: "light", label: t("settings.modeLight"), icon: <Sun size={13} /> },
                        { value: "system", label: t("settings.modeSystem"), icon: <Monitor size={13} /> },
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
                            style={{ borderColor: sw.border, background: sw.canvas }}
                          >
                            <div
                              className="zf-theme-preview-side"
                              style={{
                                background: sw.app,
                                borderRight: `1px solid ${sw.border}`,
                              }}
                            >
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
                            <div className="zf-theme-preview-main">
                              <div
                                style={{
                                  height: 12,
                                  borderRadius: 3,
                                  background: sw.surface,
                                  border: `1px solid ${sw.border}`,
                                }}
                              />
                              <div style={{ display: "flex", justifyContent: "flex-end" }}>
                                <div
                                  style={{
                                    height: 8,
                                    width: 24,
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
                                fontSize: "var(--zf-text-sm)",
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
                                <Check size={11} />
                              </Badge>
                            ) : (
                              <span style={{ width: 24, height: 20, flexShrink: 0 }} aria-hidden="true" />
                            )}
                          </div>
                        </Card>
                      );
                    })}
                  </div>
                </Field>
              </PanelBody>
              <PanelFooter>
                <span
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 6,
                    flexWrap: "wrap",
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-muted)",
                  }}
                >
                  <Kbd shortcut="commandPalette" /> {t("settings.shortcutCmdk")} ·{" "}
                  <Kbd shortcut="openSettings" /> {t("settings.shortcutSettings")} ·{" "}
                  <Kbd shortcut="toggleSidebar" /> {t("settings.shortcutSidebar")} ·{" "}
                  <Kbd shortcut="remoteConnect" /> {t("settings.shortcutRemote")}
                </span>
                {onOpenOnboarding && (
                  <Button variant="secondary" size="sm" onClick={onOpenOnboarding}>
                    <SlidersHorizontal size={13} strokeWidth={1.5} /> {t("settings.onboarding")}
                  </Button>
                )}
              </PanelFooter>
            </Panel>
          </div>
        )}

        {section === "runtimes" && (
          <RuntimesView
            runtimeConfigs={runtimeConfigs}
            onUpdated={onRuntimeConfigsUpdated}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
          />
        )}

        {section === "agents" && (
          <AgentsView
            agents={agents}
            runtimeConfigs={runtimeConfigs}
            sharedSkills={sharedSkills}
            sharedMcps={sharedMcps}
            onUpdated={onAgentsUpdated}
          />
        )}

        {section === "skills" && (
          <SkillsView
            skills={sharedSkills}
            onUpdated={onSharedSkillsUpdated}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
          />
        )}

        {section === "mcps" && (
          <McpView mcps={sharedMcps} onUpdated={onSharedMcpsUpdated} isRemote={isRemote} />
        )}

        {section === "plugins" && (
          <PluginsView
            plugins={plugins}
            onUpdated={onPluginsUpdated}
            onAssetsChanged={onAssetsChanged}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
          />
        )}
      </div>
    </div>
  );
}
