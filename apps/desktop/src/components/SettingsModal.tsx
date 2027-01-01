import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import {
  BarChart3,
  Bell,
  Cpu,
  FileCode2,
  GitBranch,
  Info,
  Link2,
  Palette,
  Puzzle,
  Search,
  Server,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { api } from "../api";
import { ChannelSettingsPane } from "./config/ChannelSettingsPane";
import { NotificationSettingsPane } from "./config/NotificationSettingsPane";
import { PromptOverridesPane } from "./config/PromptOverridesPane";
import { RemoteSettingsPane } from "./remote/RemoteSettingsPane";
import { UsageSettingsPane } from "./config/UsageSettingsPane";
import { WorktreeSettingsPane } from "./config/WorktreeSettingsPane";
import {
  Button,
  Input,
  Tabs,
  isTopModal,
  registerModal,
} from "./ui";
import { useI18n } from "../i18n";
import { useHostStore } from "../stores/hostStore";
import type { PluginDescriptor, RuntimeView } from "../types";
import {
  filterSettingsSections,
  type SettingsSectionMeta,
} from "../utils/settingsFilter";
import { PluginsView } from "../views/PluginsView";
import { RuntimesView } from "../views/RuntimesView";
import {
  AppearanceSettingsPane,
  type SettingsSection,
} from "../views/SettingsView";

export interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  initialSection?: SettingsSection;
  runtimeConfigs: RuntimeView[];
  onRuntimeConfigsUpdated: (next: RuntimeView[]) => void;
  plugins: PluginDescriptor[];
  onPluginsUpdated: (next: PluginDescriptor[]) => void;
  onOpenAssetPackages?: () => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
  onOpenOnboarding?: () => void;
  onOpenAbout?: () => void;
}

interface SettingsNavItem extends SettingsSectionMeta {
  description: string;
  icon: ReactNode;
  badge?: string;
}

/**
 * 独立居中圆角设置弹窗：
 * - 通过 Portal 挂载于顶层，打开时不切换背景工作区，保留会话与编排工坊上下文；
 * - 左侧固定纵向分类导航栏，支持中英文关键词实时搜索与分组显示；
 * - 右侧独立滚动详情区，嵌入式承载外观、运行时、提示词、IM 通道与系统扩展。
 */
export function SettingsModal({
  open,
  onClose,
  initialSection = "appearance",
  runtimeConfigs,
  onRuntimeConfigsUpdated,
  plugins,
  onPluginsUpdated,
  onOpenAssetPackages,
  isRemote = false,
  remoteLabel,
  onOpenOnboarding,
  onOpenAbout,
}: SettingsModalProps) {
  const { t } = useI18n();
  const { hosts, statuses } = useHostStore();
  const [section, setSection] = useState<SettingsSection>(initialSection);
  const [searchQuery, setSearchQuery] = useState("");
  const [enabledNotifCount, setEnabledNotifCount] = useState(0);
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("zf-settings-modal");
  }

  // 每次打开弹窗或外部定向跳转分区时同步选中分区并清空搜索词
  useEffect(() => {
    if (!open) return;
    setSection(initialSection);
    setSearchQuery("");
  }, [open, initialSection]);

  // 弹窗打开时静默加载已启用告警规则数量，保证侧栏徽标初始准确
  useEffect(() => {
    if (!open) return;
    let active = true;
    void api
      .listNotificationChannels()
      .then((list) => {
        if (active) setEnabledNotifCount(list.filter((c) => c.enabled).length);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [open]);
  // 接入全局弹窗栈：仅当设置弹窗位于最顶层时才响应 Escape，避免误关上层子弹窗
  useEffect(() => {
    if (!open) return;
    const modalId = modalIdRef.current!;
    const unregister = registerModal(modalId);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopModal(modalId)) {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      unregister();
    };
  }, [open, onClose]);

  const readyRuntimesCount = runtimeConfigs.filter((r) => r.status === "ready").length;
  const enabledRuntimesCount = runtimeConfigs.filter((r) => r.enabled).length;
  const systemExtensionsCount = plugins.filter((p) => p.category !== "asset").length;
  const connectedHostsCount = hosts.filter((h) => statuses[h.id]?.phase === "connected").length;

  const navItems = useMemo<SettingsNavItem[]>(
    () => [
      {
        id: "appearance",
        label: t("settings.tabAppearance"),
        group: "常规",
        description: "明暗模式、界面语言、信息密度与主题配色预设",
        keywords: "appearance theme dark light language density 外观 主题 明暗 语言 密度 快捷键",
        icon: <Palette size={15} strokeWidth={1.5} />,
      },
      {
        id: "remote",
        label: t("settings.tabRemote"),
        group: "连接",
        description: "SSH / WSL 远端主机、TLS 1.3 配对电脑与本机被控监听中心",
        keywords: "remote host ssh wsl pair pairing daemon tls wss 远程 主机 配对 被控 守护进程 电脑",
        icon: <Server size={15} strokeWidth={1.5} />,
        badge:
          hosts.length > 0 ? `${connectedHostsCount}/${hosts.length}` : undefined,
      },
      {
        id: "usage",
        label: t("settings.tabUsage"),
        group: "常规",
        description: "配置本机 CLI 日志增量扫描、各运行时日志源开关与自定义目录",
        keywords: "usage token cost log scan cache 用量 统计 日志 扫描 缓存 价格",
        icon: <BarChart3 size={15} strokeWidth={1.5} />,
      },
      {
        id: "worktree",
        label: t("settings.tabWorktree"),
        group: "常规",
        description: "配置全局 Worktree 存放根目录与外部工作树显示偏好",
        keywords: "worktree git branch root external 工作树 分支 根目录 外部",
        icon: <GitBranch size={15} strokeWidth={1.5} />,
      },
      {
        id: "runtimes",
        label: t("settings.tabRuntimes"),
        group: "引擎",
        description: "本地与远端 CLI 智能体运行时路径、默认模型与环境变量",
        keywords: "runtime cli codex claude gemini model scan env 运行时 模型 扫描 环境变量",
        icon: <Cpu size={15} strokeWidth={1.5} />,
        badge:
          runtimeConfigs.length > 0
            ? `${readyRuntimesCount}/${enabledRuntimesCount}`
            : undefined,
      },
      {
        id: "prompts",
        label: t("settings.tabPrompts"),
        group: "引擎",
        description: "编排与执行阶段的系统级提示词覆写配置",
        keywords: "prompt system override template 提示词 模板 覆写",
        icon: <FileCode2 size={15} strokeWidth={1.5} />,
      },
      {
        id: "channels",
        label: "IM 通道与配对",
        group: "集成",
        description: "飞书、钉钉、Slack 等外部消息通道账号与配对管理",
        keywords: "channel im feishu dingtalk slack pairing bot 通道 配对 飞书 钉钉",
        icon: <Link2 size={15} strokeWidth={1.5} />,
      },
      {
        id: "notifications",
        label: t("settings.tabNotifications"),
        group: "集成",
        description: "通过已配置的全局 IM 账号直发工作流待审批、失败与完成等告警通知",
        keywords: "alert notification webhook im push 告警 通知 推送 飞书 钉钉",
        icon: <Bell size={15} strokeWidth={1.5} />,
        badge: enabledNotifCount > 0 ? String(enabledNotifCount) : undefined,
      },
      {
        id: "extensions",
        label: t("settings.tabExtensions"),
        group: "集成",
        description: "系统扩展插件、安全策略与组合包配置管理",
        keywords: "extension plugin wasm bundle profile security 插件 扩展 组合包 安全",
        icon: <Puzzle size={15} strokeWidth={1.5} />,
        badge: systemExtensionsCount > 0 ? String(systemExtensionsCount) : undefined,
      },
    ],
    [
      t,
      hosts.length,
      connectedHostsCount,
      runtimeConfigs.length,
      readyRuntimesCount,
      enabledRuntimesCount,
      enabledNotifCount,
      systemExtensionsCount,
    ]
  );

  const filteredItems = useMemo(
    () => filterSettingsSections(navItems, searchQuery),
    [navItems, searchQuery]
  );

  // 搜索后若当前激活分区被过滤掉，自动切换至首个匹配项方便键盘与视觉直达
  useEffect(() => {
    if (!open || filteredItems.length === 0) return;
    if (!filteredItems.some((item) => item.id === section)) {
      setSection(filteredItems[0].id);
    }
  }, [open, filteredItems, section]);

  if (!open) return null;

  const activeItem = navItems.find((item) => item.id === section) ?? navItems[0];

  const dialog = (
    <div
      className="zf-modal-backdrop zf-settings-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={t("nav.settings")}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="zf-settings-modal">
        {/* 左侧纵向分类导航轨 */}
        <aside className="zf-settings-modal-nav" aria-label="设置分类导航">
          <div className="zf-settings-modal-nav-head">
            <h2 className="zf-settings-modal-title">{t("nav.settings")}</h2>
            <Input
              leftIcon={<Search size={13} strokeWidth={1.5} />}
              placeholder="搜索设置"
              aria-label="搜索设置分类"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>

          <div className="zf-settings-modal-nav-list">
            {filteredItems.length === 0 ? (
              <div className="zf-settings-modal-nav-empty">无匹配设置项</div>
            ) : (
              <Tabs<SettingsSection>
                orientation="vertical"
                ariaLabel="设置分类"
                value={section}
                onChange={setSection}
                items={filteredItems.map((item) => ({
                  value: item.id,
                  label: item.label,
                  group: item.group,
                  icon: item.icon,
                  count: item.badge,
                }))}
              />
            )}
          </div>

          {(onOpenOnboarding || onOpenAbout) && (
            <div className="zf-settings-modal-nav-footer">
              {onOpenOnboarding && (
                <button
                  type="button"
                  className="zf-settings-modal-footer-btn"
                  onClick={() => {
                    onClose();
                    onOpenOnboarding();
                  }}
                >
                  <SlidersHorizontal size={14} strokeWidth={1.5} />
                  <span>{t("settings.onboarding")}</span>
                </button>
              )}
              {onOpenAbout && (
                <button
                  type="button"
                  className="zf-settings-modal-footer-btn"
                  onClick={onOpenAbout}
                >
                  <Info size={14} strokeWidth={1.5} />
                  <span>{t("menu.about")}</span>
                </button>
              )}
            </div>
          )}
        </aside>

        {/* 右侧独立滚动内容区 */}
        <section className="zf-settings-modal-main" aria-label={activeItem.label}>
          <header className="zf-settings-modal-header">
            <div className="zf-settings-modal-header-text">
              <h3 className="zf-settings-modal-section-title">{activeItem.label}</h3>
              <p className="zf-settings-modal-section-desc">{activeItem.description}</p>
            </div>
            <Button
              variant="ghost"
              size="icon"
              className="zf-settings-modal-close"
              title="关闭设置"
              aria-label="关闭设置"
              onClick={onClose}
            >
              <X size={15} strokeWidth={1.5} />
            </Button>
          </header>

          <div className="zf-settings-modal-scroll">
            {section === "appearance" && (
              <AppearanceSettingsPane
                onOpenOnboarding={
                  onOpenOnboarding
                    ? () => {
                        onClose();
                        onOpenOnboarding();
                      }
                    : undefined
                }
              />
            )}

            {section === "remote" && <RemoteSettingsPane />}

            {section === "usage" && (
              <UsageSettingsPane runtimeConfigs={runtimeConfigs} />
            )}

            {section === "worktree" && (
              <WorktreeSettingsPane isRemote={isRemote} />
            )}

            {section === "runtimes" && (
              <RuntimesView
                runtimeConfigs={runtimeConfigs}
                onUpdated={onRuntimeConfigsUpdated}
                isRemote={isRemote}
                remoteLabel={remoteLabel}
              />
            )}

            {section === "prompts" && <PromptOverridesPane />}

            {section === "channels" && <ChannelSettingsPane />}

            {section === "notifications" && (
              <NotificationSettingsPane
                onJumpToChannels={() => setSection("channels")}
                onEnabledCountChange={setEnabledNotifCount}
              />
            )}

            {section === "extensions" && (
              <PluginsView
                plugins={plugins}
                onUpdated={onPluginsUpdated}
                onRuntimeConfigsUpdated={onRuntimeConfigsUpdated}
                onOpenAssetPackages={
                  onOpenAssetPackages
                    ? () => {
                        onClose();
                        onOpenAssetPackages();
                      }
                    : undefined
                }
                isRemote={isRemote}
              />
            )}
          </div>
        </section>
      </div>
    </div>
  );

  if (typeof document === "undefined") {
    return dialog;
  }
  return createPortal(dialog, document.body);
}
