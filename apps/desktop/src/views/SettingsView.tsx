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
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
} from "../components/ui";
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
      label: "外观与主题",
      icon: <Palette size={14} />,
    },
    {
      id: "runtimes",
      label: "运行时",
      icon: <Cpu size={14} />,
      badge:
        runtimeConfigs.length > 0
          ? `${readyRuntimesCount}/${enabledRuntimesCount}`
          : undefined,
    },
    {
      id: "agents",
      label: "Agents",
      icon: <Bot size={14} />,
      badge: agents.length > 0 ? String(agents.length) : undefined,
    },
    {
      id: "skills",
      label: "Skills",
      icon: <BookOpen size={14} />,
      badge: sharedSkills.length > 0 ? String(sharedSkills.length) : undefined,
    },
    {
      id: "mcps",
      label: "MCP",
      icon: <Plug size={14} />,
      badge: sharedMcps.length > 0 ? String(sharedMcps.length) : undefined,
    },
    {
      id: "plugins",
      label: "插件",
      icon: <Puzzle size={14} />,
      badge: plugins.length > 0 ? String(plugins.length) : undefined,
    },
  ];

  return (
    <div className="zf-settings-shell">
      <div className="zf-settings-tabs" role="tablist" aria-label="设置分类">
        {navItems.map((item) => {
          const active = section === item.id;
          return (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`zf-settings-tab ${active ? "is-active" : ""}`.trim()}
              onClick={() => setSection(item.id)}
            >
              {item.icon}
              <span>{item.label}</span>
              {item.badge && (
                <span className="zf-settings-tab-count zf-tabular">{item.badge}</span>
              )}
            </button>
          );
        })}
      </div>

      <div className="zf-settings-body">
        {section === "appearance" && (
          <div className="zf-settings-appearance-wrap">
            <Panel>
              <PanelHeader title="外观与主题" icon={<Palette size={14} />} />
              <PanelBody style={{ gap: 18 }}>
                <Field
                  label="明暗模式"
                  hint={
                    mode === "system"
                      ? `当前跟随系统：${resolvedMode === "dark" ? "暗色" : "亮色"}`
                      : undefined
                  }
                >
                  <SegmentedControl<AppearanceMode>
                    fullWidth
                    value={mode}
                    onChange={setMode}
                    options={[
                      { value: "dark", label: "暗色", icon: <Moon size={13} /> },
                      { value: "light", label: "亮色", icon: <Sun size={13} /> },
                      { value: "system", label: "跟随系统", icon: <Monitor size={13} /> },
                    ]}
                  />
                </Field>

                <Field label="主题预设">
                  <div className="zf-theme-grid">
                    {THEME_PRESETS.map((preset) => {
                      const active = preset.id === theme;
                      const sw = preset.preview[resolvedMode];
                      return (
                        <button
                          key={preset.id}
                          type="button"
                          className={`zf-theme-option ${active ? "is-active" : ""}`.trim()}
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

                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                gap: 6,
                                fontSize: "var(--zf-text-sm)",
                                fontWeight: 600,
                                color: "var(--zf-text-primary)",
                              }}
                            >
                              <span>{preset.name}</span>
                              <span
                                style={{
                                  fontSize: "var(--zf-text-2xs)",
                                  fontWeight: 400,
                                  color: "var(--zf-text-muted)",
                                }}
                              >
                                {preset.subtitle}
                              </span>
                            </div>
                            {active && (
                              <Badge variant="accent">
                                <Check size={11} />
                              </Badge>
                            )}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </Field>

                <Field label="信息密度">
                  <SegmentedControl<DensityMode>
                    fullWidth
                    value={density}
                    onChange={setDensity}
                    options={[
                      { value: "comfortable", label: "标准" },
                      { value: "compact", label: "紧凑" },
                    ]}
                  />
                </Field>

                <Card variant="subtle" padding="sm">
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      flexWrap: "wrap",
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>
                      快捷键：<kbd className="zf-kbd">Ctrl+K</kbd> 全局命令 ·{" "}
                      <kbd className="zf-kbd">1</kbd> <kbd className="zf-kbd">2</kbd>{" "}
                      <kbd className="zf-kbd">3</kbd> 切换视图 ·{" "}
                      <kbd className="zf-kbd">Ctrl+,</kbd> 打开设置
                    </span>
                    {onOpenOnboarding && (
                      <Button variant="secondary" size="xs" onClick={onOpenOnboarding}>
                        <SlidersHorizontal size={12} /> 环境初始化向导
                      </Button>
                    )}
                  </div>
                </Card>
              </PanelBody>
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
